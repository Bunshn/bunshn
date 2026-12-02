//! Parakeet TDT: FastConformer encoder (dw-striding 8x subsampling, relative-position
//! attention) and greedy token-and-duration transducer decoding.

use std::path::Path;

use crate::Error;
use crate::gguf::{Gguf, Kind, Tensor, to_f32};
use crate::math::{Mat, W, argmax, layer_norm, matmul, sigmoid, silu, softmax, threads};
use crate::mel;

/// A q8_0 or f32 linear layer stored as a byte range of the file (q8) or owned values.
enum Lin {
    Q8 {
        start: usize,
        end: usize,
        rows: usize,
        cols: usize,
    },
    F32 {
        w: Vec<f32>,
        rows: usize,
        cols: usize,
    },
}

struct Layer {
    ff1: [Lin; 2],
    ff2: [Lin; 2],
    norm_ff1: (Vec<f32>, Vec<f32>),
    norm_ff2: (Vec<f32>, Vec<f32>),
    norm_att: (Vec<f32>, Vec<f32>),
    norm_conv: (Vec<f32>, Vec<f32>),
    norm_out: (Vec<f32>, Vec<f32>),
    q: Lin,
    k: Lin,
    v: Lin,
    out: Lin,
    pos: Lin,
    bias_u: Vec<f32>,
    bias_v: Vec<f32>,
    pw1: Lin,
    pw2: Lin,
    dw: Vec<f32>,
    /// Batch norm folded to `y = x * scale + shift`.
    bn_scale: Vec<f32>,
    bn_shift: Vec<f32>,
}

pub struct Model {
    buf: Vec<u8>,
    d: usize,
    heads: usize,
    n_mels: usize,
    max_pos: usize,
    fb: Vec<f32>,
    pe: Vec<f32>,
    sub_conv0: (Vec<f32>, Vec<f32>),
    sub_dw1: (Vec<f32>, Vec<f32>),
    sub_pw1: (Lin, Vec<f32>),
    sub_dw2: (Vec<f32>, Vec<f32>),
    sub_pw2: (Lin, Vec<f32>),
    sub_ch: usize,
    sub_out: (Lin, Vec<f32>),
    layers: Vec<Layer>,
    embed: Vec<f32>,
    pred: usize,
    lstm: Vec<(Lin, Vec<f32>, Lin, Vec<f32>)>,
    joint_pred: (Lin, Vec<f32>),
    joint_enc: (Lin, Vec<f32>),
    joint_out: (Lin, Vec<f32>),
    vocab: Vec<String>,
    blank: usize,
    durations: Vec<usize>,
    max_symbols: usize,
}

impl Model {
    pub fn load(path: &Path) -> Result<Self, Error> {
        let buf = std::fs::read(path)?;
        let g = Gguf::parse(&buf)?;
        if g.int("asr.encoder.xscaling").unwrap_or(0) != 0 {
            return Err(Error::Format("xscaling models are unsupported".into()));
        }
        let f = |name: &str| -> Result<Vec<f32>, Error> { Ok(to_f32(&buf, g.tensor(name)?)) };
        let lin = |name: &str| -> Result<Lin, Error> {
            let t: &Tensor = g.tensor(name)?;
            // The outermost GGML dim is the output; 1x1 convolutions are [1,1,in,out].
            let rows = *t.dims.last().unwrap_or(&1);
            let cols = t.elems() / rows;
            Ok(if t.kind == Kind::Q8_0 {
                Lin::Q8 {
                    start: t.start,
                    end: t.end,
                    rows,
                    cols,
                }
            } else {
                Lin::F32 {
                    w: to_f32(&buf, t),
                    rows,
                    cols,
                }
            })
        };
        let norm = |p: &str| -> Result<(Vec<f32>, Vec<f32>), Error> {
            Ok((f(&format!("{p}.weight"))?, f(&format!("{p}.bias"))?))
        };
        let d = g.int("asr.encoder.d_model")? as usize;
        let n_layers = g.int("asr.encoder.n_layers")? as usize;
        let mut layers = Vec::with_capacity(n_layers);
        for i in 0..n_layers {
            let p = format!("encoder.layers.{i}");
            let mean = f(&format!("{p}.conv.batch_norm.running_mean"))?;
            let var = f(&format!("{p}.conv.batch_norm.running_var"))?;
            let gam = f(&format!("{p}.conv.batch_norm.weight"))?;
            let bet = f(&format!("{p}.conv.batch_norm.bias"))?;
            let bn_scale: Vec<f32> = gam
                .iter()
                .zip(&var)
                .map(|(g, v)| g / (v + 1e-5).sqrt())
                .collect();
            let bn_shift = bet
                .iter()
                .zip(&mean)
                .zip(&bn_scale)
                .map(|((b, m), s)| b - m * s)
                .collect();
            layers.push(Layer {
                ff1: [
                    lin(&format!("{p}.feed_forward1.linear1.weight"))?,
                    lin(&format!("{p}.feed_forward1.linear2.weight"))?,
                ],
                ff2: [
                    lin(&format!("{p}.feed_forward2.linear1.weight"))?,
                    lin(&format!("{p}.feed_forward2.linear2.weight"))?,
                ],
                norm_ff1: norm(&format!("{p}.norm_feed_forward1"))?,
                norm_ff2: norm(&format!("{p}.norm_feed_forward2"))?,
                norm_att: norm(&format!("{p}.norm_self_att"))?,
                norm_conv: norm(&format!("{p}.norm_conv"))?,
                norm_out: norm(&format!("{p}.norm_out"))?,
                q: lin(&format!("{p}.self_attn.linear_q.weight"))?,
                k: lin(&format!("{p}.self_attn.linear_k.weight"))?,
                v: lin(&format!("{p}.self_attn.linear_v.weight"))?,
                out: lin(&format!("{p}.self_attn.linear_out.weight"))?,
                pos: lin(&format!("{p}.self_attn.linear_pos.weight"))?,
                bias_u: f(&format!("{p}.self_attn.pos_bias_u"))?,
                bias_v: f(&format!("{p}.self_attn.pos_bias_v"))?,
                pw1: lin(&format!("{p}.conv.pointwise_conv1.weight"))?,
                pw2: lin(&format!("{p}.conv.pointwise_conv2.weight"))?,
                dw: f(&format!("{p}.conv.depthwise_conv.weight"))?,
                bn_scale,
                bn_shift,
            });
        }
        let pred_layers = g.int("asr.rnnt.pred_num_layers")? as usize;
        let mut lstm = Vec::with_capacity(pred_layers);
        for l in 0..pred_layers {
            let p = "decoder.prediction.dec_rnn.lstm";
            lstm.push((
                lin(&format!("{p}.ih_l{l}.weight"))?,
                f(&format!("{p}.ih_l{l}.bias"))?,
                lin(&format!("{p}.hh_l{l}.weight"))?,
                f(&format!("{p}.hh_l{l}.bias"))?,
            ));
        }
        let pe_t = g.tensor("encoder.pos_enc.pe")?;
        let conv = |n: &str| -> Result<(Vec<f32>, Vec<f32>), Error> {
            Ok((
                f(&format!("encoder.pre_encode.conv.{n}.weight"))?,
                f(&format!("encoder.pre_encode.conv.{n}.bias"))?,
            ))
        };
        let pw = |n: &str| -> Result<(Lin, Vec<f32>), Error> {
            Ok((
                lin(&format!("encoder.pre_encode.conv.{n}.weight"))?,
                f(&format!("encoder.pre_encode.conv.{n}.bias"))?,
            ))
        };
        let with_bias = |n: &str| -> Result<(Lin, Vec<f32>), Error> {
            Ok((lin(&format!("{n}.weight"))?, f(&format!("{n}.bias"))?))
        };
        let model = Self {
            d,
            heads: g.int("asr.encoder.n_heads")? as usize,
            n_mels: g.int("asr.encoder.feat_in")? as usize,
            max_pos: pe_t.dims[1].div_ceil(2),
            fb: f("preprocessor.fb")?,
            pe: f("encoder.pos_enc.pe")?,
            sub_conv0: conv("0")?,
            sub_dw1: conv("2")?,
            sub_pw1: pw("3")?,
            sub_dw2: conv("5")?,
            sub_pw2: pw("6")?,
            sub_ch: g.int("asr.encoder.subsampling_conv_channels")? as usize,
            sub_out: with_bias("encoder.pre_encode.out")?,
            layers,
            embed: f("decoder.prediction.embed.weight")?,
            pred: g.int("asr.rnnt.pred_hidden")? as usize,
            lstm,
            joint_pred: with_bias("joint.pred")?,
            joint_enc: with_bias("joint.enc")?,
            joint_out: with_bias("joint.joint_net.2")?,
            vocab: g.strings("asr.tokenizer.vocab")?,
            blank: g.int("asr.rnnt.blank_id")? as usize,
            durations: g
                .ints("asr.tdt.durations")?
                .into_iter()
                .map(|v| v.max(0) as usize)
                .collect(),
            max_symbols: g.int("asr.rnnt.max_symbols_per_step").unwrap_or(10) as usize,
            buf: Vec::new(),
        };
        // Keep only the q8 weights' bytes alive: everything else was copied out above.
        Ok(Self { buf, ..model })
    }

    fn mat<'a>(&'a self, l: &'a Lin) -> Mat<'a> {
        match l {
            Lin::Q8 {
                start,
                end,
                rows,
                cols,
            } => Mat {
                w: W::Q8(&self.buf[*start..*end]),
                rows: *rows,
                cols: *cols,
            },
            Lin::F32 { w, rows, cols } => Mat {
                w: W::F32(w),
                rows: *rows,
                cols: *cols,
            },
        }
    }

    fn linear(&self, l: &Lin, x: &[f32], bias: Option<&[f32]>) -> Vec<f32> {
        matmul(&self.mat(l), x, bias, threads())
    }

    /// Transcribe 16 kHz mono samples in -1..1.
    pub fn transcribe(&self, audio: &[f32]) -> String {
        let (feats, frames) = mel::features(audio, &self.fb, self.n_mels);
        if frames == 0 {
            return String::new();
        }
        let (enc, t) = self.encode(&feats, frames);
        let ids = self.decode(&enc, t);
        self.detokenize(&ids)
    }

    /// `[t][d]` encoder output.
    fn encode(&self, feats: &[f32], frames: usize) -> (Vec<f32>, usize) {
        let (mut x, t) = self.subsample(feats, frames);
        let t = t.min(self.max_pos);
        x.truncate(t * self.d);
        // Relative positions T-1 .. -(T-1): rows (max_pos - t) .. (max_pos + t - 1) of the table.
        let start = self.max_pos - t;
        let pos = &self.pe[start * self.d..(start + 2 * t - 1) * self.d];
        for l in &self.layers {
            x = self.layer(l, x, t, pos);
        }
        (x, t)
    }

    /// Three stride-2 3x3 convolutions over (time, mel), then a linear map to `d`.
    fn subsample(&self, feats: &[f32], frames: usize) -> (Vec<f32>, usize) {
        let c = self.sub_ch;
        let out_len = |n: usize| (n - 1) / 2 + 1;
        // Channels-last activations: [time][freq][channel].
        let (h0, w0) = (frames, self.n_mels);
        let (h1, w1) = (out_len(h0), out_len(w0));
        let (wt, bs) = &self.sub_conv0;
        let mut a = vec![0f32; h1 * w1 * c];
        for y in 0..h1 {
            for xq in 0..w1 {
                let o = &mut a[(y * w1 + xq) * c..(y * w1 + xq + 1) * c];
                o.copy_from_slice(bs);
                for ky in 0..3 {
                    let iy = (2 * y + ky) as isize - 1;
                    if iy < 0 || iy >= h0 as isize {
                        continue;
                    }
                    for kx in 0..3 {
                        let ix = (2 * xq + kx) as isize - 1;
                        if ix < 0 || ix >= w0 as isize {
                            continue;
                        }
                        let v = feats[iy as usize * w0 + ix as usize];
                        for ch in 0..c {
                            o[ch] += wt[ch * 9 + ky * 3 + kx] * v;
                        }
                    }
                }
                o.iter_mut().for_each(|v| *v = v.max(0.));
            }
        }
        let dw = |a: &[f32], h: usize, w: usize, (wt, bs): &(Vec<f32>, Vec<f32>)| {
            let (ho, wo) = (out_len(h), out_len(w));
            let mut o = vec![0f32; ho * wo * c];
            for y in 0..ho {
                for xq in 0..wo {
                    let dst = &mut o[(y * wo + xq) * c..(y * wo + xq + 1) * c];
                    dst.copy_from_slice(bs);
                    for ky in 0..3 {
                        let iy = (2 * y + ky) as isize - 1;
                        if iy < 0 || iy >= h as isize {
                            continue;
                        }
                        for kx in 0..3 {
                            let ix = (2 * xq + kx) as isize - 1;
                            if ix < 0 || ix >= w as isize {
                                continue;
                            }
                            let src = &a[(iy as usize * w + ix as usize) * c..][..c];
                            for ch in 0..c {
                                dst[ch] += wt[ch * 9 + ky * 3 + kx] * src[ch];
                            }
                        }
                    }
                }
            }
            (o, ho, wo)
        };
        let relu = |v: &mut Vec<f32>| v.iter_mut().for_each(|x| *x = x.max(0.));
        let (b, h2, w2) = dw(&a, h1, w1, &self.sub_dw1);
        let mut b = self.linear(&self.sub_pw1.0, &b, Some(&self.sub_pw1.1));
        relu(&mut b);
        let (e, h3, w3) = dw(&b, h2, w2, &self.sub_dw2);
        let mut e = self.linear(&self.sub_pw2.0, &e, Some(&self.sub_pw2.1));
        relu(&mut e);
        // Flatten each time step as [channel][freq].
        let mut flat = vec![0f32; h3 * c * w3];
        for y in 0..h3 {
            for xq in 0..w3 {
                for ch in 0..c {
                    flat[y * c * w3 + ch * w3 + xq] = e[(y * w3 + xq) * c + ch];
                }
            }
        }
        (
            self.linear(&self.sub_out.0, &flat, Some(&self.sub_out.1)),
            h3,
        )
    }

    fn layer(&self, l: &Layer, mut x: Vec<f32>, t: usize, pos: &[f32]) -> Vec<f32> {
        let ff = |ln: &[f32], lins: &[Lin; 2]| {
            let mut h = self.linear(&lins[0], ln, None);
            h.iter_mut().for_each(|v| *v = silu(*v));
            self.linear(&lins[1], &h, None)
        };
        let h = ff(&layer_norm(&x, &l.norm_ff1.0, &l.norm_ff1.1), &l.ff1);
        x.iter_mut().zip(&h).for_each(|(a, b)| *a += 0.5 * b);

        let h = self.attention(l, &layer_norm(&x, &l.norm_att.0, &l.norm_att.1), t, pos);
        x.iter_mut().zip(&h).for_each(|(a, b)| *a += b);

        let h = self.conv(l, &layer_norm(&x, &l.norm_conv.0, &l.norm_conv.1), t);
        x.iter_mut().zip(&h).for_each(|(a, b)| *a += b);

        let h = ff(&layer_norm(&x, &l.norm_ff2.0, &l.norm_ff2.1), &l.ff2);
        x.iter_mut().zip(&h).for_each(|(a, b)| *a += 0.5 * b);
        layer_norm(&x, &l.norm_out.0, &l.norm_out.1)
    }

    fn attention(&self, l: &Layer, x: &[f32], t: usize, pos: &[f32]) -> Vec<f32> {
        let (d, hn) = (self.d, self.heads);
        let dk = d / hn;
        let q = self.linear(&l.q, x, None);
        let k = self.linear(&l.k, x, None);
        let v = self.linear(&l.v, x, None);
        let p = self.linear(&l.pos, pos, None);
        let np = 2 * t - 1;
        let head = |m: &[f32], rows: usize, h: usize| -> Vec<f32> {
            let mut o = Vec::with_capacity(rows * dk);
            for r in 0..rows {
                o.extend_from_slice(&m[r * d + h * dk..r * d + (h + 1) * dk]);
            }
            o
        };
        let scale = 1. / (dk as f32).sqrt();
        let per_head = threads().div_ceil(hn).max(1);
        let outs: Vec<Vec<f32>> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..hn)
                .map(|h| {
                    let (q, k, v, p) = (&q, &k, &v, &p);
                    s.spawn(move || {
                        let qh = head(q, t, h);
                        let kh = head(k, t, h);
                        let vh = head(v, t, h);
                        let ph = head(p, np, h);
                        let (bu, bv) = (&l.bias_u[h * dk..][..dk], &l.bias_v[h * dk..][..dk]);
                        let qu: Vec<f32> = qh
                            .chunks_exact(dk)
                            .flat_map(|r| r.iter().zip(bu).map(|(a, b)| a + b))
                            .collect();
                        let qv: Vec<f32> = qh
                            .chunks_exact(dk)
                            .flat_map(|r| r.iter().zip(bv).map(|(a, b)| a + b))
                            .collect();
                        let ac = matmul(
                            &Mat {
                                w: W::F32(&kh),
                                rows: t,
                                cols: dk,
                            },
                            &qu,
                            None,
                            per_head,
                        );
                        let bd = matmul(
                            &Mat {
                                w: W::F32(&ph),
                                rows: np,
                                cols: dk,
                            },
                            &qv,
                            None,
                            per_head,
                        );
                        let mut sc = vec![0f32; t * t];
                        for i in 0..t {
                            let row = &mut sc[i * t..(i + 1) * t];
                            for j in 0..t {
                                row[j] = (ac[i * t + j] + bd[i * np + (t - 1 - i + j)]) * scale;
                            }
                            softmax(row);
                        }
                        // out = scores · V: V transposed is the weight [dk][t].
                        let mut vt = vec![0f32; dk * t];
                        for j in 0..t {
                            for c in 0..dk {
                                vt[c * t + j] = vh[j * dk + c];
                            }
                        }
                        matmul(
                            &Mat {
                                w: W::F32(&vt),
                                rows: dk,
                                cols: t,
                            },
                            &sc,
                            None,
                            per_head,
                        )
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let mut cat = vec![0f32; t * d];
        for (h, o) in outs.iter().enumerate() {
            for i in 0..t {
                cat[i * d + h * dk..i * d + (h + 1) * dk].copy_from_slice(&o[i * dk..(i + 1) * dk]);
            }
        }
        self.linear(&l.out, &cat, None)
    }

    fn conv(&self, l: &Layer, x: &[f32], t: usize) -> Vec<f32> {
        let d = self.d;
        let h = self.linear(&l.pw1, x, None);
        let mut g = vec![0f32; t * d];
        for i in 0..t {
            let r = &h[i * 2 * d..(i + 1) * 2 * d];
            for c in 0..d {
                g[i * d + c] = r[c] * sigmoid(r[d + c]);
            }
        }
        let k = l.dw.len() / d;
        let half = (k / 2) as isize;
        let mut y = vec![0f32; t * d];
        for i in 0..t {
            let o = &mut y[i * d..(i + 1) * d];
            for kk in 0..k {
                let src = i as isize + kk as isize - half;
                if src < 0 || src >= t as isize {
                    continue;
                }
                let s = &g[src as usize * d..(src as usize + 1) * d];
                for c in 0..d {
                    o[c] += l.dw[c * k + kk] * s[c];
                }
            }
            for c in 0..d {
                o[c] = silu(o[c] * l.bn_scale[c] + l.bn_shift[c]);
            }
        }
        self.linear(&l.pw2, &y, None)
    }

    /// One prediction-network step from `token`; returns the output and the new state.
    fn predict(&self, token: usize, state: &[Vec<f32>]) -> (Vec<f32>, Vec<Vec<f32>>) {
        let hdim = self.pred;
        let mut x = self.embed[token * hdim..(token + 1) * hdim].to_vec();
        let mut next = Vec::with_capacity(state.len());
        for (li, (ih, ihb, hh, hhb)) in self.lstm.iter().enumerate() {
            let (h, c) = (&state[2 * li], &state[2 * li + 1]);
            let a = matmul(&self.mat(ih), &x, Some(ihb), 1);
            let b = matmul(&self.mat(hh), h, Some(hhb), 1);
            let mut hn = vec![0f32; hdim];
            let mut cn = vec![0f32; hdim];
            for j in 0..hdim {
                let gi = sigmoid(a[j] + b[j]);
                let gf = sigmoid(a[hdim + j] + b[hdim + j]);
                let gg = (a[2 * hdim + j] + b[2 * hdim + j]).tanh();
                let go = sigmoid(a[3 * hdim + j] + b[3 * hdim + j]);
                cn[j] = gf * c[j] + gi * gg;
                hn[j] = go * cn[j].tanh();
            }
            x = hn.clone();
            next.push(hn);
            next.push(cn);
        }
        let proj = matmul(
            &self.mat(&self.joint_pred.0),
            &x,
            Some(&self.joint_pred.1),
            1,
        );
        (proj, next)
    }

    /// Greedy TDT: per frame, emit tokens until one carries a non-zero duration, then skip.
    fn decode(&self, enc: &[f32], t: usize) -> Vec<usize> {
        let f = self.linear(&self.joint_enc.0, enc, Some(&self.joint_enc.1));
        let jd = self.joint_enc.1.len();
        let out = self.mat(&self.joint_out.0);
        let n_tok = self.blank + 1;
        let state0 = vec![vec![0f32; self.pred]; 2 * self.lstm.len()];
        let (mut g, mut state_next) = self.predict(self.blank, &state0);
        let mut ids = Vec::new();
        let mut ti = 0;
        let mut hidden = vec![0f32; jd];
        while ti < t {
            let mut symbols = 0;
            let mut skip = 0;
            while symbols < self.max_symbols {
                let fe = &f[ti * jd..(ti + 1) * jd];
                for j in 0..jd {
                    hidden[j] = (fe[j] + g[j]).max(0.);
                }
                let logits = matmul(&out, &hidden, Some(&self.joint_out.1), 4);
                let tok = argmax(&logits[..n_tok]);
                skip = self.durations[argmax(&logits[n_tok..])];
                if tok != self.blank {
                    ids.push(tok);
                    let (ng, ns) = self.predict(tok, &state_next);
                    g = ng;
                    state_next = ns;
                } else if skip == 0 {
                    skip = 1;
                }
                symbols += 1;
                if skip != 0 {
                    break;
                }
            }
            ti += if skip == 0 { 1 } else { skip };
        }
        ids
    }

    fn detokenize(&self, ids: &[usize]) -> String {
        let mut bytes = Vec::new();
        for &i in ids {
            let Some(p) = self.vocab.get(i) else { continue };
            if p.starts_with("<|") || p == "<unk>" || p == "<pad>" {
                continue;
            }
            if let Some(hex) = p.strip_prefix("<0x").and_then(|h| h.strip_suffix('>')) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    bytes.push(b);
                }
                continue;
            }
            bytes.extend_from_slice(p.replace('\u{2581}', " ").as_bytes());
        }
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }
}
