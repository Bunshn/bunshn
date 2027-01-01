//! Reads replies aloud (Ctrl+Shift+R, the speaker button of a reply): the local server speaks,
//! also for threads on other machines, a part of a paragraph at a time and only the next one
//! ahead. What is read, and what is said of code: `bunshn_client::aloud`. The voice is a download
//! that the user agrees to first; nothing here starts it unasked.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};

use bunshn_client::aloud::{Paragraph, SIZE, VOICES, english, paragraphs};
use bunshn_dictate::play::Playing;
use bunshn_protocol::{Request, Response, Role, ThreadId, VoiceState};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::env::LOCAL;
use crate::keymap::{Cmd, with_hint};
use crate::prefs::{kbd, row};
use crate::theme::{self, Palette, palette};
use crate::timeline::Item;
use crate::{BunshnApp, sidebar::icon};

pub const SPEEDS: [f32; 6] = [0.8, 1., 1.2, 1.5, 1.8, 2.];
/// A download below this is no new one to agree to: another voice for the model that is there.
const SMALL: u64 = 2 << 20;
/// Replies that wait for their turn.
const MAX_WAITING: usize = 20;

pub fn speed_label(speed: f32) -> String {
    format!("{speed}×")
}

pub fn mb(bytes: u64) -> String {
    format!("{} MB", bytes >> 20)
}

struct Audio {
    rate: u32,
    pcm: Vec<i16>,
}

/// A sound that plays. Tests have none.
enum Sound {
    #[cfg_attr(test, expect(dead_code))]
    Real(Playing),
    #[cfg(test)]
    Silent,
}

struct Reading {
    thread: ThreadId,
    /// `Item::key` of the reply.
    key: u64,
    /// Its Markdown as the chat draws it.
    body: String,
    paragraphs: Vec<Paragraph>,
    /// The paragraph and the part of it that is heard.
    at: (usize, usize),
    /// What the server has spoken: of `at` and what comes after it, no more.
    ready: HashMap<(usize, usize), Audio>,
    asked: bool,
    sound: Option<Sound>,
    paused: bool,
}

impl Reading {
    fn after(&self, (p, part): (usize, usize)) -> Option<(usize, usize)> {
        if part + 1 < self.paragraphs[p].say.len() {
            Some((p, part + 1))
        } else {
            (p + 1 < self.paragraphs.len()).then_some((p + 1, 0))
        }
    }

    fn pause(&mut self, pause: bool) {
        self.paused = pause;
        if let Some(Sound::Real(s)) = &self.sound {
            s.pause(pause);
        }
    }
}

#[derive(Default)]
pub struct Aloud {
    /// Of the voice in the settings, as the local server last said.
    pub voice: Option<VoiceState>,
    /// The question before the download stands under this reply.
    ask: Option<u64>,
    /// Read this once the voice is there.
    then: Option<(ThreadId, u64)>,
    reading: Option<Reading>,
    /// New replies while one is read.
    waiting: VecDeque<u64>,
    /// Why nothing is heard.
    failed: Option<String>,
    /// Counts what was started: an answer for something else is dropped.
    run: u64,
    /// The marked paragraph is to be brought into view. Not once the user scrolled away.
    reveal: Cell<bool>,
    follow: Cell<bool>,
    /// By `Item::key`: the voice can read it.
    english: RefCell<HashMap<u64, bool>>,
}

impl BunshnApp {
    fn local_up(&self) -> bool {
        self.env(LOCAL).is_some_and(|e| e.connected())
    }

    /// An agent's message of the open chat, as the chat draws it.
    fn reply(&self, key: u64) -> Option<String> {
        let workspace = self.image_workspace().map(std::rc::Rc::from);
        self.tl.items.iter().find_map(|i| match i {
            Item::Msg {
                role: Role::Assistant,
                text,
                prepared,
                key: k,
                ..
            } if *k == key => {
                let message = prepared.prepare(text, workspace.as_ref(), true);
                Some(message.markdown(text).to_owned())
            }
            _ => None,
        })
    }

    fn last_reply(&self) -> Option<u64> {
        self.tl.items.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::Assistant,
                key,
                ..
            } => Some(*key),
            _ => None,
        })
    }

    /// Ask the local server, and go on with its answer unless something else was started.
    fn ask_voice(
        &mut self,
        req: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Response, String>, &mut Context<Self>) + 'static,
    ) {
        let run = self.aloud.run;
        let Some(rx) = self.env(LOCAL).and_then(|e| e.dispatch(req)) else {
            return self.aloud_fail("The server of this computer is not running.", cx);
        };
        cx.spawn(async move |this, cx| {
            let gone = || Err("The server of this computer is gone.".to_owned());
            let reply = rx.recv().await.unwrap_or_else(|_| gone());
            this.update(cx, |app, cx| {
                if app.aloud.run == run {
                    then(app, reply, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Ctrl+Shift+R: read the last reply, or stop.
    pub(crate) fn read_last(&mut self, cx: &mut Context<Self>) {
        if self.aloud.reading.is_some() {
            self.stop_reading(cx);
        } else if let Some(key) = self.last_reply() {
            self.read_reply(key, cx);
        }
    }

    /// The speaker button of a reply.
    fn read_reply(&mut self, key: u64, cx: &mut Context<Self>) {
        let again = self.aloud.reading.as_ref().is_some_and(|r| r.key == key);
        self.stop_reading(cx);
        if again || !self.can_read(key) {
            return;
        }
        let Some(thread) = self.selected.clone() else {
            return;
        };
        self.aloud.then = Some((thread, key));
        self.look_and_read(cx);
    }

    fn look_and_read(&mut self, cx: &mut Context<Self>) {
        // Before the voice is downloaded for nothing.
        match no_player() {
            Some(why) => self.aloud_fail(&why, cx),
            None => self.voice_look(cx),
        }
    }

    /// Whether the voice knows the language of a reply.
    fn can_read(&self, key: u64) -> bool {
        if let Some(can) = self.aloud.english.borrow().get(&key) {
            return *can;
        }
        let can = self.reply(key).is_some_and(|text| english(&text));
        self.aloud.english.borrow_mut().insert(key, can);
        can
    }

    /// Ask how it stands with the voice, and go on from there.
    pub(crate) fn voice_look(&mut self, cx: &mut Context<Self>) {
        if !self.local_up() {
            return;
        }
        let voice = self.settings.aloud.voice.clone();
        self.ask_voice(Request::GetVoice { voice }, cx, |app, reply, cx| {
            app.voice_said(reply, cx)
        });
    }

    fn voice_said(&mut self, reply: Result<Response, String>, cx: &mut Context<Self>) {
        let state = match reply {
            Ok(Response::Voice(state)) => state,
            Ok(_) => return,
            Err(e) => return self.aloud_fail(&e, cx),
        };
        let old = self.aloud.voice.replace(state.clone());
        let fetched = matches!(old, Some(VoiceState::Downloading { .. }));
        let then = self.aloud.then.clone();
        let here = then.filter(|(t, _)| self.selected.as_ref() == Some(t));
        match state {
            VoiceState::Ready => {
                self.aloud.failed = None;
                self.aloud.then = None;
                if let Some((_, key)) = here {
                    self.start_reading(key, cx);
                }
            }
            VoiceState::Downloading { .. } => {}
            // Not of a download that this user knows nothing of.
            VoiceState::Missing { why: Some(why), .. } if fetched => {
                self.aloud.failed = Some(why);
            }
            VoiceState::Missing { bytes, .. } => {
                if let Some((_, key)) = here {
                    // The model was agreed to, and so was this voice when it was picked.
                    if bytes < SMALL {
                        return self.voice_download(cx);
                    }
                    self.aloud.ask = Some(key);
                    self.reveal_ask(key);
                }
                self.aloud.then = None;
                self.no_voice();
            }
        }
        cx.notify();
    }

    /// Without the voice nothing is read by itself.
    fn no_voice(&mut self) {
        if std::mem::take(&mut self.settings.aloud.every) {
            self.save_settings();
        }
    }

    /// The question is under the reply, which may end below the view.
    fn reveal_ask(&self, key: u64) {
        let is_it = |row: &crate::timeline::Row| matches!(row, crate::timeline::Row::Item(a) if a.key == key);
        if let Some(row) = self.tl_rows.iter().position(|r| is_it(&r.row))
            // The Settle button may stand below it.
            && self.tl_rows[row + 1..].iter().all(|r| r.row == crate::timeline::Row::Settle)
        {
            self.tl_list.scroll_to_end();
        }
    }

    /// The user said yes.
    pub(crate) fn voice_download(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.aloud.ask.take() {
            self.aloud.then = self.selected.clone().map(|t| (t, key));
        }
        self.aloud.failed = None;
        let voice = self.settings.aloud.voice.clone();
        self.ask_voice(Request::DownloadVoice { voice }, cx, |app, reply, cx| {
            app.voice_said(reply, cx)
        });
    }

    pub(crate) fn voice_cancel(&mut self, cx: &mut Context<Self>) {
        self.aloud.then = None;
        self.ask_voice(Request::CancelVoiceDownload, cx, |app, _, cx| {
            app.voice_look(cx)
        });
    }

    pub(crate) fn voice_remove(&mut self, cx: &mut Context<Self>) {
        self.stop_reading(cx);
        self.no_voice();
        self.ask_voice(Request::RemoveVoice, cx, |app, _, cx| app.voice_look(cx));
    }

    /// `VoiceProgress` of an environment.
    pub(crate) fn voice_progress(&mut self, env: &str, s: VoiceState, cx: &mut Context<Self>) {
        if env != LOCAL {
            return;
        }
        match s {
            VoiceState::Downloading { .. } => self.aloud.voice = Some(s),
            // It may be told of another client's voice.
            _ => self.voice_look(cx),
        }
        cx.notify();
    }

    fn start_reading(&mut self, key: u64, cx: &mut Context<Self>) {
        let (Some(thread), Some(body)) = (self.selected.clone(), self.reply(key)) else {
            return;
        };
        let paragraphs = paragraphs(&body, crate::diagram::is_diagram);
        self.aloud.run += 1;
        if paragraphs.is_empty() {
            return self.read_waiting(cx);
        }
        self.aloud.reading = Some(Reading {
            thread,
            key,
            body,
            paragraphs,
            at: (0, 0),
            ready: HashMap::new(),
            asked: false,
            sound: None,
            // The microphone would hear it.
            paused: self.dictating(),
        });
        self.aloud.follow.set(true);
        self.aloud.reveal.set(true);
        self.read_on(cx);
    }

    /// Play what is due if it is there, and have what is missing spoken: one request at a time.
    fn read_on(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let (run, speed) = (self.aloud.run, self.settings.aloud.speed);
        let Some(r) = &mut self.aloud.reading else {
            return;
        };
        if r.sound.is_none()
            && !r.paused
            && let Some(audio) = r.ready.remove(&r.at)
        {
            let (tx, rx) = async_channel::bounded(1);
            match play(audio, speed, tx) {
                Ok(sound) => r.sound = Some(sound),
                Err(e) => return self.aloud_fail(&e, cx),
            }
            let at = r.at;
            cx.spawn(async move |this, cx| {
                let Ok(ended) = rx.recv().await else { return };
                this.update(cx, |app, cx| {
                    let r = app.aloud.reading.as_ref();
                    if app.aloud.run == run && r.is_some_and(|r| r.at == at) {
                        app.part_ended(ended, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        let r = self.aloud.reading.as_mut().expect("set above");
        let next = r.after(r.at);
        let missing = |at: &(usize, usize)| !r.ready.contains_key(at);
        let now = r.sound.is_none().then_some(r.at);
        let Some(want) = now.into_iter().chain(next).find(missing) else {
            return;
        };
        if std::mem::replace(&mut r.asked, true) {
            return;
        }
        let speak = Request::Speak {
            text: r.paragraphs[want.0].say[want.1].clone(),
            voice: self.settings.aloud.voice.clone(),
        };
        self.ask_voice(speak, cx, move |app, reply, cx| {
            let Some(r) = &mut app.aloud.reading else {
                return;
            };
            r.asked = false;
            match reply {
                Ok(Response::Audio { rate, pcm }) => {
                    // Not if the user went somewhere else meanwhile.
                    if want == r.at || Some(want) == r.after(r.at) {
                        r.ready.insert(want, Audio { rate, pcm });
                    }
                    app.read_on(cx);
                }
                Ok(_) => {}
                Err(e) => app.aloud_fail(&e, cx),
            }
        });
    }

    fn part_ended(&mut self, ended: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(e) = ended {
            return self.aloud_fail(&e, cx);
        }
        let Some(r) = &mut self.aloud.reading else {
            return;
        };
        r.sound = None;
        match r.after(r.at) {
            Some(at) => {
                self.aloud.reveal.set(at.0 != r.at.0);
                r.at = at;
                self.read_on(cx);
            }
            None => {
                self.aloud.reading = None;
                self.aloud.run += 1;
                self.read_waiting(cx);
            }
        }
    }

    fn read_waiting(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if let Some(key) = self.aloud.waiting.pop_front() {
            self.start_reading(key, cx);
        }
    }

    /// Back to the start of the paragraph, or to the one before; or on to the next.
    fn read_step(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(r) = &mut self.aloud.reading else {
            return;
        };
        let (p, part) = r.at;
        r.at = match on {
            true if p + 1 == r.paragraphs.len() => return,
            true => (p + 1, 0),
            false if part > 0 => (p, 0),
            false => (p.saturating_sub(1), 0),
        };
        r.sound = None;
        let (at, next) = (r.at, r.after(r.at));
        r.ready.retain(|k, _| *k == at || Some(*k) == next);
        self.aloud.follow.set(true);
        self.aloud.reveal.set(true);
        self.read_on(cx);
    }

    fn read_pause(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &mut self.aloud.reading {
            r.pause(!r.paused);
            self.read_on(cx);
        }
    }

    /// The microphone is on: it would hear the voice.
    pub(crate) fn hush(&mut self) {
        if let Some(r) = &mut self.aloud.reading {
            r.pause(true);
        }
    }

    /// Stop reading and forget what waits. A download goes on.
    pub(crate) fn stop_reading(&mut self, cx: &mut Context<Self>) {
        let a = &mut self.aloud;
        a.run += 1;
        a.reading = None;
        a.waiting.clear();
        a.failed = None;
        a.ask = None;
        a.then = None;
        cx.notify();
    }

    /// Another thread is opened.
    pub(crate) fn aloud_leave(&mut self, cx: &mut Context<Self>) {
        self.aloud.english.borrow_mut().clear();
        self.stop_reading(cx);
    }

    fn aloud_fail(&mut self, why: &str, cx: &mut Context<Self>) {
        let again = self
            .aloud
            .reading
            .as_ref()
            .map(|r| (r.thread.clone(), r.key));
        let again = again.or(self.aloud.then.take());
        self.stop_reading(cx);
        self.aloud.then = again;
        self.aloud.failed = Some(why.to_owned());
    }

    fn aloud_again(&mut self, cx: &mut Context<Self>) {
        let failed = self.aloud.failed.take();
        match &self.aloud.voice {
            // The user said yes to the download that failed. Any other failure is no yes.
            Some(VoiceState::Missing { why, .. }) if why.is_some() && *why == failed => {
                self.voice_download(cx)
            }
            _ => self.look_and_read(cx),
        }
    }

    /// A turn of the open thread ended.
    pub(crate) fn read_new(&mut self, cx: &mut Context<Self>) {
        if !self.settings.aloud.every {
            return;
        }
        let Some(key) = self.last_reply().filter(|k| self.can_read(*k)) else {
            return;
        };
        if self.aloud.reading.is_some() {
            if self.aloud.waiting.len() < MAX_WAITING {
                self.aloud.waiting.push_back(key);
            }
        } else if let Some(thread) = self.selected.clone() {
            self.aloud.then = Some((thread, key));
            self.voice_look(cx);
        }
    }

    pub(crate) fn set_every(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.aloud.every = on;
        self.save_settings();
        cx.notify();
    }

    pub(crate) fn set_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        self.settings.aloud.speed = speed;
        self.save_settings();
        if let Some(Sound::Real(s)) = self.aloud.reading.as_ref().and_then(|r| r.sound.as_ref()) {
            s.speed(speed);
        }
        cx.notify();
    }

    /// Another voice reads from the next part on.
    pub(crate) fn set_voice(&mut self, voice: String, cx: &mut Context<Self>) {
        let had = matches!(self.aloud.voice, Some(VoiceState::Ready));
        self.stop_reading(cx);
        self.settings.aloud.voice = voice;
        self.save_settings();
        match had {
            // Its own file is half a megabyte.
            true => self.voice_download(cx),
            false => self.voice_look(cx),
        }
    }

    /// The messages were loaded again and have other keys: find the one that is read.
    pub(crate) fn aloud_sync(&mut self) {
        let Some(r) = &self.aloud.reading else {
            return;
        };
        let has = |i: &Item| i.key() == r.key;
        if self.loading || self.tl.items.iter().rev().any(has) {
            return;
        }
        let same = self.tl.items.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::Assistant,
                key,
                ..
            } => (self.reply(*key).as_ref() == Some(&r.body)).then_some(*key),
            _ => None,
        });
        if let (Some(key), Some(r)) = (same, &mut self.aloud.reading) {
            r.key = key;
        }
    }

    /// The thread whose reply is read.
    pub(crate) fn reading_of(&self) -> Option<&ThreadId> {
        self.aloud.reading.as_ref().map(|r| &r.thread)
    }

    /// The user scrolls: the view stays where they put it.
    pub(crate) fn aloud_scrolled(&self) {
        self.aloud.follow.set(false);
    }

    /// The reply `key` as it is read, its paragraphs apart and the one that is heard marked; none
    /// if it is not read.
    pub(crate) fn render_read(
        &self,
        key: u64,
        body: &str,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let r = self.aloud.reading.as_ref()?;
        if r.key != key || r.body != body {
            return None;
        }
        // What is not read, such as a line, goes with the paragraph before it.
        let starts = r.paragraphs.iter().skip(1).map(|p| p.range.start);
        let mut starts: Vec<usize> = std::iter::once(0).chain(starts).collect();
        starts.push(body.len());
        let parts = starts.windows(2).enumerate().map(|(i, w)| {
            let text = self.rich_text(
                format!("read{key}-{i}"),
                body[w[0]..w[1]].trim_end(),
                self.selected.as_ref(),
                pal,
                cx,
            );
            if i != r.at.0 {
                return text;
            }
            div()
                .debug_selector(|| "read-now".into())
                .relative()
                .mx(px(-11.))
                .px(px(9.))
                .py(px(6.))
                .border_l_2()
                .border_color(pal.primary)
                .rounded_r(px(8.))
                .bg(pal.primary.opacity(0.12))
                .child(text)
                .child(self.reveal_read())
                .into_any_element()
        });
        let parts: Vec<_> = parts.collect();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(rems(0.6))
                .children(parts)
                .into_any_element(),
        )
    }

    /// Drawn with the marked paragraph, it knows where that is.
    fn reveal_read(&self) -> impl IntoElement {
        let list = self.tl_list.clone();
        let go = self.aloud.follow.get() && self.aloud.reveal.take();
        canvas(
            move |at: Bounds<Pixels>, window, cx| {
                if !go {
                    return;
                }
                window.defer(cx, move |window, _| {
                    let view = list.viewport_bounds();
                    if at.top() < view.top() || at.bottom() > view.bottom() {
                        list.pause_following_tail();
                        list.scroll_by(at.top() - view.top() - view.size.height / 5.);
                        window.refresh();
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Bring the reply that is read into the list's view if its row is not drawn: only then does
    /// its marked paragraph know where it is.
    pub(crate) fn follow_read(&self) {
        let Some(r) = &self.aloud.reading else {
            return;
        };
        if !(self.aloud.follow.get() && self.aloud.reveal.get()) {
            return;
        }
        self.asked.hold.held.set(false);
        let is_it = |row: &crate::timeline::Row| matches!(row, crate::timeline::Row::Item(a) if a.key == r.key);
        let Some(row) = self.tl_rows.iter().position(|x| is_it(&x.row)) else {
            return;
        };
        let view = self.tl_list.viewport_bounds();
        let drawn = self.tl_list.bounds_for_item(row);
        if !drawn.is_some_and(|b| b.intersects(&view)) {
            self.tl_list.pause_following_tail();
            self.tl_list.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
    }

    /// The speaker button of a reply.
    pub(crate) fn render_speaker(&self, key: u64, cx: &mut Context<Self>) -> Button {
        let pal = palette(cx);
        let on = self.aloud.reading.as_ref().is_some_and(|r| r.key == key);
        let tip = if on {
            "Stop reading".to_owned()
        } else if !self.can_read(key) {
            "English only".to_owned()
        } else if !self.local_up() {
            "The server of this computer is not running".to_owned()
        } else if self.last_reply() == Some(key) {
            with_hint("Read aloud", Cmd::ReadAloud, cx)
        } else {
            "Read aloud".to_owned()
        };
        let off = !on && (!self.can_read(key) || !self.local_up());
        Button::new(("read", key as usize))
            .ghost()
            .xsmall()
            .icon(icon("volume-2").text_color(if on { pal.primary } else { pal.muted_fg }))
            .selected(on || self.aloud.ask == Some(key))
            .disabled(off)
            .tooltip(tip)
            .on_click(cx.listener(move |app, _, _, cx| app.read_reply(key, cx)))
    }

    /// Whether the speaker button of a reply stays without the mouse over it. `lined`: a line of
    /// what was done follows, so it is not the answer.
    pub(crate) fn speaker_stays(&self, key: u64, lined: bool) -> bool {
        self.aloud.ask == Some(key)
            || self.aloud.reading.as_ref().is_some_and(|r| r.key == key)
            || !lined && self.last_reply() == Some(key)
    }

    /// The question before the download, under the reply that was to be read.
    pub(crate) fn render_voice_ask(&self, key: u64, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(VoiceState::Missing { bytes, .. }) = self.aloud.voice else {
            return None;
        };
        if self.aloud.ask != Some(key) {
            return None;
        }
        let pal = palette(cx);
        let far: Vec<_> = self.envs.iter().filter(|e| e.cfg.id != LOCAL).collect();
        let far = match &far[..] {
            [] => String::new(),
            [one] => format!(", also those on {}", one.cfg.name),
            _ => ", also those on other computers".to_owned(),
        };
        Some(
            div()
                .debug_selector(|| "voice-ask".into())
                .mt(px(4.))
                .max_w(px(460.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(16.))
                .rounded(px(10.))
                .border_1()
                .border_color(pal.border)
                .bg(pal.card)
                .child(
                    div()
                        .text_size(px(theme::text::LG))
                        .font_weight(FontWeight::MEDIUM)
                        .child("Download the English voice?"),
                )
                .child(
                    div()
                        .text_size(px(theme::text::MD))
                        .text_color(pal.muted_fg)
                        .child(format!(
                            "{}, once, to this computer. It reads for all your threads{far}. About \
                             1 GB of memory while it reads.",
                            mb(bytes)
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .pt(px(6.))
                        .child(
                            Button::new("voice-yes")
                                .primary()
                                .small()
                                .icon(icon("download"))
                                .label(format!("Download {}", mb(bytes)))
                                .on_click(cx.listener(|app, _, _, cx| app.voice_download(cx))),
                        )
                        .child(
                            Button::new("voice-no")
                                .ghost()
                                .small()
                                .label("Not now")
                                .on_click(cx.listener(|app, _, _, cx| app.stop_reading(cx))),
                        ),
                )
                .into_any_element(),
        )
    }

    /// "140 of 318 MB", a bar and Cancel.
    pub(crate) fn render_voice_bar(
        &self,
        got: u64,
        bytes: u64,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let done = got as f32 / bytes.max(1) as f32;
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(div().flex_none().text_color(pal.muted_fg).child(format!(
                "{} of {}",
                got >> 20,
                mb(bytes)
            )))
            .child(
                div()
                    .flex_1()
                    .min_w(px(60.))
                    .h(px(6.))
                    .rounded_full()
                    .bg(pal.input)
                    .child(
                        div()
                            .h_full()
                            .w(relative(done.clamp(0., 1.)))
                            .rounded_full()
                            .bg(pal.primary),
                    ),
            )
            .child(
                Button::new("voice-cancel")
                    .ghost()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|app, _, _, cx| app.voice_cancel(cx))),
            )
    }

    /// Above the message box: the download, why nothing is heard, or the player.
    pub(crate) fn render_aloud(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = palette(cx);
        let bar = || {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(40.))
                .px(px(14.))
                .py(px(6.))
                .rounded(px(12.))
                .border_1()
                .border_color(pal.border)
                .bg(pal.card)
                .text_size(px(theme::text::MD))
        };
        let mark = |name: &str, color| icon(name).with_size(px(theme::glyph::MD)).text_color(color);
        let close = Button::new("read-close")
            .ghost()
            .xsmall()
            .icon(icon("x"))
            .tooltip("Close")
            .on_click(cx.listener(|app, _, _, cx| app.stop_reading(cx)));
        if let Some(VoiceState::Downloading { got, bytes }) = self.aloud.voice {
            return Some(
                bar()
                    .debug_selector(|| "voice-download".into())
                    .child(mark("download", pal.primary))
                    .child(div().flex_none().child("Downloading the voice"))
                    .child(self.render_voice_bar(got, bytes, &pal, cx).flex_1())
                    .into_any_element(),
            );
        }
        if let Some(why) = &self.aloud.failed {
            return Some(
                bar()
                    .debug_selector(|| "voice-failed".into())
                    .child(mark("circle-alert", pal.warning_fg))
                    .child(div().flex_1().min_w_0().child(why.clone()))
                    .child(
                        Button::new("read-again")
                            .ghost()
                            .small()
                            .label("Try again")
                            .on_click(cx.listener(|app, _, _, cx| app.aloud_again(cx))),
                    )
                    .child(close)
                    .into_any_element(),
            );
        }
        let r = self.aloud.reading.as_ref()?;
        let (at, of) = (r.at.0 + 1, r.paragraphs.len());
        let step = |id: &'static str, glyph: &str, tip: &'static str, on: bool| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon(glyph))
                .tooltip(tip)
                .on_click(cx.listener(move |app, _, _, cx| app.read_step(on, cx)))
        };
        let wide = self.chat_w >= 460.;
        Some(
            bar()
                .debug_selector(|| "player".into())
                .child(mark("volume-2", pal.primary))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(pal.muted_fg)
                        .child(match wide {
                            true => format!("Paragraph {at} of {of}"),
                            false => format!("{at}/{of}"),
                        }),
                )
                .child(step("read-back", "skip-back", "Back", false))
                .child(
                    Button::new("read-pause")
                        .primary()
                        .small()
                        .rounded(px(999.))
                        .icon(icon(if r.paused { "play" } else { "pause" }))
                        .tooltip(if r.paused { "Go on" } else { "Pause" })
                        .on_click(cx.listener(|app, _, _, cx| app.read_pause(cx))),
                )
                .child(step("read-next", "skip-forward", "Next", true).disabled(at == of))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Switch::new("read-every")
                                .small()
                                .checked(self.settings.aloud.every)
                                .when(wide, |s| s.label("After every reply"))
                                .tooltip("Read every new reply of the open thread")
                                .on_click(
                                    cx.listener(|app, on: &bool, _, cx| app.set_every(*on, cx)),
                                ),
                        )
                        .child(self.speed_menu(false, cx))
                        .child(close),
                )
                .into_any_element(),
        )
    }
}

impl BunshnApp {
    fn speed_menu(&self, caret: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let speed = self.settings.aloud.speed;
        let app = cx.entity();
        Button::new("read-speed")
            .outline()
            .small()
            .label(speed_label(speed))
            .dropdown_caret(caret)
            .when(!caret, |b| b.tooltip("Speed"))
            .dropdown_menu(move |menu, _, _| {
                SPEEDS.iter().fold(menu, |m, s| {
                    let (app, s) = (app.clone(), *s);
                    let item = PopupMenuItem::new(speed_label(s)).checked(s == speed);
                    m.item(
                        item.on_click(move |_, _, cx| app.update(cx, |a, cx| a.set_speed(s, cx))),
                    )
                })
            })
    }

    fn voice_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let voice = self.settings.aloud.voice.clone();
        let app = cx.entity();
        Button::new("read-voice")
            .outline()
            .small()
            .label(voice_label(&voice))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(px(360.));
                VOICES.iter().fold(menu, |m, v| {
                    let app = app.clone();
                    let item = PopupMenuItem::new(voice_label(v)).checked(*v == voice);
                    let pick =
                        |a: &mut Self, cx: &mut Context<Self>| a.set_voice((*v).to_owned(), cx);
                    m.item(item.on_click(move |_, _, cx| app.update(cx, pick)))
                })
            })
    }

    /// Settings, Voice: "Reading aloud".
    pub(crate) fn aloud_rows(&self, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let button =
            |id: &'static str, label: String| Button::new(id).outline().small().label(label);
        let ready = matches!(self.aloud.voice, Some(VoiceState::Ready));
        let (said, control): (Option<String>, AnyElement) = match &self.aloud.voice {
            _ if !self.local_up() => (
                Some("The server of this computer is not running".into()),
                div().into_any_element(),
            ),
            None => (None, div().into_any_element()),
            Some(VoiceState::Ready) => (
                Some(format!("{} on this computer", mb(SIZE))),
                button("voice-remove", "Remove".into())
                    .on_click(cx.listener(|app, _, _, cx| app.voice_remove(cx)))
                    .into_any_element(),
            ),
            Some(VoiceState::Downloading { got, bytes }) => (
                None,
                self.render_voice_bar(*got, *bytes, pal, cx)
                    .w(px(340.))
                    .into_any_element(),
            ),
            Some(VoiceState::Missing { bytes, why }) => (
                Some(
                    why.clone()
                        .unwrap_or_else(|| "About 1 GB of memory while it reads".into()),
                ),
                button("voice-get", format!("Download {}", mb(*bytes)))
                    .icon(icon("download"))
                    .on_click(cx.listener(|app, _, _, cx| app.voice_download(cx)))
                    .into_any_element(),
            ),
        };
        let every = Switch::new("read-every")
            .checked(self.settings.aloud.every)
            .disabled(!ready)
            .on_click(cx.listener(|app, on: &bool, _, cx| app.set_every(*on, cx)));
        let key = crate::keymap::hint(Cmd::ReadAloud, cx).unwrap_or_default();
        vec![
            row(pal, "Read replies aloud", None, every),
            row(pal, "Voice", None, self.voice_menu(cx)),
            row(pal, "Speed", None, self.speed_menu(true, cx)),
            row(pal, "Read the last reply", None, kbd(pal, &key)),
            row(pal, "English voice", said.as_deref(), control),
        ]
    }
}

/// "Emma (British)".
fn voice_label(id: &str) -> String {
    let (kind, name) = id.split_once('_').unwrap_or(("", id));
    let (first, rest) = name.split_at(name.chars().next().map_or(0, char::len_utf8));
    let accent = if kind.starts_with('b') {
        "British"
    } else {
        "American"
    };
    format!("{}{rest} ({accent})", first.to_uppercase())
}

type Ended = async_channel::Sender<Result<(), String>>;

fn no_player() -> Option<String> {
    let missing = bunshn_dictate::play::missing().filter(|_| !cfg!(test));
    missing.map(|e| format!("Reading aloud: {e}"))
}

#[cfg(not(test))]
fn play(audio: Audio, speed: f32, ended: Ended) -> Result<Sound, String> {
    let told = move |r: Result<(), bunshn_dictate::Error>| {
        let _ = ended.send_blocking(r.map_err(|e| format!("Reading aloud: {e}")));
    };
    let playing = Playing::start(audio.rate, audio.pcm, speed, told);
    playing.map(Sound::Real).map_err(|e| e.to_string())
}

/// Heard as soon as the test sends that it was.
#[cfg(test)]
fn play(audio: Audio, _: f32, ended: Ended) -> Result<Sound, String> {
    tests::HEARD.with(|h| h.borrow_mut().push((audio.rate, audio.pcm, ended)));
    Ok(Sound::Silent)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use bunshn_protocol::{Event, Request, Response, Role, ThreadId, ThreadStatus, VoiceState};
    use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext};

    use super::{SMALL, voice_label};
    use crate::env::{EnvConfig, LOCAL};
    use crate::net::{Cmd, NetEvent, Status};
    use crate::{BunshnApp, drawn};

    thread_local! {
        pub(super) static HEARD: RefCell<Vec<(u32, Vec<i16>, super::Ended)>> =
            const { RefCell::new(Vec::new()) };
    }

    const MD: &str = "It was stale.\n\n```rust\nlet a = 1;\n```\n\nNow it is not.";
    type Asked = async_channel::Receiver<Cmd>;

    /// The app with a thread of another machine open, and what each machine is asked.
    fn rig(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext, Asked, Asked) {
        let (app, cx) = drawn::app(cx);
        let (net, local) = async_channel::unbounded();
        let (other, theirs) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            let mut cfg = EnvConfig::local();
            (cfg.id, cfg.name) = ("far".into(), "build-box".into());
            let mut far = crate::start_env(cfg, &app.data_dir, &app.net_tx, cx);
            (far.cmds, far.status) = (other, Status::Connected);
            app.envs.push(far);
            (app.envs[0].cmds, app.envs[0].status) = (net, Status::Connected);
            app.put_project("far".into(), drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(app.threads[0].id.clone());
        });
        said(&app, cx, MD);
        (app, cx, local, theirs)
    }

    fn event(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, e: Event) {
        app.update_in(cx, |app, window, cx| {
            app.apply("far".into(), NetEvent::Event(e), window, cx);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn said(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, text: &str) {
        let e = Event::MessageAppended {
            thread_id: ThreadId("t1".into()),
            role: Role::Assistant,
            text: text.into(),
            message_id: None,
        };
        event(app, cx, e);
    }

    fn ended(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
        let e = Event::TurnCompleted {
            thread_id: ThreadId("t1".into()),
            turn_id: bunshn_protocol::TurnId("u1".into()),
            ok: true,
            error: None,
            usage: None,
        };
        event(app, cx, e);
    }

    fn act(
        app: &Entity<BunshnApp>,
        cx: &mut VisualTestContext,
        f: impl FnOnce(&mut BunshnApp, &mut Context<BunshnApp>),
    ) {
        app.update(cx, |app, cx| f(app, cx));
        cx.run_until_parked();
    }

    /// The one voice request that the local server got; other requests do not count.
    fn next(local: &Asked) -> Option<Cmd> {
        std::iter::from_fn(|| local.try_recv().ok()).find(|c| is_voice(&c.req))
    }

    fn is_voice(req: &Request) -> bool {
        matches!(
            req,
            Request::Speak { .. }
                | Request::GetVoice { .. }
                | Request::DownloadVoice { .. }
                | Request::CancelVoiceDownload
                | Request::RemoveVoice
        )
    }

    fn answer(cx: &mut VisualTestContext, cmd: Cmd, r: Response) {
        cmd.reply.try_send(Ok(r)).unwrap();
        cx.run_until_parked();
    }

    /// Answer a `Speak`; what it was to say.
    fn speak(cx: &mut VisualTestContext, local: &Asked) -> String {
        let cmd = next(local).expect("something to say");
        let Request::Speak { text, .. } = cmd.req.clone() else {
            panic!("{:?}", cmd.req)
        };
        let pcm = vec![text.len() as i16];
        answer(cx, cmd, Response::Audio { rate: 24_000, pcm });
        text
    }

    /// What plays was heard to its end.
    fn heard(cx: &mut VisualTestContext) -> usize {
        let (_, pcm, ended) = HEARD.with(|h| h.borrow_mut().remove(0));
        ended.try_send(Ok(())).unwrap();
        cx.run_until_parked();
        pcm[0] as usize
    }

    fn playing() -> usize {
        HEARD.with(|h| h.borrow().len())
    }

    fn missing(bytes: u64) -> Response {
        Response::Voice(VoiceState::Missing { bytes, why: None })
    }

    #[gpui_kit::test]
    fn paragraphs_are_read_in_order_by_the_local_server(cx: &mut TestAppContext) {
        let (app, cx, local, theirs) = rig(cx);
        act(&app, cx, |app, cx| app.read_last(cx));
        let cmd = next(&local).unwrap();
        assert!(matches!(&cmd.req, Request::GetVoice { voice } if voice == "bf_emma"));
        answer(cx, cmd, Response::Voice(VoiceState::Ready));

        assert_eq!(speak(cx, &local), "It was stale.");
        assert!(cx.debug_bounds("read-now").is_some() && cx.debug_bounds("player").is_some());
        // While the first is heard only the next one is prepared.
        assert_eq!(speak(cx, &local), "There is a code block here.");
        assert!(next(&local).is_none());
        assert_eq!((playing(), heard(cx)), (1, "It was stale.".len()));
        assert_eq!(speak(cx, &local), "Now it is not.");
        // Back and on again.
        act(&app, cx, |app, cx| app.read_step(false, cx));
        assert_eq!(speak(cx, &local), "It was stale.");
        act(&app, cx, |app, cx| app.read_step(true, cx));
        HEARD.with(|h| h.borrow_mut().clear());
        while let Some(cmd) = next(&local) {
            answer(
                cx,
                cmd,
                Response::Audio {
                    rate: 24_000,
                    pcm: vec![1],
                },
            );
        }
        heard(cx);
        heard(cx);
        assert!(app.read_with(cx, |app, _| app.aloud.reading.is_none()));
        assert!(cx.debug_bounds("player").is_none());
        let far = std::iter::from_fn(|| theirs.try_recv().ok());
        assert_eq!(
            far.filter(|c| is_voice(&c.req)).count(),
            0,
            "it needs no voice"
        );
    }

    #[gpui_kit::test]
    fn the_paragraph_that_is_heard_is_brought_into_view(cx: &mut TestAppContext) {
        let (app, cx, local, _) = rig(cx);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(480.)));
        let part = |n: usize| format!("Part {n} is about it. ").repeat(12);
        let long: Vec<String> = (1..=6).map(part).collect();
        said(&app, cx, &long.join("\n\n"));
        act(&app, cx, |app, cx| app.read_last(cx));
        answer(
            cx,
            next(&local).unwrap(),
            Response::Voice(VoiceState::Ready),
        );
        let seen = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let view = app.read_with(cx, |app, _| app.tl_list.viewport_bounds());
            let at = cx.debug_bounds("read-now").expect("it is drawn");
            assert!(at.top() >= view.top(), "{at:?} in {view:?}");
            assert!(at.top() < view.bottom(), "{at:?} in {view:?}");
        };
        seen(cx);
        for _ in 0..5 {
            act(&app, cx, |app, cx| app.read_step(true, cx));
            seen(cx);
        }
        HEARD.with(|h| h.borrow_mut().clear());
    }

    #[gpui_kit::test]
    fn the_voice_is_fetched_only_after_a_yes(cx: &mut TestAppContext) {
        let (app, cx, local, _) = rig(cx);
        act(&app, cx, |app, cx| app.read_last(cx));
        answer(cx, next(&local).unwrap(), missing(334_000_000));
        assert!(cx.debug_bounds("voice-ask").is_some());
        // Not now.
        act(&app, cx, |app, cx| app.stop_reading(cx));
        assert!(cx.debug_bounds("voice-ask").is_none() && next(&local).is_none());

        act(&app, cx, |app, cx| app.read_last(cx));
        answer(cx, next(&local).unwrap(), missing(334_000_000));
        act(&app, cx, |app, cx| app.voice_download(cx));
        let cmd = next(&local).unwrap();
        assert!(matches!(cmd.req, Request::DownloadVoice { .. }));
        let on = |got| VoiceState::Downloading {
            got,
            bytes: 334_000_000,
        };
        answer(cx, cmd, Response::Voice(on(0)));
        act(&app, cx, move |app, cx| {
            app.voice_progress(LOCAL, on(5), cx)
        });
        assert!(cx.debug_bounds("voice-download").is_some());
        // Then the reply that was asked for is read.
        act(&app, cx, |app, cx| {
            app.voice_progress(LOCAL, VoiceState::Ready, cx)
        });
        answer(
            cx,
            next(&local).unwrap(),
            Response::Voice(VoiceState::Ready),
        );
        assert_eq!(speak(cx, &local), "It was stale.");
        HEARD.with(|h| h.borrow_mut().clear());
    }

    #[gpui_kit::test]
    fn a_failed_download_can_be_tried_again(cx: &mut TestAppContext) {
        let (app, cx, local, _) = rig(cx);
        act(&app, cx, |app, cx| app.read_last(cx));
        answer(cx, next(&local).unwrap(), missing(334_000_000));
        act(&app, cx, |app, cx| app.voice_download(cx));
        let on = VoiceState::Downloading { got: 0, bytes: 9 };
        answer(cx, next(&local).unwrap(), Response::Voice(on));
        let failed = VoiceState::Missing {
            bytes: 334_000_000,
            why: Some("There is no connection.".into()),
        };
        let told = failed.clone();
        act(&app, cx, |app, cx| app.voice_progress(LOCAL, told, cx));
        answer(cx, next(&local).unwrap(), Response::Voice(failed));
        assert!(cx.debug_bounds("voice-failed").is_some() && next(&local).is_none());
        act(&app, cx, |app, cx| app.aloud_again(cx));
        assert!(matches!(
            next(&local).unwrap().req,
            Request::DownloadVoice { .. }
        ));
        // Another failure is no yes to a download.
        app.update(cx, |app, _| {
            app.aloud.voice = Some(VoiceState::Missing {
                bytes: 334_000_000,
                why: None,
            })
        });
        act(&app, cx, |app, cx| {
            app.aloud_fail("The server is gone.", cx)
        });
        act(&app, cx, |app, cx| app.aloud_again(cx));
        assert!(matches!(
            next(&local).unwrap().req,
            Request::GetVoice { .. }
        ));
    }

    #[gpui_kit::test]
    fn new_replies_wait_their_turn_if_they_are_wanted(cx: &mut TestAppContext) {
        let (app, cx, local, _) = rig(cx);
        ended(&app, cx);
        assert!(next(&local).is_none(), "off until it is turned on");
        act(&app, cx, |app, cx| app.set_every(true, cx));
        ended(&app, cx);
        answer(
            cx,
            next(&local).unwrap(),
            Response::Voice(VoiceState::Ready),
        );
        assert_eq!(speak(cx, &local), "It was stale.");
        said(&app, cx, "Alles ist gut und der Fehler ist nicht mehr da.");
        ended(&app, cx);
        said(&app, cx, "All green.");
        ended(&app, cx);
        let waiting = app.read_with(cx, |app, _| app.aloud.waiting.len());
        assert_eq!((waiting, playing()), (1, 1));
        // Dictating pauses it, another thread ends it.
        act(&app, cx, |app, _| app.hush());
        assert!(app.read_with(cx, |app, _| app.aloud.reading.as_ref().unwrap().paused));
        act(&app, cx, |app, cx| app.leave_thread(None, cx));
        assert!(app.read_with(cx, |app, _| {
            app.aloud.reading.is_none() && app.aloud.waiting.is_empty()
        }));
        // Without the voice it goes off again.
        while next(&local).is_some() {}
        act(&app, cx, |app, cx| app.voice_look(cx));
        answer(cx, next(&local).unwrap(), missing(SMALL + 1));
        assert!(!app.read_with(cx, |app, _| app.settings.aloud.every));
        HEARD.with(|h| h.borrow_mut().clear());
    }

    #[gpui_kit::test]
    fn stop_ends_the_sound_and_nothing_more_is_spoken(cx: &mut TestAppContext) {
        let (app, cx, local, _) = rig(cx);
        act(&app, cx, |app, cx| app.read_last(cx));
        answer(
            cx,
            next(&local).unwrap(),
            Response::Voice(VoiceState::Ready),
        );
        speak(cx, &local);
        // Stopped while the next sentence is being made.
        let made = next(&local).expect("the one ahead");
        act(&app, cx, |app, cx| app.read_last(cx));
        assert!(app.read_with(cx, |app, _| app.aloud.reading.is_none()));
        answer(
            cx,
            made,
            Response::Audio {
                rate: 24_000,
                pcm: vec![1],
            },
        );
        assert!(next(&local).is_none(), "no further sentence is asked for");
        assert_eq!(playing(), 1, "and the late one is not played");
        HEARD.with(|h| h.borrow_mut().clear());
    }

    #[test]
    fn a_voice_has_a_name() {
        assert_eq!(voice_label("bf_emma"), "Emma (British)");
        assert_eq!(voice_label("am_adam"), "Adam (American)");
    }
}
