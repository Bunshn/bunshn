//! `Transcribe`: speech to text for clients too small to run the model (the phone app). The
//! Parakeet weights load on the first request and unload after 5 minutes idle. A missing
//! weights file is fetched with the system `curl`, the way the desktop does it.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use bunshn_dictate::{MODEL_BYTES, MODEL_FILE, MODEL_URL, Model};
use bunshn_protocol::{MAX_TRANSCRIBE_SAMPLES, ProtoError, Response};

use crate::store::bad;

const IDLE: Duration = Duration::from_secs(300);

/// The loaded model and when it was last used.
static MODEL: Mutex<Option<(Arc<Model>, Instant)>> = Mutex::new(None);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);

/// The weights path: `BUNSHN_DICTATE_MODEL`, else `<data>/models/<file>` (shared with the
/// desktop's dictation).
fn model_path(data: &Path) -> PathBuf {
    std::env::var_os("BUNSHN_DICTATE_MODEL")
        .map(PathBuf::from)
        .unwrap_or_else(|| data.join("models").join(MODEL_FILE))
}

pub fn run(data: &Path, pcm: &[i16]) -> Result<Response, ProtoError> {
    if pcm.len() > MAX_TRANSCRIBE_SAMPLES {
        return Err(bad("the clip is longer than 5 minutes"));
    }
    let path = model_path(data);
    if !path.exists() {
        download(path)?;
        return Err(bad(format!(
            "The server is downloading the speech model ({} MB). Try again in a few minutes.",
            MODEL_BYTES >> 20
        )));
    }
    let model = model(&path)?;
    let audio: Vec<f32> = pcm.iter().map(|s| f32::from(*s) / 32768.).collect();
    Ok(Response::Text(model.transcribe(&audio).trim().to_owned()))
}

/// The cached model, loading it first if needed. The first load starts a sweeper that drops
/// the model once it has been idle for `IDLE`.
fn model(path: &Path) -> Result<Arc<Model>, ProtoError> {
    let mut g = MODEL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((m, used)) = g.as_mut() {
        *used = Instant::now();
        return Ok(m.clone());
    }
    let m = Arc::new(Model::load(path).map_err(|e| bad(format!("speech model: {e}")))?);
    *g = Some((m.clone(), Instant::now()));
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(30));
            let mut g = MODEL.lock().unwrap_or_else(|e| e.into_inner());
            if g.as_ref().is_none_or(|(_, used)| used.elapsed() >= IDLE) {
                *g = None;
                return;
            }
        }
    });
    Ok(m)
}

/// Fetch the weights with `curl` (resumable) into `<file>.part`, renamed when complete. One
/// download at a time; a later request starts it again if it failed.
fn download(path: PathBuf) -> Result<(), ProtoError> {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let started = (|| {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let part = path.with_extension("gguf.part");
        let mut cmd = Command::new("curl");
        cmd.args(["-fsSL", "-C", "-", "-o"])
            .arg(&part)
            .arg(MODEL_URL)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        std::thread::spawn(move || {
            let ok = child.wait().is_ok_and(|s| s.success());
            if ok && std::fs::metadata(&part).is_ok_and(|m| m.len() == MODEL_BYTES) {
                let _ = std::fs::rename(&part, &path);
            }
            DOWNLOADING.store(false, Ordering::SeqCst);
        });
        std::io::Result::Ok(())
    })();
    started.map_err(|e| {
        DOWNLOADING.store(false, Ordering::SeqCst);
        bad(format!(
            "could not download the speech model with curl: {e}"
        ))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_clips_are_refused_before_any_model_work() {
        let pcm = vec![0i16; bunshn_protocol::MAX_TRANSCRIBE_SAMPLES + 1];
        let err = super::run(std::path::Path::new("no-such-dir"), &pcm).unwrap_err();
        assert!(err.message.contains("5 minutes"), "{}", err.message);
    }
}
