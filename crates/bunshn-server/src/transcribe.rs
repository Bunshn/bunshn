//! `Transcribe`: speech to text for clients too small to run the model (the phone app). The
//! Parakeet weights load on the first request and unload after 5 minutes idle. Missing weights
//! are fetched and checked by `bunshn_dictate::download`, as the desktop does.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use bunshn_dictate::{MODEL_BYTES, MODEL_FILE, Model, download};
use bunshn_protocol::{MAX_TRANSCRIBE_SAMPLES, ProtoError, Response};

use crate::store::bad;

const IDLE: Duration = Duration::from_secs(300);

/// The loaded model and when it was last used.
static MODEL: Mutex<Option<(Arc<Model>, Instant)>> = Mutex::new(None);
/// Held while a clip is transcribed: attention memory grows with the square of the clip, so
/// clips run one at a time.
static BUSY: Mutex<()> = Mutex::new(());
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
        return Err(bad("the clip is longer than 60 seconds"));
    }
    let path = model_path(data);
    if !path.exists() {
        download(path)?;
        return Err(bad(format!(
            "The server is downloading the speech model ({} MB). Try again in a few minutes.",
            MODEL_BYTES >> 20
        )));
    }
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let model = model(&path)?;
    let audio: Vec<f32> = pcm.iter().map(|s| f32::from(*s) / 32768.).collect();
    let text = model.transcribe(&audio).trim().to_owned();
    touch();
    Ok(Response::Text(text))
}

/// Mark the cached model as just used, so idle time counts from the end of a request.
fn touch() {
    if let Some((_, used)) = MODEL.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        *used = Instant::now();
    }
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
            // A request holding a clone is still running: keep it.
            if g.as_ref()
                .is_none_or(|(m, used)| Arc::strong_count(m) == 1 && used.elapsed() >= IDLE)
            {
                *g = None;
                return;
            }
        }
    });
    Ok(m)
}

/// Start fetching the weights in the background. One download at a time; a later request
/// starts it again if it failed.
fn download(path: PathBuf) -> Result<(), ProtoError> {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let mut child = download::start(&path).map_err(|e| {
        DOWNLOADING.store(false, Ordering::SeqCst);
        bad(format!("could not download the speech model: {e}"))
    })?;
    std::thread::spawn(move || {
        let ok = child.wait().is_ok_and(|s| s.success());
        if let Err(e) = download::finish(ok, &path) {
            eprintln!("transcribe: {e}");
        }
        DOWNLOADING.store(false, Ordering::SeqCst);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_clips_are_refused_before_any_model_work() {
        let pcm = vec![0i16; bunshn_protocol::MAX_TRANSCRIBE_SAMPLES + 1];
        let err = super::run(std::path::Path::new("no-such-dir"), &pcm).unwrap_err();
        assert!(err.message.contains("60 seconds"), "{}", err.message);
        assert_eq!(bunshn_protocol::MAX_TRANSCRIBE_SAMPLES, 60 * 16_000);
    }
}
