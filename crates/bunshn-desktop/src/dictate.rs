//! Dictation into the composer: the microphone button (and Ctrl+Shift+Space) records, a
//! second press transcribes locally with Parakeet (`bunshn-dictate`) and inserts the text at
//! the cursor. The first press without the weights downloads them with the system `curl`.
//! The model loads while recording and is dropped after `UNLOAD_AFTER` idle (it is ~0.7 GB).
//! Until the words are in, the open thread cannot be changed (`write_to`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bunshn_dictate::{
    Error as DictateError, MODEL_BYTES, MODEL_FILE, Model, download,
    mic::{self, MAX_SECONDS, Recorder},
};
use bunshn_protocol::{Request, Response};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;

use crate::msgbox::Seat;
use crate::windows::UpdateAt as _;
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
    /// Dropping the task gives the words up.
    Transcribing {
        _task: Task<()>,
    },
    /// A harness is rewriting the transcript (see `settings::DictationMode`).
    Polishing {
        heard: String,
        _task: Task<()>,
    },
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
    /// The box it began in, which gets the words.
    pub seat: Seat,
    /// The words go to the Automations form's sentence and not to `seat`.
    sentence: bool,
    cache: Cache,
    last_used: Option<Instant>,
    /// The weights are on disk, once looked up: the composer asks on every redraw.
    have_model: std::cell::Cell<Option<bool>>,
    /// Why this computer cannot record, once looked up.
    no_recorder: std::cell::OnceCell<Option<String>>,
}

#[cfg(test)]
impl Dictation {
    pub(crate) fn used(&self) -> bool {
        self.last_used.is_some()
    }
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

/// The error to show for a finished download, if any.
fn download_error(r: Result<(), DictateError>) -> Option<String> {
    let e = r.err()?;
    Some(match e {
        DictateError::Incomplete(..) => format!("Dictation: {e}; press the microphone to resume"),
        DictateError::Corrupt(..) => {
            format!("Dictation: {e}; press the microphone to download it again")
        }
        _ => format!("Dictation: {e}"),
    })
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
    /// Words are being spoken or are on their way into the message box.
    /// The words are for the main box: the open chat must stay until they are in.
    pub(crate) fn dictating_main(&self) -> bool {
        self.dictating() && self.dictation.seat == Seat::Main
    }

    pub(crate) fn dictating(&self) -> bool {
        matches!(
            self.dictation.phase,
            Phase::Recording { .. } | Phase::Transcribing { .. } | Phase::Polishing { .. }
        )
    }

    /// Give up a dictation whose thread is gone.
    pub(crate) fn drop_dictation(&mut self, cx: &mut Context<Self>) {
        if self.dictating() {
            self.dictation.phase = Phase::Idle;
            // The model may be loading for it: it goes like after any other use.
            self.dictation.last_used = Some(Instant::now());
            self.schedule_unload(cx);
        }
    }

    /// The window is hidden (the tray, or the Dock of a Mac): nothing may listen or play behind
    /// it. The words said so far still go in the message box.
    pub(crate) fn window_hidden(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.dictation.phase, Phase::Recording { .. }) {
            self.toggle_dictation(&Seat::Main, window, cx);
        }
        self.stop_reading(cx);
        if self.preview {
            self.close_preview(window, cx);
        }
    }

    /// The sentence's box, while a dictation is for it.
    fn sentence_box(&self) -> Option<Entity<InputState>> {
        self.dictation.sentence.then(|| self.autos.say())?
    }

    pub(crate) fn dictating_sentence(&self) -> bool {
        self.dictation.sentence && self.dictating()
    }

    /// The microphone beside the sentence on the Automations page.
    pub(crate) fn dictate_sentence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.autos.wants_words = matches!(self.dictation.phase, Phase::Idle);
        self.toggle_dictation(&Seat::Main, window, cx);
    }

    /// Microphone button press or shortcut. `seat` gets the words of one that starts here; one
    /// that runs keeps its own.
    pub(crate) fn toggle_dictation(
        &mut self,
        seat: &Seat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match std::mem::take(&mut self.dictation.phase) {
            Phase::Idle => {
                self.dictation.seat = seat.clone();
                self.dictation.sentence = std::mem::take(&mut self.autos.wants_words);
                self.start_dictation(window, cx)
            }
            Phase::Recording { rec, .. } => self.finish_dictation(rec, window, cx),
            // A rewrite can take minutes, and it holds the thread open: this skips it.
            Phase::Polishing { heard, .. } => self.insert_dictation(&heard, window, cx),
            busy => self.dictation.phase = busy,
        }
        cx.notify();
    }

    fn start_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dictation.sentence && self.cview_of(&self.dictation.seat).is_none() {
            // No thread is open, so there is no box for the words.
            return;
        }
        // Before the download, and again each time: it may be installed by now.
        let missing = mic::missing().map(|e| format!("Dictation: {e}"));
        self.dictation.no_recorder = missing.clone().into();
        if missing.is_some() {
            self.error = missing;
            return;
        }
        let path = model_path(&self.data_dir);
        let have = path.exists();
        self.dictation.have_model.set(Some(have));
        if !have {
            self.download_model(path, cx);
            return;
        }
        self.hush();
        let rec = match Recorder::start() {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(format!("Dictation: {e}"));
                return;
            }
        };
        // Now, and not when the words come: the user may be typing elsewhere by then.
        if let Some(say) = self.sentence_box() {
            say.update(cx, |i, cx| i.focus(window, cx));
        } else if let Some(b) = self.msg_box(&self.dictation.seat) {
            b.input.clone().update(cx, |i, cx| i.focus(window, cx));
        }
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
                let go = this.update_at(cx, |app, window, cx| {
                    cx.notify();
                    let Phase::Recording { since, rec } = &app.dictation.phase else {
                        return false;
                    };
                    // What was said before that is kept.
                    if rec.failed().is_some() {
                        app.toggle_dictation(&Seat::Main, window, cx);
                        return false;
                    }
                    // Forgotten: the words up to here are kept.
                    let over = since.elapsed().as_secs() >= MAX_SECONDS as u64;
                    if over {
                        app.toggle_dictation(&Seat::Main, window, cx);
                    }
                    !over
                });
                if !matches!(go, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn finish_dictation(&mut self, rec: Recorder, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = rec.failed() {
            self.error = Some(format!("Dictation: {why}"));
        }
        let cache = self.dictation.cache.clone();
        let path = model_path(&self.data_dir);
        let task = cx.spawn_in(window, async move |this, cx| {
            let out = off_thread(move || {
                let audio = rec.stop();
                if audio.is_empty() {
                    return Ok(String::new());
                }
                get(&cache, &path).map(|m| m.transcribe(&audio))
            })
            .await
            .unwrap_or_else(|| Err("transcription failed".into()));
            this.update_at(cx, |app, window, cx| {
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
        });
        self.dictation.phase = Phase::Transcribing { _task: task };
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
        let heard = text.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update_at(cx, |app, window, cx| {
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
        });
        self.dictation.phase = Phase::Polishing { heard, _task: task };
    }

    pub(crate) fn insert_dictation(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dictation.sentence {
            if let Some(say) = self.sentence_box() {
                say.update(cx, |i, cx| {
                    let said = joined(&i.value(), text);
                    let all = format!("{}{said}", i.value());
                    i.set_value(all, window, cx);
                });
            }
            return;
        }
        let Some(input) = self.msg_box(&self.dictation.seat).map(|b| b.input.clone()) else {
            return;
        };
        input.update(cx, |i, cx| {
            let v = i.value();
            let c = i.cursor().min(v.len());
            let before = if v.is_char_boundary(c) { &v[..c] } else { "" };
            i.insert(joined(before, text), window, cx);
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
        let child = match download::start(&path) {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(format!("Dictation: {e}"));
                return;
            }
        };
        let part = download::part_path(&path);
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
        let Phase::Downloading { child, .. } = &mut self.dictation.phase else {
            return false;
        };
        let ok = match child.try_wait() {
            Ok(None) => return true,
            Ok(Some(s)) => s.success(),
            Err(_) => false,
        };
        let path = path.to_path_buf();
        self.dictation.phase = Phase::Verifying;
        cx.spawn(async move |this, cx| {
            let error = off_thread(move || download_error(download::finish(ok, &path)))
                .await
                .flatten();
            let _ = this.update(cx, |app, cx| {
                app.error = error;
                app.dictation.phase = Phase::Idle;
                app.dictation.have_model.set(None);
                cx.notify();
            });
        })
        .detach();
        false
    }

    /// The composer's microphone button.
    pub(crate) fn render_dictate(&self, seat: &Seat, cx: &mut Context<Self>) -> AnyElement {
        let key = crate::keymap::hint(crate::keymap::Cmd::Dictate, cx).unwrap_or_default();
        let of = seat.clone();
        let click = cx.listener(move |app, _, window, cx| app.toggle_dictation(&of, window, cx));
        let base = Button::new("dictate").small().rounded(px(999.));
        // There is one recorder, and another box has it.
        // While it records out of sight, any microphone stops it.
        let unseen = matches!(&self.dictation.seat, Seat::Panel(id) if !self.kid_beside(id, cx))
            && matches!(self.dictation.phase, Phase::Recording { .. });
        if self.dictating() && self.dictation.seat != *seat && !unseen {
            return (base.ghost().icon(icon("mic")).disabled(true))
                .tooltip("Dictating in another box")
                .into_any_element();
        }
        match &self.dictation.phase {
            Phase::Idle => {
                let have = self.dictation.have_model.get();
                let have = have.unwrap_or_else(|| model_ready(&self.data_dir));
                self.dictation.have_model.set(Some(have));
                let missing = || mic::missing().map(|e| format!("Dictation: {e}"));
                let missing = self.dictation.no_recorder.get_or_init(missing);
                let tip = if let Some(missing) = missing {
                    missing.clone()
                } else if have {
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
            Phase::Transcribing { .. } => base
                .ghost()
                .icon(icon("audio-lines"))
                .label("Transcribing…")
                .disabled(true),
            Phase::Polishing { .. } => base
                .ghost()
                .icon(icon(crate::providers::glyph(
                    self.settings.dictation.provider,
                )))
                .label(format!("{}…", self.settings.dictation.mode.label()))
                .tooltip(format!(
                    "{} is rewriting your words. Press to use them as heard",
                    crate::providers::label(self.settings.dictation.provider)
                ))
                .on_click(click),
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
    use super::{Duration, clock, joined};
    use gpui_kit::Focusable as _;

    #[test]
    fn spacing_and_clock() {
        assert_eq!(joined("", "Hi"), "Hi");
        assert_eq!(joined("fix ", "this"), "this");
        assert_eq!(joined("fix", "this"), " this");
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
    }

    #[gpui_kit::test]
    fn the_words_take_no_keyboard(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        app.update_in(cx, |app, window, cx| {
            window.focus(&app.focus, cx);
            app.insert_dictation("Hi", window, cx);
            assert_eq!(app.input.read(cx).value(), "Hi");
            assert!(app.focus.is_focused(window));
            assert!(!app.input.read(cx).focus_handle(cx).is_focused(window));
        });
    }
}
