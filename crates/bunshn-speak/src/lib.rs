//! Text to speech: Kokoro 82M (Apache-2.0 weights) run in pure Rust on Candle, fed by a
//! dictionary phonemiser (`g2p`). English only, British and American voices. Output is mono
//! 24 kHz.
//!
//! The model, a voice and the dictionaries are files in one folder; `files` lists them with
//! where to fetch them, so the caller decides how to download.

mod g2p;
mod kokoro;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use g2p::Lexicon;
use kokoro::{Kokoro, KokoroConfig};

/// Samples per second of `Speaker::speak`'s output.
pub const RATE: u32 = 24_000;
/// Download size of the model, for progress messages.
pub const MODEL_BYTES: u64 = 327_212_226;
/// The model reads at most this many phonemes at once.
const MAX_PHONEMES: usize = 500;
/// A shorter sentence is read with the next one.
const MIN_PHONEMES: usize = 30;
/// A sample no louder than this is silence (-40 dB).
const QUIET: u16 = 300;
/// The silence kept before and after a piece: a tenth and two fifths of a second.
const LEAD: usize = RATE as usize / 10;
const TRAIL: usize = RATE as usize * 2 / 5;
/// The most phonemes one request speaks, so its audio fits one frame (`MAX_FRAME`) with room
/// to spare: prose speaks about 1,300 samples a sound (2,000 characters gave 2,108 sounds,
/// 112 s), so 3,000 sounds is about 160 s, 3.8 M samples, under 12 MB even at postcard's
/// worst 3 bytes a sample. Ordinary text at `MAX_SPEAK_CHARS` fits with room.
const MAX_SOUNDS: usize = 3_000;
/// One voice: a style vector per phoneme count.
const STYLE: usize = 256;

// Pinned revisions: a file's size and SHA-256 below are those of this commit.
const HF: &str =
    "https://huggingface.co/hexgrad/Kokoro-82M/resolve/f3ff3571791e39611d31c381e3a41a3af07b4987";
const MISAKI: &str = "https://raw.githubusercontent.com/hexgrad/misaki/fba1236595f2d2bf21d414ba6e57d25256afada3/misaki/data";
const MODEL_FILE: &str = "kokoro-v1_0.pth";
const MODEL_SHA256: &str = "496dba118d1a58f5f3db2efc88dbdc216e0483fc89fe6e47ee1f2c53f18ad1e4";
/// The English voices: (id, bytes, SHA-256), from Hugging Face's LFS records.
#[rustfmt::skip]
const VOICES: &[(&str, u64, &str)] = &[
    ("af_alloy", 523425, "6d877149dd8b348fbad12e5845b7e43d975390e9f3b68a811d1d86168bef5aa3"),
    ("af_aoede", 523425, "c03bd1a4c3716c2d8eaa3d50022f62d5c31cfbd6e15933a00b17fefe13841cc4"),
    ("af_bella", 523425, "8cb64e02fcc8de0327a8e13817e49c76c945ecf0052ceac97d3081480e8e48d6"),
    ("af_heart", 523425, "0ab5709b8ffab19bfd849cd11d98f75b60af7733253ad0d67b12382a102cb4ff"),
    ("af_jessica", 523435, "cdfdccb8cc975aa34ee6b89642963b0064237675de0e41a30ae64cc958dd4e87"),
    ("af_kore", 523420, "8bfbc512321c3db49dff984ac675fa5ac7eaed5a96cc31104d3a9080e179d69d"),
    ("af_nicole", 523430, "c5561808bcf5250fe8c5f5de32caf2d94f27e57e95befdb098c5c85991d4c5da"),
    ("af_nova", 523420, "e0233676ddc21908c37a1f102f6b88a59e4e5c1bd764983616eb9eda629dbcd2"),
    ("af_river", 523425, "e149459bd9c084416b74756b9bd3418256a8b839088abb07d463730c369dab8f"),
    ("af_sarah", 523425, "49bd364ea3be9eb3e9685e8f9a15448c4883112a7c0ff7ab139fa4088b08cef9"),
    ("af_sky", 523351, "c799548aed06e0cb0d655a85a01b48e7f10484d71663f9a3045a5b9362e8512c"),
    ("am_adam", 523420, "ced7e284aba12472891be1da3ab34db84cc05cc02b5889535796dbf2d8b0cb34"),
    ("am_echo", 523420, "8bcfdc852bc985fb45c396c561e571ffb9183930071f962f1b50df5c97b161e8"),
    ("am_eric", 523420, "ada66f0eefff34ec921b1d7474d7ac8bec00cd863c170f1c534916e9b8212aae"),
    ("am_fenrir", 523430, "98e507eca1db08230ae3b6232d59c10aec9630022d19accac4f5d12fcec3c37a"),
    ("am_liam", 523420, "c82550757ddb31308b97f30040dda8c2d609a9e2de6135848d0a948368138518"),
    ("am_michael", 523435, "9a443b79a4b22489a5b0ab7c651a0bcd1a30bef675c28333f06971abbd47bd37"),
    ("am_onyx", 523420, "e8452be16cd0f6da7b4579eaf7b1e4506e92524882053d86d72b96b9a7fed584"),
    ("am_puck", 523420, "dd1d8973f4ce4b7d8ae407c77a435f485dabc052081b80ea75c4f30b84f36223"),
    ("am_santa", 523425, "7f2f7582fa2b1f160e90aafe6d0b442a685e773608b6667e545d743b073e97a7"),
    ("bf_alice", 523425, "d292651b6af6c0d81705c2580dcb4463fccc0ff7b8d618a471dbb4e45655b3f3"),
    ("bf_emma", 523420, "d0a423deabf4a52b4f49318c51742c54e21bb89bbbe9a12141e7758ddb5da701"),
    ("bf_isabella", 523440, "cdd4c37003805104d1d08fb1e05855c8fb2c68de24ca6e71f264a30aaa59eefd"),
    ("bf_lily", 523420, "6e09c2e481e2d53004d7e5ae7d3a325369e130a6f45c35a6002de75084be9285"),
    ("bm_daniel", 523430, "fc3fce4e9c12ed4dbc8fa9680cfe51ee190a96444ce7c3ad647549a30823fc5d"),
    ("bm_fable", 523425, "d44935f3135257a9064df99f007fc1342ff1aa767552b4a4fa4c3b2e6e59079c"),
    ("bm_george", 523430, "f1bc812213dc59774769e5c80004b13eeb79bd78130b11b2d7f934542dab811b"),
    ("bm_lewis", 523425, "b5204750dcba01029d2ac9cec17aec3b20a6d64073c579d694a23cb40effbd0e"),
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
    #[error("the text is too long to speak in one go: {0} sounds, at most {MAX_SOUNDS}")]
    TooLong(usize),
    #[error("speech model: {0}")]
    Model(String),
}

/// A known voice id ("bf_emma"): accent (a American, b British), f or m, a name. Only these
/// have pinned files, and no other string can name a file outside the voices folder.
pub fn valid_voice(voice: &str) -> bool {
    VOICES.iter().any(|(v, ..)| *v == voice)
}

/// The ids of all voices.
pub fn voices() -> impl Iterator<Item = &'static str> {
    VOICES.iter().map(|(v, ..)| *v)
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
    let Some(&(_, voice_bytes, voice_sha)) = VOICES.iter().find(|(v, ..)| *v == voice) else {
        return Vec::new();
    };
    let lang = if british(voice) { "gb" } else { "us" };
    let mut out = vec![
        Fetch {
            file: MODEL_FILE.into(),
            url: format!("{HF}/{MODEL_FILE}"),
            bytes: MODEL_BYTES,
            sha256: MODEL_SHA256,
        },
        Fetch {
            file: format!("voices/{voice}.pt"),
            url: format!("{HF}/voices/{voice}.pt"),
            bytes: voice_bytes,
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
    model: Kokoro,
    vocab: HashMap<char, u32>,
    voices: Mutex<HashMap<String, Arc<Vec<f32>>>>,
    /// By accent: `[american, british]`.
    lexicons: Mutex<[Option<Arc<Lexicon>>; 2]>,
}

impl Speaker {
    pub fn load(dir: &Path) -> Result<Self, Error> {
        // Kokoro's own `config.json` (Apache-2.0): sizes and the phoneme table.
        let config = KokoroConfig::from_bytes(include_str!("../config.json"))
            .map_err(|e| Error::Model(e.to_string()))?;
        let model = Kokoro::load(&config, &dir.join(MODEL_FILE))
            .map_err(|e| Error::Model(e.to_string()))?;
        Ok(Speaker {
            dir: dir.to_path_buf(),
            model,
            vocab: config
                .vocab
                .into_iter()
                .filter_map(|(k, v)| Some((k.chars().next()?, v)))
                .collect(),
            voices: Mutex::default(),
            lexicons: Mutex::default(),
        })
    }

    fn voice(&self, voice: &str) -> Result<Arc<Vec<f32>>, Error> {
        if !valid_voice(voice) {
            return Err(Error::Voice(voice.to_owned()));
        }
        let mut voices = self.voices.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = voices.get(voice) {
            return Ok(v.clone());
        }
        let path = self.dir.join("voices").join(format!("{voice}.pt"));
        let v =
            kokoro::read_voice(&path).map_err(|e| Error::File(path.display().to_string(), e))?;
        if v.len() < STYLE || !v.len().is_multiple_of(STYLE) {
            return Err(Error::Voice(voice.to_owned()));
        }
        let v = Arc::new(v);
        voices.insert(voice.to_owned(), v.clone());
        Ok(v)
    }

    fn lexicon(&self, british: bool) -> Result<Arc<Lexicon>, Error> {
        let mut l = self.lexicons.lock().unwrap_or_else(|e| e.into_inner());
        let slot = &mut l[usize::from(british)];
        if slot.is_none() {
            *slot = Some(Arc::new(Lexicon::load(&self.dir, british)?));
        }
        Ok(slot.clone().expect("just filled"))
    }

    /// `text` spoken by `voice`, as 16-bit mono samples at `RATE`.
    pub fn speak(&self, text: &str, voice: &str) -> Result<Vec<i16>, Error> {
        let style = self.voice(voice)?;
        let lexicon = self.lexicon(british(voice))?;
        let mut pcm = Vec::new();
        for chunk in chunks(&bounded(lexicon.phonemes(text))?) {
            let ids: Vec<u32> = chunk
                .chars()
                .filter_map(|c| self.vocab.get(&c).copied())
                .collect();
            if ids.is_empty() {
                continue;
            }
            // As Kokoro's own pipeline: row `len(phonemes) - 1`; the ids are padded with 0 at both ends.
            let row = (chunk.chars().count() - 1).min(style.len() / STYLE - 1);
            let mut padded = vec![0];
            padded.extend(&ids);
            padded.push(0);
            let wave = self
                .model
                .forward(&padded, &style[row * STYLE..(row + 1) * STYLE])
                .map_err(|e| Error::Model(e.to_string()))?;
            let wave: Vec<i16> = wave
                .iter()
                .map(|s| (s.clamp(-1., 1.) * 32767.) as i16)
                .collect();
            pcm.extend_from_slice(trimmed(&wave));
        }
        Ok(pcm)
    }
}

/// `wave` without most of the silence the model puts around what it reads: about a third of a
/// second before and three quarters after, which between two sentences is a long wait.
fn trimmed(wave: &[i16]) -> &[i16] {
    let loud = |s: &i16| s.unsigned_abs() > QUIET;
    let (Some(first), Some(last)) = (wave.iter().position(loud), wave.iter().rposition(loud))
    else {
        return wave;
    };
    &wave[first.saturating_sub(LEAD)..wave.len().min(last + 1 + TRAIL)]
}

/// `phonemes`, unless they are more than `MAX_SOUNDS`: checked before any model work, since
/// a short text can read long ("1111…" is read digit by digit).
fn bounded(phonemes: String) -> Result<String, Error> {
    let n = phonemes.chars().count();
    if n > MAX_SOUNDS {
        return Err(Error::TooLong(n));
    }
    Ok(phonemes)
}

/// Phonemes a sentence at a time, so the memory the model needs does not grow with the text. A
/// sentence too long for the model is cut after a pause where possible, else at a space.
fn chunks(phonemes: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: Vec<char> = phonemes.chars().collect();
    while !rest.is_empty() {
        let head = &rest[..rest.len().min(MAX_PHONEMES)];
        let sentence =
            (MIN_PHONEMES..head.len()).find(|&i| ".!?".contains(head[i - 1]) && head[i] == ' ');
        let cut = sentence.unwrap_or_else(|| {
            if rest.len() <= MAX_PHONEMES {
                return rest.len();
            }
            head.iter()
                .rposition(|c| ".!?;:,".contains(*c))
                .or_else(|| head.iter().rposition(|c| *c == ' '))
                .map_or(MAX_PHONEMES, |i| i + 1)
        });
        let piece: String = rest.drain(..cut).collect();
        if !piece.trim().is_empty() {
            out.push(piece.trim().to_owned());
        }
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
        for (v, ..) in VOICES {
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
    fn text_is_read_a_sentence_at_a_time() {
        let sentence = format!("{}.", "a".repeat(199));
        let text = [sentence.as_str(); 4].join(" ");
        assert_eq!(chunks(&text), [sentence.as_str(); 4]);
        // Short ones go together; a long one without a full stop is cut at a space.
        assert_eq!(chunks("jˈɛs. nˈO."), ["jˈɛs. nˈO."]);
        let long = chunks(&"word ".repeat(150));
        assert_eq!(long.len(), 2);
        assert!(long.iter().all(|p| p.chars().count() <= MAX_PHONEMES));
        assert_eq!(chunks("  "), Vec::<String>::new());
    }

    #[test]
    fn silence_around_a_sentence_is_cut_short() {
        let mut wave = vec![0i16; 20_000];
        wave.extend([1000, 0, -1000]);
        wave.extend([0; 30_000]);
        let cut = trimmed(&wave);
        assert_eq!(cut.len(), LEAD + 3 + TRAIL);
        assert_eq!(cut[LEAD], 1000);
        assert_eq!(trimmed(&[0, 5]), [0, 5]);
        assert_eq!(trimmed(&[900]), [900]);
    }

    #[test]
    fn digit_runs_cannot_make_endless_audio() {
        let lex = Lexicon::from_pairs(&[("two", "tˈuː"), ("the", "ðə")], true);
        // Within `MAX_SPEAK_CHARS`, but read digit by digit: about 10,000 sounds.
        let digits = "2".repeat(2_000);
        assert!(matches!(
            bounded(lex.phonemes(&digits)),
            Err(Error::TooLong(_))
        ));
        assert!(bounded(lex.phonemes("the 22")).is_ok());
    }

    /// The longest text a request takes, in ordinary prose, must stay under the cap.
    /// Needs the model files, as `real_speech`.
    #[test]
    #[ignore]
    fn real_long_speech() {
        let dir = PathBuf::from(std::env::var("BUNSHN_SPEAK_DIR").expect("BUNSHN_SPEAK_DIR"));
        let speaker = Speaker::load(&dir).unwrap();
        let para = "The reconnect bug came from a timer that was never cancelled, so every \
                    retry started another one. The fix keeps a single timer per connection \
                    and clears it when the socket closes. Tests now cover a dropped link, a \
                    sleep and a slow server, and all of them pass on Windows and Linux. ";
        let text: String = para.chars().cycle().take(2_000).collect();
        let n = speaker
            .lexicon(true)
            .unwrap()
            .phonemes(&text)
            .chars()
            .count();
        let t = std::time::Instant::now();
        let pcm = speaker.speak(&text, "bf_emma").unwrap();
        let secs = pcm.len() as f32 / RATE as f32;
        println!(
            "{n} sounds: {secs:.0} s, {} samples, in {:?}",
            pcm.len(),
            t.elapsed()
        );
        assert!(n <= MAX_SOUNDS, "{n}");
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
