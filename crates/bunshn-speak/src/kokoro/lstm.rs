//! LSTM (Long Short-Term Memory) implementation for candle.
//!
//! Provides inference-only LSTM layers compatible with PyTorch weight
//! format. Used by Kokoro's text encoder and prosody predictor.

use candle_core::{Result, Tensor};
use candle_nn::VarBuilder;

/// A single LSTM layer (unidirectional or bidirectional).
///
/// Compatible with PyTorch's `nn.LSTM` weight naming:
/// - `weight_ih_l0` shape `[4 * hidden, input]`
/// - `weight_hh_l0` shape `[4 * hidden, hidden]`
/// - `bias_ih_l0` shape `[4 * hidden]`
/// - `bias_hh_l0` shape `[4 * hidden]`
/// - For reverse: `weight_ih_l0_reverse`, etc.
pub struct Lstm {
    layers: Vec<LstmLayer>,
    bidirectional: bool,
}

struct LstmLayer {
    weight_ih: Tensor,
    weight_hh: Tensor,
    bias_ih: Tensor,
    bias_hh: Tensor,
    // Reverse direction weights (only for bidirectional)
    weight_ih_rev: Option<Tensor>,
    weight_hh_rev: Option<Tensor>,
    bias_ih_rev: Option<Tensor>,
    bias_hh_rev: Option<Tensor>,
    hidden_size: usize,
}

impl Lstm {
    /// Load an LSTM from a VarBuilder.
    ///
    /// `num_layers`: number of stacked LSTM layers
    /// `input_size`: input feature dimension
    /// `hidden_size`: hidden state dimension
    /// `bidirectional`: whether to use bidirectional LSTM
    pub fn load(
        num_layers: usize,
        input_size: usize,
        hidden_size: usize,
        bidirectional: bool,
        vb: VarBuilder,
    ) -> Result<Self> {
        let mut layers = Vec::with_capacity(num_layers);
        let dir_factor = if bidirectional { 2 } else { 1 };

        for layer_idx in 0..num_layers {
            let in_size = if layer_idx == 0 {
                input_size
            } else {
                hidden_size * dir_factor
            };

            let weight_ih = vb.get(
                (4 * hidden_size, in_size),
                &format!("weight_ih_l{}", layer_idx),
            )?;
            let weight_hh = vb.get(
                (4 * hidden_size, hidden_size),
                &format!("weight_hh_l{}", layer_idx),
            )?;
            let bias_ih = vb.get(4 * hidden_size, &format!("bias_ih_l{}", layer_idx))?;
            let bias_hh = vb.get(4 * hidden_size, &format!("bias_hh_l{}", layer_idx))?;

            let (weight_ih_rev, weight_hh_rev, bias_ih_rev, bias_hh_rev) = if bidirectional {
                let w_ih = vb.get(
                    (4 * hidden_size, in_size),
                    &format!("weight_ih_l{}_reverse", layer_idx),
                )?;
                let w_hh = vb.get(
                    (4 * hidden_size, hidden_size),
                    &format!("weight_hh_l{}_reverse", layer_idx),
                )?;
                let b_ih = vb.get(4 * hidden_size, &format!("bias_ih_l{}_reverse", layer_idx))?;
                let b_hh = vb.get(4 * hidden_size, &format!("bias_hh_l{}_reverse", layer_idx))?;
                (Some(w_ih), Some(w_hh), Some(b_ih), Some(b_hh))
            } else {
                (None, None, None, None)
            };

            layers.push(LstmLayer {
                weight_ih,
                weight_hh,
                bias_ih,
                bias_hh,
                weight_ih_rev,
                weight_hh_rev,
                bias_ih_rev,
                bias_hh_rev,
                hidden_size,
            });
        }

        Ok(Self {
            layers,
            bidirectional,
        })
    }

    /// Forward pass through the LSTM.
    ///
    /// `input`: tensor of shape `[batch, seq_len, input_size]`
    ///
    /// Returns output of shape `[batch, seq_len, hidden_size * num_directions]`
    pub fn forward(&self, input: &Tensor) -> Result<Tensor> {
        let mut current = input.clone();

        for layer in &self.layers {
            current = layer.forward(&current, self.bidirectional)?;
        }

        Ok(current)
    }
}

impl LstmLayer {
    fn forward(&self, input: &Tensor, bidirectional: bool) -> Result<Tensor> {
        let fwd = self.forward_direction(
            input,
            &self.weight_ih,
            &self.weight_hh,
            &self.bias_ih,
            &self.bias_hh,
            false,
        )?;

        if bidirectional {
            let rev = self.forward_direction(
                input,
                self.weight_ih_rev.as_ref().unwrap(),
                self.weight_hh_rev.as_ref().unwrap(),
                self.bias_ih_rev.as_ref().unwrap(),
                self.bias_hh_rev.as_ref().unwrap(),
                true,
            )?;
            Tensor::cat(&[&fwd, &rev], 2)
        } else {
            Ok(fwd)
        }
    }

    fn forward_direction(
        &self,
        input: &Tensor,
        weight_ih: &Tensor,
        weight_hh: &Tensor,
        bias_ih: &Tensor,
        bias_hh: &Tensor,
        reverse: bool,
    ) -> Result<Tensor> {
        // Bunshn: the input projection runs once for all steps, and the recurrence runs in
        // plain Rust; per-step tensor ops cost more than the arithmetic here.
        let (batch, seq_len, in_size) = input.dims3()?;
        let hs = self.hidden_size;
        let xw: Vec<f32> = input
            .reshape((batch * seq_len, in_size))?
            .matmul(&weight_ih.t()?)?
            .broadcast_add(&bias_ih.add(bias_hh)?)?
            .flatten_all()?
            .to_vec1()?;
        let w_hh: Vec<f32> = weight_hh.flatten_all()?.to_vec1()?;
        let sigmoid = |x: f32| 1. / (1. + (-x).exp());
        let mut out = vec![0f32; batch * seq_len * hs];
        let mut gates = vec![0f32; 4 * hs];
        for b in 0..batch {
            let mut h = vec![0f32; hs];
            let mut c = vec![0f32; hs];
            for step in 0..seq_len {
                let t = if reverse { seq_len - 1 - step } else { step };
                let x = &xw[(b * seq_len + t) * 4 * hs..][..4 * hs];
                for (j, g) in gates.iter_mut().enumerate() {
                    *g = x[j] + dot(&w_hh[j * hs..(j + 1) * hs], &h);
                }
                // Gate order: input, forget, cell, output.
                for k in 0..hs {
                    let i = sigmoid(gates[k]);
                    let f = sigmoid(gates[hs + k]);
                    let g = gates[2 * hs + k].tanh();
                    let o = sigmoid(gates[3 * hs + k]);
                    c[k] = f * c[k] + i * g;
                    h[k] = o * c[k].tanh();
                }
                out[(b * seq_len + t) * hs..][..hs].copy_from_slice(&h);
            }
        }
        Tensor::from_vec(out, (batch, seq_len, hs), input.device())
    }
}

/// Dot product in 8 independent lanes, so the compiler can vectorise it.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let (ac, ar) = a.as_chunks::<8>();
    let (bc, br) = b.as_chunks::<8>();
    for (x, y) in ac.iter().zip(bc) {
        for l in 0..8 {
            acc[l] += x[l] * y[l];
        }
    }
    acc.iter().sum::<f32>() + ar.iter().zip(br).map(|(x, y)| x * y).sum::<f32>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use candle_core::{DType, Device};

    /// The plain-Rust recurrence must match PyTorch's LSTM step written in tensor ops.
    #[test]
    fn recurrence_matches_tensor_ops() {
        let device = Device::Cpu;
        let (hs, input_size, len) = (5, 3, 7);
        let rand = |s: &[usize]| Tensor::randn(0f32, 0.5, s, &device).unwrap();
        let layer = LstmLayer {
            weight_ih: rand(&[4 * hs, input_size]),
            weight_hh: rand(&[4 * hs, hs]),
            bias_ih: rand(&[4 * hs]),
            bias_hh: rand(&[4 * hs]),
            weight_ih_rev: None,
            weight_hh_rev: None,
            bias_ih_rev: None,
            bias_hh_rev: None,
            hidden_size: hs,
        };
        let x = rand(&[1, len, input_size]);
        for reverse in [false, true] {
            let got = layer
                .forward_direction(
                    &x,
                    &layer.weight_ih,
                    &layer.weight_hh,
                    &layer.bias_ih,
                    &layer.bias_hh,
                    reverse,
                )
                .unwrap();
            let mut h = Tensor::zeros((1, hs), DType::F32, &device).unwrap();
            let mut c = h.clone();
            let mut outs = vec![None; len];
            let steps: Vec<usize> = if reverse {
                (0..len).rev().collect()
            } else {
                (0..len).collect()
            };
            for t in steps {
                let xt = x.narrow(1, t, 1).unwrap().squeeze(1).unwrap();
                let g = (xt.matmul(&layer.weight_ih.t().unwrap()).unwrap()
                    + h.matmul(&layer.weight_hh.t().unwrap()).unwrap())
                .unwrap()
                .broadcast_add(&(&layer.bias_ih + &layer.bias_hh).unwrap())
                .unwrap();
                let gate = |i: usize| g.narrow(1, i * hs, hs).unwrap();
                let sig = |t: Tensor| candle_nn::ops::sigmoid(&t).unwrap();
                c = ((sig(gate(1)) * &c).unwrap() + (sig(gate(0)) * gate(2).tanh().unwrap()))
                    .unwrap();
                h = (sig(gate(3)) * c.tanh().unwrap()).unwrap();
                outs[t] = Some(h.unsqueeze(1).unwrap());
            }
            let want = Tensor::cat(&outs.into_iter().flatten().collect::<Vec<_>>(), 1).unwrap();
            let diff: f32 = (got - want)
                .unwrap()
                .abs()
                .unwrap()
                .flatten_all()
                .unwrap()
                .max(0)
                .unwrap()
                .to_scalar()
                .unwrap();
            assert!(diff < 1e-5, "{reverse}: {diff}");
        }
    }

    #[test]
    fn test_lstm_output_shape() {
        let device = Device::Cpu;
        let dtype = candle_core::DType::F32;

        let hidden = 32;
        let input_size = 16;

        // Create mock weights
        let weight_ih = Tensor::randn(0f32, 0.1, (4 * hidden, input_size), &device).unwrap();
        let weight_hh = Tensor::randn(0f32, 0.1, (4 * hidden, hidden), &device).unwrap();
        let bias_ih = Tensor::zeros(4 * hidden, dtype, &device).unwrap();
        let bias_hh = Tensor::zeros(4 * hidden, dtype, &device).unwrap();

        let layer = LstmLayer {
            weight_ih,
            weight_hh,
            bias_ih,
            bias_hh,
            weight_ih_rev: None,
            weight_hh_rev: None,
            bias_ih_rev: None,
            bias_hh_rev: None,
            hidden_size: hidden,
        };

        let lstm = Lstm {
            layers: vec![layer],
            bidirectional: false,
        };

        let input = Tensor::randn(0f32, 1.0, (2, 10, input_size), &device).unwrap();
        let output = lstm.forward(&input).unwrap();
        assert_eq!(output.dims(), &[2, 10, hidden]);
    }
}
