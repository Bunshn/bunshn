//! Text to speech: Kokoro 82M (Apache-2.0 weights) run by ONNX Runtime, fed by a dictionary
//! phonemiser (`g2p`). English only, British and American voices. Output is mono 24 kHz.
//!
//! The model, a voice and the dictionaries are files in one folder; `files` lists them with
//! where to fetch them, so the caller decides how to download.

mod g2p;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use g2p::Lexicon;
use ort::{session::Session, value::Tensor};

/// Samples per second of `Speaker::speak`'s output.
pub const RATE: u32 = 24_000;
/// Download size of the model, for progress messages.
pub const MODEL_BYTES: u64 = 325_532_232;
/// The model reads at most this many phonemes at once.
const MAX_PHONEMES: usize = 500;
/// One voice: a style vector per phoneme count.
const STYLE: usize = 256;

const HF: &str = "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main";
const MISAKI: &str = "https://raw.githubusercontent.com/hexgrad/misaki/main/misaki/data";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: {1}")]
    File(String, String),
    #[error("unknown voice {0:?}")]
    Voice(String),
    #[error("speech model: {0}")]
    Model(String),
}

/// A voice id is two letters, an underscore and a name ("bf_emma"): accent (a American,
/// b British), then f or m. Anything else could name a file outside the voices folder.
pub fn valid_voice(voice: &str) -> bool {
    let b = voice.as_bytes();
    b.len() > 3
        && b.len() <= 24
        && matches!(b[0], b'a' | b'b')
        && matches!(b[1], b'f' | b'm')
        && b[2] == b'_'
        && b[3..].iter().all(u8::is_ascii_lowercase)
}

fn british(voice: &str) -> bool {
    voice.starts_with('b')
}

/// The files `voice` needs, as (path under the model folder, URL).
pub fn files(voice: &str) -> Vec<(String, String)> {
    let lang = if british(voice) { "gb" } else { "us" };
    vec![
        ("model.onnx".into(), format!("{HF}/onnx/model.onnx")),
        (
            format!("voices/{voice}.bin"),
            format!("{HF}/voices/{voice}.bin"),
        ),
        (
            format!("{lang}_gold.json"),
            format!("{MISAKI}/{lang}_gold.json"),
        ),
        (
            format!("{lang}_silver.json"),
            format!("{MISAKI}/{lang}_silver.json"),
        ),
    ]
}

/// The loaded model, plus the voices and dictionaries used so far.
pub struct Speaker {
    dir: PathBuf,
    session: Mutex<Session>,
    vocab: HashMap<char, i64>,
    voices: Mutex<HashMap<String, std::sync::Arc<Vec<f32>>>>,
    /// By accent: `[american, british]`.
    lexicons: Mutex<[Option<std::sync::Arc<Lexicon>>; 2]>,
}

impl Speaker {
    pub fn load(dir: &Path) -> Result<Self, Error> {
        let model = |e: ort::Error| Error::Model(e.to_string());
        // Telemetry off: official ONNX Runtime builds can report usage on Windows.
        let env = ort::init()
            .with_name("bunshn")
            .with_telemetry(false)
            .build()
            .map_err(model)?;
        let session = Session::builder(&env)
            .map_err(model)?
            .commit_from_file(dir.join("model.onnx"))
            .map_err(model)?;
        // Kokoro's phoneme table (its `config.json`, Apache-2.0).
        let vocab: HashMap<String, i64> = serde_json::from_str(include_str!("../vocab.json"))
            .map_err(|e| Error::Model(e.to_string()))?;
        Ok(Speaker {
            dir: dir.to_path_buf(),
            session: Mutex::new(session),
            vocab: vocab
                .into_iter()
                .filter_map(|(k, v)| Some((k.chars().next()?, v)))
                .collect(),
            voices: Mutex::default(),
            lexicons: Mutex::default(),
        })
    }

    fn voice(&self, voice: &str) -> Result<std::sync::Arc<Vec<f32>>, Error> {
        if !valid_voice(voice) {
            return Err(Error::Voice(voice.to_owned()));
        }
        let mut voices = self.voices.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = voices.get(voice) {
            return Ok(v.clone());
        }
        let path = self.dir.join("voices").join(format!("{voice}.bin"));
        let bytes = std::fs::read(&path)
            .map_err(|e| Error::File(path.display().to_string(), e.to_string()))?;
        let v: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        if v.len() < STYLE || !v.len().is_multiple_of(STYLE) {
            return Err(Error::Voice(voice.to_owned()));
        }
        let v = std::sync::Arc::new(v);
        voices.insert(voice.to_owned(), v.clone());
        Ok(v)
    }

    fn lexicon(&self, british: bool) -> Result<std::sync::Arc<Lexicon>, Error> {
        let mut l = self.lexicons.lock().unwrap_or_else(|e| e.into_inner());
        let slot = &mut l[usize::from(british)];
        if slot.is_none() {
            *slot = Some(std::sync::Arc::new(Lexicon::load(&self.dir, british)?));
        }
        Ok(slot.clone().expect("just filled"))
    }

    /// `text` spoken by `voice`, as 16-bit mono samples at `RATE`.
    pub fn speak(&self, text: &str, voice: &str) -> Result<Vec<i16>, Error> {
        let style = self.voice(voice)?;
        let lexicon = self.lexicon(british(voice))?;
        let mut pcm = Vec::new();
        for chunk in chunks(&lexicon.phonemes(text)) {
            let ids: Vec<i64> = chunk
                .chars()
                .filter_map(|c| self.vocab.get(&c).copied())
                .collect();
            if ids.is_empty() {
                continue;
            }
            // The style row is picked by length; the ids are padded with 0 at both ends.
            let row = ids.len().min(style.len() / STYLE - 1);
            let style = style[row * STYLE..(row + 1) * STYLE].to_vec();
            let mut padded = vec![0i64];
            padded.extend(&ids);
            padded.push(0);
            let model = |e: ort::Error| Error::Model(e.to_string());
            let n = padded.len();
            let inputs = ort::inputs![
                "input_ids" => Tensor::from_array(([1, n], padded)).map_err(model)?,
                "style" => Tensor::from_array(([1, STYLE], style)).map_err(model)?,
                "speed" => Tensor::from_array(([1usize], vec![1f32])).map_err(model)?,
            ];
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            let out = session.run(inputs).map_err(model)?;
            let (_, wave) = out[0].try_extract_tensor::<f32>().map_err(model)?;
            pcm.extend(wave.iter().map(|s| (s.clamp(-1., 1.) * 32767.) as i16));
        }
        Ok(pcm)
    }
}

/// Phonemes in pieces the model accepts, cut after a pause where possible, else at a space.
fn chunks(phonemes: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: Vec<char> = phonemes.chars().collect();
    while rest.len() > MAX_PHONEMES {
        let head = &rest[..MAX_PHONEMES];
        let cut = head
            .iter()
            .rposition(|c| ".!?;:,".contains(*c))
            .or_else(|| head.iter().rposition(|c| *c == ' '))
            .map_or(MAX_PHONEMES, |i| i + 1);
        out.push(rest[..cut].iter().collect::<String>().trim().to_owned());
        rest.drain(..cut);
    }
    let tail: String = rest.into_iter().collect();
    if !tail.trim().is_empty() {
        out.push(tail.trim().to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_ids_cannot_name_other_files() {
        assert!(valid_voice("bf_emma"));
        assert!(valid_voice("am_michael"));
        for bad in [
            "",
            "bf_",
            "../x",
            "bf_../a",
            "xx_emma",
            "bf_Emma",
            "bf_emma.bin",
        ] {
            assert!(!valid_voice(bad), "{bad}");
        }
    }

    #[test]
    fn long_text_is_cut_at_pauses() {
        let sentence = format!("{}.", "a".repeat(199));
        let text = [sentence.as_str(); 4].join(" ");
        let parts = chunks(&text);
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|p| p.chars().count() <= MAX_PHONEMES));
        assert!(parts[0].ends_with('.'));
        assert_eq!(chunks("  "), Vec::<String>::new());
    }

    /// Needs the model files: `BUNSHN_SPEAK_DIR=<folder> cargo test -p bunshn-speak -- --ignored`.
    /// Writes `speak-test.wav` there.
    #[test]
    #[ignore]
    fn real_speech() {
        let dir = PathBuf::from(std::env::var("BUNSHN_SPEAK_DIR").expect("BUNSHN_SPEAK_DIR"));
        let speaker = Speaker::load(&dir).unwrap();
        let t = std::time::Instant::now();
        let pcm = speaker
            .speak(
                "The tests pass now. The reconnect bug came from a timer that was never cancelled.",
                "bf_emma",
            )
            .unwrap();
        let secs = pcm.len() as f32 / RATE as f32;
        println!("{secs:.1} s of speech in {:?}", t.elapsed());
        assert!(secs > 3. && secs < 12., "{secs}");
        let mut wav = Vec::new();
        let data = pcm.len() as u32 * 2;
        wav.extend(b"RIFF");
        wav.extend((36 + data).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(RATE.to_le_bytes());
        wav.extend((RATE * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data.to_le_bytes());
        wav.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
        std::fs::write(dir.join("speak-test.wav"), wav).unwrap();
    }
}
