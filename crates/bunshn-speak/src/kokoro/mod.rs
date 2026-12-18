//! Kokoro-82M on Candle: PL-BERT, text encoder, prosody predictor and ISTFTNet decoder.
//!
//! Ported from any-tts 0.1.3 (`src/models/kokoro`, `src/layers`), by the any-tts authors,
//! <https://github.com/Rheosoph/any-tts>, licensed MIT OR Apache-2.0. Changes: trimmed to
//! inference from Kokoro's own `.pth` checkpoint and `.pt` voices; no voice cloning.

mod albert;
mod config;
mod conv;
mod decoder;
mod lstm;
mod prosody;
mod text_encoder;

use std::{collections::HashMap, io::Read, path::Path};

use candle_core::{DType, Device, Module, Tensor};
use candle_nn::VarBuilder;

use albert::Albert;
pub use config::KokoroConfig;
use decoder::IstftDecoder;
use prosody::ProsodyPredictor;
use text_encoder::TextEncoder;

/// Style dimension per half of a voice row (decoder, then predictor).
const STYLE_DIM: usize = 128;

pub struct Kokoro {
    bert: Albert,
    bert_encoder: candle_nn::Linear,
    predictor: ProsodyPredictor,
    text_encoder: TextEncoder,
    decoder: IstftDecoder,
}

impl Kokoro {
    /// Loads `kokoro-v1_0.pth`: a dict of five sub-models, each a DataParallel state dict.
    pub fn load(config: &KokoroConfig, pth: &Path) -> candle_core::Result<Self> {
        let device = Device::Cpu;
        let mut tensors = HashMap::new();
        for top in [
            "bert",
            "bert_encoder",
            "decoder",
            "predictor",
            "text_encoder",
        ] {
            for (name, t) in candle_core::pickle::read_all_with_key(pth, Some(top))? {
                let name = name.strip_prefix("module.").unwrap_or(&name);
                tensors.insert(format!("{top}.{name}"), t);
            }
        }
        let vb = VarBuilder::from_tensors(tensors, DType::F32, &device);
        let istft = &config.istftnet;
        Ok(Kokoro {
            bert: Albert::load(&config.plbert, vb.pp("bert"), &device)?,
            bert_encoder: candle_nn::linear(
                config.plbert.hidden_size,
                config.hidden_dim,
                vb.pp("bert_encoder"),
            )?,
            predictor: ProsodyPredictor::load(
                config.style_dim,
                config.hidden_dim,
                config.n_layer,
                config.max_dur,
                vb.pp("predictor"),
                &device,
            )?,
            text_encoder: TextEncoder::load(
                config.hidden_dim,
                config.text_encoder_kernel_size,
                config.n_layer,
                config.n_token,
                vb.pp("text_encoder"),
                &device,
            )?,
            decoder: IstftDecoder::load(
                config.hidden_dim,
                config.style_dim,
                config.n_mels,
                &istft.resblock_kernel_sizes,
                &istft.upsample_rates,
                istft.upsample_initial_channel,
                &istft.resblock_dilation_sizes,
                &istft.upsample_kernel_sizes,
                istft.gen_istft_n_fft,
                istft.gen_istft_hop_size,
                vb.pp("decoder"),
                &device,
                DType::F32,
            )?,
        })
    }

    /// Audio samples for `input_ids` (padded with 0 at both ends) in the voice `style`
    /// (one 256-wide row of a voice pack).
    pub fn forward(&self, input_ids: &[u32], style: &[f32]) -> candle_core::Result<Vec<f32>> {
        let device = Device::Cpu;
        let seq_len = input_ids.len();
        let ids = Tensor::new(input_ids, &device)?.unsqueeze(0)?;
        let input_lengths = Tensor::new(&[seq_len as u32], &device)?;
        // One unpadded sequence: nothing is masked.
        let text_mask = Tensor::zeros((1, seq_len), DType::U8, &device)?;
        let attention_mask = Tensor::ones((1, seq_len), DType::F32, &device)?;
        let ref_s = Tensor::new(style, &device)?.unsqueeze(0)?;
        let s_pred = ref_s.narrow(1, STYLE_DIM, STYLE_DIM)?;
        let s_dec = ref_s.narrow(1, 0, STYLE_DIM)?;

        let bert_out = self.bert.forward(&ids, &attention_mask)?;
        let d_en = self.bert_encoder.forward(&bert_out)?.transpose(1, 2)?;
        let d = self
            .predictor
            .text_encoder
            .forward(&d_en, &s_pred, &input_lengths, &text_mask)?;
        let duration = self.predictor.predict_duration(&d, &s_pred)?;
        let pred_dur: Vec<usize> = duration
            .squeeze(0)?
            .to_vec1::<f32>()?
            .iter()
            .map(|&d| (d + 2.5e-4).round().max(1.0) as usize)
            .collect();
        let aligned_len: usize = pred_dur.iter().sum();
        let aln = alignment(&pred_dur, seq_len, aligned_len, &device)?;

        let en = d.transpose(1, 2)?.contiguous()?.matmul(&aln)?;
        let (f0, noise) = self.predictor.f0_n_predict(&en, &s_pred)?;
        let t_en = self
            .text_encoder
            .forward(&ids, &input_lengths, &text_mask)?
            .contiguous()?;
        let asr = t_en.matmul(&aln)?;
        self.decoder
            .forward(&asr, &f0, &noise, &s_dec)?
            .flatten_all()?
            .to_vec1()
    }
}

/// `[1, seq_len, aligned_len]`: row i is 1 over phoneme i's frames.
fn alignment(
    dur: &[usize],
    seq_len: usize,
    aligned_len: usize,
    device: &Device,
) -> candle_core::Result<Tensor> {
    let mut aln = vec![0f32; seq_len * aligned_len];
    let mut col = 0;
    for (i, &d) in dur.iter().enumerate() {
        aln[i * aligned_len + col..i * aligned_len + col + d].fill(1.0);
        col += d;
    }
    Tensor::from_vec(aln, (1, seq_len, aligned_len), device)
}

/// A voice pack: a `.pt` file holding one bare f32 tensor, `[510, 1, 256]`.
pub fn read_voice(path: &Path) -> Result<Vec<f32>, String> {
    let e = |e: &dyn std::fmt::Display| e.to_string();
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(
        std::fs::File::open(path).map_err(|x| e(&x))?,
    ))
    .map_err(|x| e(&x))?;
    let pkl = zip
        .file_names()
        .filter_map(|n| Some(n.ok()?.into_owned()))
        .find(|n| n.ends_with("data.pkl"))
        .ok_or("no data.pkl")?;
    let mut stack = candle_core::pickle::Stack::empty();
    stack
        .read_loop(&mut std::io::BufReader::new(
            zip.by_name(&pkl).map_err(|x| e(&x))?,
        ))
        .map_err(|x| e(&x))?;
    let dir = Path::new(pkl.strip_suffix(".pkl").unwrap_or(&pkl)).to_path_buf();
    let info = stack
        .finalize()
        .map_err(|x| e(&x))?
        .into_tensor_info(candle_core::pickle::Object::Unicode(String::new()), &dir)
        .map_err(|x| e(&x))?
        .ok_or("not a tensor")?;
    if info.dtype != DType::F32 || !info.layout.is_contiguous() {
        return Err(format!("unexpected tensor {:?}", info.dtype));
    }
    let n = info.layout.shape().elem_count();
    let mut data = zip.by_name(&info.path).map_err(|x| e(&x))?;
    std::io::copy(
        &mut data.by_ref().take(info.layout.start_offset() as u64 * 4),
        &mut std::io::sink(),
    )
    .map_err(|x| e(&x))?;
    let mut bytes = vec![0u8; n * 4];
    data.read_exact(&mut bytes).map_err(|x| e(&x))?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}
