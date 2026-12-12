//! Dictation into the composer: the microphone button (and Ctrl+Shift+Space) records, a
//! second press transcribes locally with Parakeet (`bunshn-dictate`) and inserts the text at
//! the cursor. The first press without the weights downloads them with the system `curl`.
//! The model loads while recording and is dropped after `UNLOAD_AFTER` idle (it is ~0.7 GB).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bunshn_dictate::{MODEL_BYTES, MODEL_FILE, MODEL_SHA256, MODEL_URL, Model, mic::Recorder};
use bunshn_protocol::{Request, Response};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;

use crate::{BunshnApp, sidebar::icon};

const UNLOAD_AFTER: Duration = Duration::from_secs(300);

type Cache = Arc<Mutex<Option<Arc<Model>>>>;

#[derive(Default)]
pub enum Phase {
    #[default]
    Idle,
    Recording {
        rec: Recorder,
        since: Instant,
    },
    Transcribing,
    /// A harness is rewriting the transcript (see `settings::DictationMode`).
    Polishing,
    Downloading {
        child: std::process::Child,
        part: PathBuf,
    },
    /// The finished download is being hashed against `MODEL_SHA256`.
    Verifying,
}

#[derive(Default)]
pub struct Dictation {
    pub phase: Phase,
    cache: Cache,
    last_used: Option<Instant>,
}

/// The weights path: `BUNSHN_DICTATE_MODEL`, else `<data>/models/<file>`.
fn model_path(data_dir: &std::path::Path) -> PathBuf {
    std::env::var_os("BUNSHN_DICTATE_MODEL")
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.join("models").join(MODEL_FILE))
}

/// The speech model is on disk.
pub fn model_ready(data_dir: &std::path::Path) -> bool {
    model_path(data_dir).exists()
}

/// The cached model, loading it first if needed.
fn get(cache: &Cache, path: &std::path::Path) -> Result<Arc<Model>, String> {
    let mut g = cache.lock().map_err(|_| "model lock poisoned".to_owned())?;
    if let Some(m) = g.as_ref() {
        return Ok(m.clone());
    }
    let m = Arc::new(Model::load(path).map_err(|e| format!("speech model: {e}"))?);
    *g = Some(m.clone());
    Ok(m)
}

/// Run `f` on its own thread (inference blocks for a second or more).
async fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(f());
    });
    rx.recv().await.ok()
}

/// Lowercase hex SHA-256 of everything `r` yields.
fn sha256_hex(mut r: impl std::io::Read) -> std::io::Result<String> {
    use sha2::{Digest as _, Sha256};
    let mut h = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        match r.read(&mut buf)? {
            0 => break,
            n => h.update(&buf[..n]),
        }
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Check a finished download: renamed into place if its hash is `expected`, deleted if not.
/// The error to show, if any.
fn verify_part(part: &Path, path: &Path, expected: &str) -> Option<String> {
    match std::fs::File::open(part).and_then(sha256_hex) {
        Ok(h) if h == expected => std::fs::rename(part, path)
            .err()
            .map(|e| format!("Dictation: {e}")),
        Ok(h) => {
            let _ = std::fs::remove_file(part);
            Some(format!(
                "Dictation: the downloaded speech model is corrupt (SHA-256 {h}, expected {expected}) and was deleted; press the microphone to download it again"
            ))
        }
        Err(e) => Some(format!("Dictation: could not check the speech model: {e}")),
    }
}

/// "m:ss".
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

/// Text to insert after `before`: a space between words, none after a space or at the start.
fn joined(before: &str, text: &str) -> String {
    match before.chars().last() {
        Some(c) if !c.is_whitespace() => format!(" {text}"),
        _ => text.to_owned(),
    }
}

impl BunshnApp {
    /// Microphone button press or shortcut.
    pub(crate) fn toggle_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match std::mem::take(&mut self.dictation.phase) {
            Phase::Idle => self.start_dictation(window, cx),
            Phase::Recording { rec, .. } => self.finish_dictation(rec, window, cx),
            busy => self.dictation.phase = busy,
        }
        cx.notify();
    }

    fn start_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = model_path(&self.data_dir);
        if !path.exists() {
            self.download_model(path, cx);
            return;
        }
        let rec = match Recorder::start() {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(format!("Dictation: {e}"));
                return;
            }
        };
        self.dictation.phase = Phase::Recording {
            rec,
            since: Instant::now(),
        };
        // Load the model while the user speaks.
        let cache = self.dictation.cache.clone();
        std::thread::spawn(move || {
            let _ = get(&cache, &path);
        });
        // Tick the elapsed time while recording.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let go = this.update(cx, |app, cx| {
                    cx.notify();
                    matches!(app.dictation.phase, Phase::Recording { .. })
                });
                if !matches!(go, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn finish_dictation(&mut self, rec: Recorder, window: &mut Window, cx: &mut Context<Self>) {
        self.dictation.phase = Phase::Transcribing;
        let cache = self.dictation.cache.clone();
        let path = model_path(&self.data_dir);
        cx.spawn_in(window, async move |this, cx| {
            let out = off_thread(move || {
                let audio = rec.stop();
                get(&cache, &path).map(|m| m.transcribe(&audio))
            })
            .await
            .unwrap_or_else(|| Err("transcription failed".into()));
            this.update_in(cx, |app, window, cx| {
                app.dictation.phase = Phase::Idle;
                app.dictation.last_used = Some(Instant::now());
                match out {
                    Ok(text) if !text.is_empty() => app.polish(text, window, cx),
                    Ok(_) => {}
                    Err(e) => app.error = Some(e),
                }
                app.schedule_unload(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Rewrite the transcript per the dictation mode (on the local server's harness), then
    /// insert it. A failed rewrite inserts the transcript as heard.
    fn polish(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let d = &self.settings.dictation;
        let Some(instruction) = d.mode.instruction(&d.custom) else {
            self.insert_dictation(&text, window, cx);
            return;
        };
        let req = Request::PolishText {
            provider: d.provider,
            model: d.model.clone(),
            effort: d.effort,
            instruction,
            text: text.clone(),
        };
        let Some(rx) = self.env(crate::env::LOCAL).and_then(|e| e.dispatch(req)) else {
            self.error =
                Some("Dictation: the local server is not connected; kept the transcript".into());
            self.insert_dictation(&text, window, cx);
            return;
        };
        self.dictation.phase = Phase::Polishing;
        cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update_in(cx, |app, window, cx| {
                app.dictation.phase = Phase::Idle;
                match reply {
                    Some(Ok(Response::Text(t))) if !t.trim().is_empty() => {
                        app.insert_dictation(&t, window, cx)
                    }
                    other => {
                        let why = match other {
                            Some(Err(e)) => e,
                            _ => "no reply".to_owned(),
                        };
                        app.error = Some(format!(
                            "Dictation rewrite failed ({why}); kept the transcript"
                        ));
                        app.insert_dictation(&text, window, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn insert_dictation(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| {
            let v = i.value();
            let c = i.cursor().min(v.len());
            let before = if v.is_char_boundary(c) { &v[..c] } else { "" };
            i.insert(joined(before, text), window, cx);
            i.focus(window, cx);
        });
    }

    /// Drop the model once it has sat unused for `UNLOAD_AFTER`.
    fn schedule_unload(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNLOAD_AFTER).await;
            this.update(cx, |app, _| {
                let d = &mut app.dictation;
                if matches!(d.phase, Phase::Idle)
                    && d.last_used.is_some_and(|t| t.elapsed() >= UNLOAD_AFTER)
                    && let Ok(mut g) = d.cache.lock()
                {
                    *g = None;
                }
            })
            .ok();
        })
        .detach();
    }

    /// Fetch the weights with `curl` (resumable) into `<file>.part`, renamed when complete.
    fn download_model(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let part = path.with_extension("gguf.part");
        if let Some(dir) = path.parent()
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            self.error = Some(format!("Dictation: {e}"));
            return;
        }
        // Longer than the model: curl cannot resume it, so start again.
        if std::fs::metadata(&part).is_ok_and(|m| m.len() > MODEL_BYTES) {
            let _ = std::fs::remove_file(&part);
        }
        let mut cmd = std::process::Command::new("curl");
        cmd.args(["-fsSL", "-C", "-", "-o"])
            .arg(&part)
            .arg(MODEL_URL)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(format!(
                    "Dictation: could not run curl to download the model: {e}"
                ));
                return;
            }
        };
        self.dictation.phase = Phase::Downloading { child, part };
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let go = this.update(cx, |app, cx| {
                    cx.notify();
                    app.poll_download(&path, cx)
                });
                if !matches!(go, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Check the download; false once it has ended.
    fn poll_download(&mut self, path: &std::path::Path, cx: &mut Context<Self>) -> bool {
        let Phase::Downloading { child, part } = &mut self.dictation.phase else {
            return false;
        };
        let status = match child.try_wait() {
            Ok(None) => return true,
            Ok(Some(s)) => Some(s),
            Err(_) => None,
        };
        let size = std::fs::metadata(&*part).map_or(0, |m| m.len());
        if !(status.is_some_and(|s| s.success()) && size == MODEL_BYTES) {
            self.error = Some(format!(
                "Dictation: the speech model download stopped at {} of {} MB; press the microphone to resume",
                size >> 20,
                MODEL_BYTES >> 20
            ));
            self.dictation.phase = Phase::Idle;
            return false;
        }
        let (part, path) = (part.clone(), path.to_path_buf());
        self.dictation.phase = Phase::Verifying;
        cx.spawn(async move |this, cx| {
            let error = off_thread(move || verify_part(&part, &path, MODEL_SHA256))
                .await
                .flatten();
            let _ = this.update(cx, |app, cx| {
                app.error = error;
                app.dictation.phase = Phase::Idle;
                cx.notify();
            });
        })
        .detach();
        false
    }

    /// The composer's microphone button.
    pub(crate) fn render_dictate(&self, cx: &mut Context<Self>) -> AnyElement {
        let key = crate::keymap::hint(crate::keymap::Cmd::Dictate).unwrap_or_default();
        let click = cx.listener(|app, _, window, cx| app.toggle_dictation(window, cx));
        let base = Button::new("dictate").small().rounded(px(999.));
        match &self.dictation.phase {
            Phase::Idle => {
                let tip = if model_path(&self.data_dir).exists() {
                    format!("Dictate ({key})")
                } else {
                    format!(
                        "Dictate ({key}): downloads the Parakeet speech model first ({} MB)",
                        MODEL_BYTES >> 20
                    )
                };
                base.ghost().icon(icon("mic")).tooltip(tip).on_click(click)
            }
            Phase::Recording { since, .. } => base
                .danger()
                .icon(icon("mic"))
                .label(clock(since.elapsed()))
                .tooltip(format!("Stop and transcribe ({key})"))
                .on_click(click),
            Phase::Transcribing => base
                .ghost()
                .icon(icon("audio-lines"))
                .label("Transcribing…")
                .disabled(true),
            Phase::Polishing => base
                .ghost()
                .icon(icon(crate::providers::glyph(
                    self.settings.dictation.provider,
                )))
                .label(format!("{}…", self.settings.dictation.mode.label()))
                .tooltip(format!(
                    "Rewriting with {}",
                    crate::providers::label(self.settings.dictation.provider)
                ))
                .disabled(true),
            Phase::Downloading { part, .. } => {
                let got = std::fs::metadata(part).map_or(0, |m| m.len());
                base.ghost()
                    .icon(icon("download"))
                    .label(format!("{}%", got * 100 / MODEL_BYTES))
                    .tooltip("Downloading the speech model")
                    .disabled(true)
            }
            Phase::Verifying => base
                .ghost()
                .icon(icon("download"))
                .label("Checking…")
                .tooltip("Checking the speech model download")
                .disabled(true),
        }
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, clock, joined, sha256_hex, verify_part};

    #[test]
    fn spacing_and_clock() {
        assert_eq!(joined("", "Hi"), "Hi");
        assert_eq!(joined("fix ", "this"), "this");
        assert_eq!(joined("fix", "this"), " this");
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
    }

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            sha256_hex(&b"abc"[..]).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn verify_renames_deletes_or_reports() {
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let dir = std::env::temp_dir().join(format!("bunshn-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (part, path) = (dir.join("m.gguf.part"), dir.join("m.gguf"));

        // Match: moved into place.
        std::fs::write(&part, "abc").unwrap();
        assert_eq!(verify_part(&part, &path, ABC), None);
        assert!(path.exists() && !part.exists());

        // Mismatch: deleted, so the next press downloads again.
        std::fs::write(&part, "abd").unwrap();
        let e = verify_part(&part, &path, ABC).unwrap();
        assert!(e.contains("corrupt") && !part.exists(), "{e}");

        // Unreadable (gone): reported, nothing else touched.
        let e = verify_part(&part, &path, ABC).unwrap();
        assert!(e.contains("could not check") && path.exists(), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
