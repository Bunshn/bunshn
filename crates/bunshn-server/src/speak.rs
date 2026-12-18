//! `Speak`: text to speech for clients that read replies aloud (the phone app). The Kokoro
//! model loads on the first request and unloads after 5 minutes idle. Missing files (model,
//! voice, dictionaries) are fetched and checked by `bunshn_dictate::download`, like the
//! dictation weights.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use bunshn_dictate::download;
use bunshn_protocol::{MAX_SPEAK_CHARS, ProtoError, Response};
use bunshn_speak::{Fetch, MODEL_BYTES, RATE, Speaker};

use crate::store::bad;

const IDLE: Duration = Duration::from_secs(300);

/// The loaded model and when it was last used.
static SPEAKER: Mutex<Option<(Arc<Speaker>, Instant)>> = Mutex::new(None);
/// Held while text is spoken: requests run one at a time, so several cannot multiply the
/// model's memory and CPU use.
static BUSY: Mutex<()> = Mutex::new(());
static DOWNLOADING: AtomicBool = AtomicBool::new(false);

/// The model folder: `BUNSHN_SPEAK_DIR`, else `<data>/models/kokoro`.
fn model_dir(data: &Path) -> PathBuf {
    std::env::var_os("BUNSHN_SPEAK_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| data.join("models").join("kokoro"))
}

pub fn run(data: &Path, text: &str, voice: &str) -> Result<Response, ProtoError> {
    if text.chars().count() > MAX_SPEAK_CHARS {
        return Err(bad(format!(
            "the text is longer than {MAX_SPEAK_CHARS} characters"
        )));
    }
    // Checked before it becomes part of a path and a URL.
    if !bunshn_speak::valid_voice(voice) {
        return Err(bad(format!("unknown voice {voice:?}")));
    }
    let dir = model_dir(data);
    let missing: Vec<(PathBuf, Fetch)> = bunshn_speak::files(voice)
        .into_iter()
        .map(|f| (dir.join(&f.file), f))
        .filter(|(path, _)| !path.exists())
        .collect();
    if !missing.is_empty() {
        fetch(missing);
        return Err(bad(format!(
            "The server is downloading the voice model ({} MB). Try again in a few minutes.",
            MODEL_BYTES >> 20
        )));
    }
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let speaker = speaker(&dir)?;
    let pcm = speaker.speak(text, voice).map_err(|e| bad(e.to_string()));
    drop(speaker);
    touch();
    Ok(Response::Audio {
        rate: RATE,
        pcm: pcm?,
    })
}

/// Mark the cached model as just used, so idle time counts from the end of a request.
fn touch() {
    if let Some((_, used)) = SPEAKER.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        *used = Instant::now();
    }
}

/// The cached model, loading it first if needed. The first load starts a sweeper that drops
/// the model once it has been idle for `IDLE`.
fn speaker(dir: &Path) -> Result<Arc<Speaker>, ProtoError> {
    let mut g = SPEAKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((s, used)) = g.as_mut() {
        *used = Instant::now();
        return Ok(s.clone());
    }
    let s = Arc::new(Speaker::load(dir).map_err(|e| bad(e.to_string()))?);
    *g = Some((s.clone(), Instant::now()));
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(30));
            let mut g = SPEAKER.lock().unwrap_or_else(|e| e.into_inner());
            // A request holding a clone is still running: keep it.
            if g.as_ref()
                .is_none_or(|(s, used)| Arc::strong_count(s) == 1 && used.elapsed() >= IDLE)
            {
                *g = None;
                return;
            }
        }
    });
    Ok(s)
}

/// Fetch the missing files one after another in the background, each checked against its
/// pinned size and SHA-256. One run at a time; a later request starts it again for whatever
/// is still missing.
fn fetch(files: Vec<(PathBuf, Fetch)>) {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        for (path, f) in files {
            let done = download::start_url(&f.url, &path, f.bytes).and_then(|mut child| {
                let ok = child.wait().is_ok_and(|s| s.success());
                download::finish_file(ok, &path, f.bytes, f.sha256)
            });
            if let Err(e) = done {
                eprintln!("speak: {}: {e}", f.file);
                break;
            }
        }
        DOWNLOADING.store(false, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn bad_requests_are_refused_before_any_model_work() {
        let data = Path::new("no-such-dir");
        let long = "a".repeat(bunshn_protocol::MAX_SPEAK_CHARS + 1);
        let err = super::run(data, &long, "bf_emma").unwrap_err();
        assert!(err.message.contains("longer"), "{}", err.message);
        let err = super::run(data, "hi", "../../etc/passwd").unwrap_err();
        assert!(err.message.contains("unknown voice"), "{}", err.message);
    }
}
