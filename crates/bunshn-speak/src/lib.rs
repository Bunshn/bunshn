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

// Pinned revisions: a file's size and SHA-256 below are those of this commit.
const HF: &str = "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231";
const MISAKI: &str = "https://raw.githubusercontent.com/hexgrad/misaki/fba1236595f2d2bf21d414ba6e57d25256afada3/misaki/data";
const MODEL_SHA256: &str = "8fbea51ea711f2af382e88c833d9e288c6dc82ce5e98421ea61c058ce21a34cb";
const VOICE_BYTES: u64 = 522_240;
/// The English voices and the SHA-256 of each one's file (Hugging Face's LFS ids).
const VOICES: &[(&str, &str)] = &[
    (
        "af_alloy",
        "c4a6b876047fd7fb472edf4ebd63cfac7c3b958a7cae7c106e8f038ca6308c45",
    ),
    (
        "af_aoede",
        "4a004c33430762e2461eedb2013fad808ef4ab3121f5300f554476caf58d8361",
    ),
    (
        "af_bella",
        "f69d836209b78eb8c66e75e3cda491e26ea838a3674257e9d4e5703cbaf55c8b",
    ),
    (
        "af_heart",
        "d583ccff3cdca2f7fae535cb998ac07e9fcb90f09737b9a41fa2734ec44a8f0b",
    ),
    (
        "af_jessica",
        "a240a5e3c15b43563d6e923bdca8ef5613a23471d9b77653694012435df23bd8",
    ),
    (
        "af_kore",
        "9be5221b6a941c04b561959b8ff0b06e809444dcc4ab7e75a7b23606f691819e",
    ),
    (
        "af_nicole",
        "cd2191ab31b914ed7b318416b0e4440fdf392ddad9106a060819aa600a64f59a",
    ),
    (
        "af_nova",
        "18778272caa0d0eebaea251c35fd635f038434f9eee5e691d02a174bd328414f",
    ),
    (
        "af_river",
        "00a2bcf82b1d86e8f19902ede58c65ccf6c0e43b44b7d74fad54e5d8933c9c30",
    ),
    (
        "af_sarah",
        "4409fbc125afabacc615d94db5398d847006a737b0247d6892b7a9a0007a2f0a",
    ),
    (
        "af_sky",
        "4435255c9744f3f31659e0d714ab7689bf65d9e77ec1cce060f083912614f0b9",
    ),
    (
        "am_adam",
        "162b035ed91cfc48b6046982184c645f72edcdd1b82843347f605d7bf7b15716",
    ),
    (
        "am_echo",
        "3968b92c3c4cd1c4416dbded36c13eaa388a90d5788d02a13e4d781f5f8cf3c3",
    ),
    (
        "am_eric",
        "e8b5be17edd1e3636901ce7598baafe2dc8dd8ff707a0c23bf9e461add7e2832",
    ),
    (
        "am_fenrir",
        "c27989f741f7ee34d273a39d8a595cc0837d35f5ced9a29b7cc162614616df43",
    ),
    (
        "am_liam",
        "52403be32fd047c6a44517cb0bcd6b134f2a18baa73e70ef41651e0eab921ade",
    ),
    (
        "am_michael",
        "1d1f21dd8da39c30705cd4c75d039d265e9bc4a2a93ed09bc9e1b1225eb95ba1",
    ),
    (
        "am_onyx",
        "da5d135b424164916d75a68ffb4c2abce3d7d5ccc82dd1ee6cf447ce286145e6",
    ),
    (
        "am_puck",
        "fcf73c989033e9233e0b98713eca600c8c74dcc1614b37009d5450ff4a2274a0",
    ),
    (
        "am_santa",
        "61150cf726ab6c5ed7a99f90a304f91f5a72c00c592e89ec94e5df11c319227a",
    ),
    (
        "bf_alice",
        "08afa6ba24da61ea5e8efa139e5aadc938d83f0a6da5a900adaf763ac1da5573",
    ),
    (
        "bf_emma",
        "669fe0647f9dd04fcab92f1439a40eeb4c8b4ab1f82e4996fe3d918ce4a63b73",
    ),
    (
        "bf_isabella",
        "3754352c4aaa46d17f27654ab7518d65b62ad6163a0f55a5f4330c2da2c4e94f",
    ),
    (
        "bf_lily",
        "5e0ee32ebe64a467124976b14e69590746f1c4ce41a12b587a50c862edfea335",
    ),
    (
        "bm_daniel",
        "6b3194bbceffb746733cbc22c8f593dd44e401a71d53895a2dca891bc595a1e8",
    ),
    (
        "bm_fable",
        "f889083196807b4adb15e9204252165f503b8d33d3982e681c52443c49d798f1",
    ),
    (
        "bm_george",
        "c4b235a4c1f2cd3b939fed08b899ce9385638b763f7b73a59616c4fc9bd6c9bc",
    ),
    (
        "bm_lewis",
        "b8f671cef828c30e66fdf0b0756a76bba58f6bb3398cbbf27058642acbcedb97",
    ),
];
/// The dictionaries: (file, bytes, SHA-256). Checked against the commit's git blob ids.
const DICTS: [(&str, u64, &str); 4] = [
    (
        "us_gold.json",
        3_000_469,
        "dc414872a49a28ae6c141463d502fd945f3b2fde040484fdc47d00cc4612686f",
    ),
    (
        "us_silver.json",
        3_099_517,
        "de8f67be911bb6c659187b4a65fd966b6a30e56350e0f790d763210b053ac475",
    ),
    (
        "gb_gold.json",
        2_838_552,
        "29e62f4b60261c88f7f3c2c7811ca3825978948090b72d2b27d565b729282f71",
    ),
    (
        "gb_silver.json",
        3_663_898,
        "48131e2d92ccc41655f4543e87e0f938e71463eb5a54be7f0693bb712ebb6bce",
    ),
];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: {1}")]
    File(String, String),
    #[error("unknown voice {0:?}")]
    Voice(String),
    #[error("speech model: {0}")]
    Model(String),
}

/// A known voice id ("bf_emma"): accent (a American, b British), f or m, a name. Only these
/// have pinned files, and no other string can name a file outside the voices folder.
pub fn valid_voice(voice: &str) -> bool {
    VOICES.iter().any(|(v, _)| *v == voice)
}

fn british(voice: &str) -> bool {
    voice.starts_with('b')
}

/// One file the model folder needs.
pub struct Fetch {
    /// Path under the model folder.
    pub file: String,
    pub url: String,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// The files `voice` needs; empty for an unknown voice.
pub fn files(voice: &str) -> Vec<Fetch> {
    let Some((_, voice_sha)) = VOICES.iter().find(|(v, _)| *v == voice) else {
        return Vec::new();
    };
    let lang = if british(voice) { "gb" } else { "us" };
    let mut out = vec![
        Fetch {
            file: "model.onnx".into(),
            url: format!("{HF}/onnx/model.onnx"),
            bytes: MODEL_BYTES,
            sha256: MODEL_SHA256,
        },
        Fetch {
            file: format!("voices/{voice}.bin"),
            url: format!("{HF}/voices/{voice}.bin"),
            bytes: VOICE_BYTES,
            sha256: voice_sha,
        },
    ];
    out.extend(
        DICTS
            .iter()
            .filter(|(f, ..)| f.starts_with(lang))
            .map(|&(f, bytes, sha256)| Fetch {
                file: f.into(),
                url: format!("{MISAKI}/{f}"),
                bytes,
                sha256,
            }),
    );
    out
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
            "bf_zzz",
        ] {
            assert!(!valid_voice(bad), "{bad}");
        }
        assert!(files("bf_zzz").is_empty());
        for (v, _) in VOICES {
            let f = files(v);
            assert_eq!(f.len(), 4, "{v}");
            assert!(
                f.iter()
                    .all(|f| f.sha256.len() == 64 && !f.file.contains("..")),
                "{v}"
            );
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
