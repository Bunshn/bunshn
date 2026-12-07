//! `Speak`: text to speech for clients that read replies aloud (the phone app). The Kokoro
//! model loads on the first request and unloads after 5 minutes idle. Missing files (model,
//! voice, dictionaries) are fetched with the system `curl`, like the dictation weights.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use bunshn_protocol::{MAX_SPEAK_CHARS, ProtoError, Response};
use bunshn_speak::{MODEL_BYTES, RATE, Speaker};

use crate::store::bad;

const IDLE: Duration = Duration::from_secs(300);

/// The loaded model and when it was last used.
static SPEAKER: Mutex<Option<(Arc<Speaker>, Instant)>> = Mutex::new(None);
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
    let missing: Vec<(PathBuf, String)> = bunshn_speak::files(voice)
        .into_iter()
        .map(|(file, url)| (dir.join(file), url))
        .filter(|(path, _)| !path.exists())
        .collect();
    if !missing.is_empty() {
        download(missing);
        return Err(bad(format!(
            "The server is downloading the voice model ({} MB). Try again in a few minutes.",
            MODEL_BYTES >> 20
        )));
    }
    let speaker = speaker(&dir)?;
    let pcm = speaker.speak(text, voice).map_err(|e| bad(e.to_string()))?;
    Ok(Response::Audio { rate: RATE, pcm })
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
            if g.as_ref().is_none_or(|(_, used)| used.elapsed() >= IDLE) {
                *g = None;
                return;
            }
        }
    });
    Ok(s)
}

/// Fetch the files one after another with `curl` (resumable) into `<file>.part`, renamed when
/// complete. One run at a time; a later request starts it again for whatever is still missing.
fn download(files: Vec<(PathBuf, String)>) {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        for (path, url) in files {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut part = path.clone().into_os_string();
            part.push(".part");
            let mut cmd = Command::new("curl");
            cmd.args(["-fsSL", "-C", "-", "-o"])
                .arg(&part)
                .arg(&url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt as _;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            if cmd.status().is_ok_and(|s| s.success()) {
                let _ = std::fs::rename(&part, &path);
            } else {
                eprintln!("speak: could not download {url}");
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
