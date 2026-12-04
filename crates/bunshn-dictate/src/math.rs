//! CPU kernels: `y = x · Wᵀ` over q8_0 or f32 weights, spread over threads, with an
//! AVX2+FMA path picked at run time.

use crate::gguf::dequant_block;

/// A weight matrix of `rows` outputs by `cols` inputs, row-major (PyTorch `Linear` layout).
#[derive(Clone, Copy)]
pub enum W<'a> {
    Q8(&'a [u8]),
    F32(&'a [f32]),
}

pub struct Mat<'a> {
    pub w: W<'a>,
    pub rows: usize,
    pub cols: usize,
}

impl Mat<'_> {
    /// Row `r` as f32 values in `buf`.
    #[inline(always)]
    fn row<'b>(&'b self, r: usize, buf: &'b mut [f32]) -> &'b [f32] {
        match self.w {
            W::F32(w) => &w[r * self.cols..(r + 1) * self.cols],
            W::Q8(b) => {
                let rb = self.cols / 32 * 34;
                for (blk, o) in b[r * rb..(r + 1) * rb]
                    .as_chunks::<34>()
                    .0
                    .iter()
                    .zip(buf.as_chunks_mut::<32>().0)
                {
                    dequant_block(blk, o);
                }
                &buf[..self.cols]
            }
        }
    }
}

pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// `out[t][r] = bias[r] + Σ_i x[t][i] · W[r][i]` for `t` rows of `x`, on up to `threads`.
pub fn matmul(m: &Mat, x: &[f32], bias: Option<&[f32]>, threads: usize) -> Vec<f32> {
    let t = x.len() / m.cols;
    debug_assert_eq!(t * m.cols, x.len());
    let mut out = vec![0f32; t * m.rows];
    let work = t * m.rows * m.cols;
    let n = if work < 1 << 20 {
        1
    } else {
        threads.min(m.rows.div_ceil(4)).max(1)
    };
    let chunk = m.rows.div_ceil(n).next_multiple_of(4);
    if n == 1 {
        let mut local = vec![0f32; t * m.rows];
        block(m, x, 0..m.rows, &mut local);
        scatter(&local, 0..m.rows, m.rows, &mut out);
    } else {
        let parts: Vec<(std::ops::Range<usize>, Vec<f32>)> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..m.rows)
                .step_by(chunk)
                .map(|r0| {
                    let rs = r0..(r0 + chunk).min(m.rows);
                    s.spawn(move || {
                        let mut local = vec![0f32; t * rs.len()];
                        block(m, x, rs.clone(), &mut local);
                        (rs, local)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (rs, local) in parts {
            scatter(&local, rs, m.rows, &mut out);
        }
    }
    if let Some(b) = bias {
        for row in out.chunks_exact_mut(m.rows) {
            for (o, b) in row.iter_mut().zip(b) {
                *o += b;
            }
        }
    }
    out
}

/// `local` is `[rows.len()][t]`; write it into `out[t][total]`.
fn scatter(local: &[f32], rows: std::ops::Range<usize>, total: usize, out: &mut [f32]) {
    let n = rows.len();
    let t = local.len() / n.max(1);
    for (k, r) in rows.enumerate() {
        for ti in 0..t {
            out[ti * total + r] = local[k * t + ti];
        }
    }
}

fn block(m: &Mat, x: &[f32], rows: std::ops::Range<usize>, out: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
        // SAFETY: the CPU supports the features enabled on `block_fma`.
        unsafe { block_fma(m, x, rows, out) };
        return;
    }
    block_gen::<false>(m, x, rows, out);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn block_fma(m: &Mat, x: &[f32], rows: std::ops::Range<usize>, out: &mut [f32]) {
    block_gen::<true>(m, x, rows, out);
}

#[inline(always)]
fn fma<const F: bool>(a: f32, b: f32, c: f32) -> f32 {
    if F { a.mul_add(b, c) } else { a * b + c }
}

/// Four weight rows at a time against every row of `x`.
#[inline(always)]
fn block_gen<const F: bool>(m: &Mat, x: &[f32], rows: std::ops::Range<usize>, out: &mut [f32]) {
    let c = m.cols;
    let t = x.len() / c;
    let mut bufs = vec![0f32; 4 * c];
    let r0 = rows.start;
    let n = rows.len();
    let mut k = 0;
    while k < n {
        let nr = (n - k).min(4);
        let (b0, rest) = bufs.split_at_mut(c);
        let (b1, rest) = rest.split_at_mut(c);
        let (b2, b3) = rest.split_at_mut(c);
        let w0 = m.row(r0 + k, b0);
        let w1 = m.row(r0 + k + (1).min(nr - 1), b1);
        let w2 = m.row(r0 + k + (2).min(nr - 1), b2);
        let w3 = m.row(r0 + k + (3).min(nr - 1), b3);
        for ti in 0..t {
            let xs = &x[ti * c..(ti + 1) * c];
            let mut a = [[0f32; 8]; 4];
            let main = c / 8 * 8;
            for ((((xc, c0), c1), c2), c3) in xs
                .as_chunks::<8>()
                .0
                .iter()
                .zip(w0.as_chunks::<8>().0)
                .zip(w1.as_chunks::<8>().0)
                .zip(w2.as_chunks::<8>().0)
                .zip(w3.as_chunks::<8>().0)
            {
                for l in 0..8 {
                    a[0][l] = fma::<F>(c0[l], xc[l], a[0][l]);
                    a[1][l] = fma::<F>(c1[l], xc[l], a[1][l]);
                    a[2][l] = fma::<F>(c2[l], xc[l], a[2][l]);
                    a[3][l] = fma::<F>(c3[l], xc[l], a[3][l]);
                }
            }
            let mut s = a.map(|v| v.iter().sum::<f32>());
            for i in main..c {
                s[0] += w0[i] * xs[i];
                s[1] += w1[i] * xs[i];
                s[2] += w2[i] * xs[i];
                s[3] += w3[i] * xs[i];
            }
            for (j, v) in s.iter().enumerate().take(nr) {
                out[(k + j) * t + ti] = *v;
            }
        }
        k += nr;
    }
}

pub fn layer_norm(x: &[f32], g: &[f32], b: &[f32]) -> Vec<f32> {
    let d = g.len();
    let mut out = vec![0f32; x.len()];
    for (row, o) in x.chunks_exact(d).zip(out.chunks_exact_mut(d)) {
        let mean = row.iter().sum::<f32>() / d as f32;
        let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / d as f32;
        let inv = 1. / (var + 1e-5).sqrt();
        for i in 0..d {
            o[i] = (row[i] - mean) * inv * g[i] + b[i];
        }
    }
    out
}

#[inline]
pub fn sigmoid(x: f32) -> f32 {
    1. / (1. + (-x).exp())
}

#[inline]
pub fn silu(x: f32) -> f32 {
    x * sigmoid(x)
}

pub fn softmax(row: &mut [f32]) {
    let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.;
    for v in row.iter_mut() {
        *v = (*v - max).exp();
        sum += *v;
    }
    for v in row.iter_mut() {
        *v /= sum;
    }
}

pub fn argmax(v: &[f32]) -> usize {
    let mut best = 0;
    for (i, x) in v.iter().enumerate() {
        if *x > v[best] {
            best = i;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive(w: &[f32], rows: usize, cols: usize, x: &[f32]) -> Vec<f32> {
        let t = x.len() / cols;
        let mut o = vec![0.; t * rows];
        for ti in 0..t {
            for r in 0..rows {
                o[ti * rows + r] = (0..cols).map(|i| w[r * cols + i] * x[ti * cols + i]).sum();
            }
        }
        o
    }

    #[test]
    fn matmul_matches_naive() {
        let (rows, cols, t) = (37, 70, 5);
        let w: Vec<f32> = (0..rows * cols)
            .map(|i| ((i * 7 % 13) as f32 - 6.) / 5.)
            .collect();
        let x: Vec<f32> = (0..t * cols)
            .map(|i| ((i * 5 % 11) as f32 - 5.) / 3.)
            .collect();
        let m = Mat {
            w: W::F32(&w),
            rows,
            cols,
        };
        let want = naive(&w, rows, cols, &x);
        for th in [1, 3] {
            let got = matmul(&m, &x, None, th);
            for (a, b) in got.iter().zip(&want) {
                assert!((a - b).abs() < 1e-3, "{a} vs {b}");
            }
        }
    }

    #[test]
    fn q8_rows_dequantise() {
        // One row of 32: scale 0.5 (f16 0x3800), values -16..16.
        let mut b = vec![0x00, 0x38];
        b.extend((0..32).map(|i| (i as i8 - 16) as u8));
        let m = Mat {
            w: W::Q8(&b),
            rows: 1,
            cols: 32,
        };
        let x = vec![1f32; 32];
        let got = matmul(&m, &x, Some(&[1.]), 1);
        let want: f32 = (0..32).map(|i| (i as f32 - 16.) * 0.5).sum::<f32>() + 1.;
        assert!((got[0] - want).abs() < 1e-4);
    }
}
