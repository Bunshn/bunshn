//! Local dictation: NVIDIA Parakeet TDT 0.6B v3 (the official q8_0 GGUF) run on the CPU in
//! plain Rust, no ML runtime. The only download is the weights file.

pub mod download;
mod gguf;
mod math;
mod mel;
pub mod mic;
mod model;
pub mod play;
#[cfg(target_os = "linux")]
mod programs;

pub use mel::SAMPLE_RATE;
pub use model::Model;

/// File name of the weights in the models directory.
pub const MODEL_FILE: &str = "parakeet-tdt-0.6b-v3.q8_0.gguf";
pub const MODEL_URL: &str = "https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3/resolve/541d1f99c6b0c3cd0b11a95167540bb8edefd82b/parakeet-tdt-0.6b-v3.q8_0.gguf";
/// Size of the published file, for download progress and a completeness check.
pub const MODEL_BYTES: u64 = 713_975_456;
/// Lowercase hex SHA-256 of the file at that revision (its Hugging Face LFS oid).
pub const MODEL_SHA256: &str = "e3880d0aaaaf2c308ea2c35016b2b895c423eb3fda924c1b463d1c19b7f4d32e";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("bad model file: {0}")]
    Format(String),
    #[error("{0}")]
    Mic(String),
    #[error("{0}")]
    Speaker(String),
    #[error("this computer has no program to record sound: install the package pulseaudio-utils")]
    NoRecorder,
    #[error("this computer has no program to play sound: install the package pulseaudio-utils")]
    NoPlayer,
    #[error("sound is only built for Windows and Linux so far")]
    Unsupported,
    #[error("could not run curl to download the model: {0}")]
    Curl(std::io::Error),
    /// MB downloaded, MB expected.
    #[error("the speech model download stopped at {0} of {1} MB")]
    Incomplete(u64, u64),
    #[error("could not check the speech model: {0}")]
    Check(std::io::Error),
    /// SHA-256 found, expected.
    #[error("the downloaded speech model is corrupt (SHA-256 {0}, expected {1}) and was deleted")]
    Corrupt(String, String),
}

/// 16-bit PCM WAV at 16 kHz to samples (other rates are refused; channels are averaged).
pub fn read_wav(bytes: &[u8]) -> Result<Vec<f32>, Error> {
    let bad = |m: &str| Error::Format(format!("wav: {m}"));
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err(bad("not RIFF/WAVE"));
    }
    let (mut o, mut channels, mut rate, mut bits) = (12, 0u16, 0u32, 0u16);
    while o + 8 <= bytes.len() {
        let id = &bytes[o..o + 4];
        let len = u32::from_le_bytes(bytes[o + 4..o + 8].try_into().unwrap()) as usize;
        let body = bytes
            .get(o + 8..(o + 8 + len).min(bytes.len()))
            .unwrap_or(&[]);
        if id == b"fmt " && body.len() >= 16 {
            channels = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            if bits != 16 || channels == 0 {
                return Err(bad("only 16-bit PCM is supported"));
            }
            if rate as usize != SAMPLE_RATE {
                return Err(bad("sample rate must be 16 kHz"));
            }
            let ch = channels as usize;
            return Ok(body
                .chunks_exact(2 * ch)
                .map(|f| {
                    f.as_chunks::<2>()
                        .0
                        .iter()
                        .map(|s| i16::from_le_bytes(*s) as f32 / 32768.)
                        .sum::<f32>()
                        / ch as f32
                })
                .collect());
        }
        o += 8 + len + (len & 1);
    }
    Err(bad("no data chunk"))
}
