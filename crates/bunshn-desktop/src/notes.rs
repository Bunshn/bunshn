//! The card in a chat that says what an agent did with a note (`bunshn_protocol::NoteCard`), and
//! the dialog in which the user changes it.

use bunshn_protocol::{
    CardState, MAX_NOTE_TEXT, MAX_NOTE_TITLE, NoteAct, NoteCard, NoteScope, NoteWaits, Request,
    ThreadId,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::cards::glyph;
use crate::env::EnvId;
use crate::theme::{self, palette, text};
use crate::{BunshnApp, git::wait_for_reply};

/// What the card says under the title. `project`: the name of the note's.
fn line(c: &NoteCard, project: &str) -> String {
    let you = c.scope == NoteScope::You;
    match (c.state, c.act) {
        (CardState::Applied, NoteAct::Added) if you => {
            "Saved about you. Every agent starts with it.".into()
        }
        (CardState::Applied, NoteAct::Added) => {
            format!("Saved for {project}. Every agent in this project starts with it.")
        }
        (CardState::Applied, NoteAct::Changed) if you => "Changed in the notes about you.".into(),
        (CardState::Applied, NoteAct::Changed) => format!("Changed for {project}."),
        (CardState::Applied, NoteAct::Deleted) if you => "Deleted from the notes about you.".into(),
        (CardState::Applied, NoteAct::Deleted) => format!("Deleted from the notes of {project}."),
        (CardState::Waiting, act) => {
            let what = match act {
                NoteAct::Added => "Not used until you keep it",
                NoteAct::Changed => "The old text stays until you keep this change",
                NoteAct::Deleted => "Not deleted until you agree",
            };
            let why = match c.why {
                Some(NoteWaits::AboutYou) => "it is about you, for every project",
                Some(NoteWaits::Yours) => "you wrote or pinned this note",
                Some(NoteWaits::Limited) => "this thread may use only some tools",
                // Not known is no less of a reason.
                Some(NoteWaits::Web) | None => "this thread has read pages from the web",
            };
            format!("{what}: {why}.")
        }
        (CardState::Declined, _) if c.why.is_some() => "Discarded.".into(),
        (CardState::Declined, _) => "Undone.".into(),
        (CardState::Past, _) => "This note has changed since.".into(),
    }
}

/// The files that a note is about: agents get their paths.
fn files(c: &NoteCard, color: Hsla) -> Option<Div> {
    (!c.files.is_empty()).then(|| {
        div()
            .text_size(px(text::SM))
            .text_color(color)
            .child(format!("Files: {}", c.files.join(", ")))
    })
}

impl BunshnApp {
    /// The card about a note in the chat of `thread`.
    pub(crate) fn render_note(
        &self,
        thread: &ThreadId,
        c: &NoteCard,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let thread = self.threads.iter().find(|t| t.id == *thread);
        let (project, env) = match thread {
            Some(t) => (
                self.project(&t.project_id).map(|p| p.name.clone()),
                self.env_of_project(&t.project_id),
            ),
            None => (None, self.current_env()),
        };
        let (live, env) = (env.connected(), env.cfg.id.clone());
        let project = project.unwrap_or_else(|| "this project".into());
        let waits = c.state == CardState::Waiting;
        let open = waits || c.state == CardState::Applied;
        let answer = |name: &str, label: &str, keep: bool, cx: &mut Context<Self>| {
            let (env, card) = (env.clone(), c.id);
            Button::new(SharedString::from(format!("note-{name}-{card}")))
                .label(label.to_owned())
                .small()
                .disabled(!live)
                .on_click(cx.listener(move |app, _, window, cx| {
                    let req = Request::KeepNote { card, keep };
                    app.request_to(&env, req, window, cx, |app, reply, _, cx| {
                        app.on_reply(reply, cx);
                    });
                }))
        };
        let edit = (open && c.act != NoteAct::Deleted).then(|| {
            let (env, card) = (env.clone(), c.clone());
            Button::new(SharedString::from(format!("note-edit-{}", c.id)))
                .label("Edit")
                .small()
                .disabled(!live)
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.edit_note(env.clone(), &card, window, cx);
                }))
        });
        let acts = match (open, waits, c.act) {
            (false, ..) => Vec::new(),
            (_, true, NoteAct::Deleted) => vec![
                answer("keep", "Delete", true, cx).primary(),
                answer("no", "Leave it", false, cx),
            ],
            (_, true, _) => [answer("keep", "Keep", true, cx).primary()]
                .into_iter()
                .chain(edit)
                .chain([answer("no", "Discard", false, cx)])
                .collect(),
            _ => edit
                .into_iter()
                .chain([answer("no", "Undo", false, cx)])
                .collect(),
        };
        let row = div().flex().flex_none().gap(px(8.)).children(acts);
        let (below, beside) = if waits {
            (Some(row), None)
        } else {
            (None, Some(row))
        };
        let web = waits && c.why == Some(NoteWaits::Web);
        let mark = if web { "globe" } else { "notebook-pen" };
        let tint = match (waits, open) {
            (true, _) => pal.warning_fg,
            (_, true) => pal.primary,
            _ => pal.muted_fg,
        };
        div()
            .debug_selector(|| "note-card".into())
            .flex()
            .items_start()
            .gap(px(12.))
            .p(px(14.))
            .rounded(px(10.))
            .border_1()
            .border_color(if waits { pal.warning_fg } else { pal.border })
            .bg(pal.card)
            .child(div().mt(px(2.)).child(glyph(mark, theme::glyph::MD, tint)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(text::MD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(!open, |d| d.text_color(pal.muted_fg))
                            .child(c.title.clone()),
                    )
                    // The user says yes to all of it, so all of it is there to read.
                    .when(waits && !c.text.is_empty(), |d| {
                        d.child(div().text_size(px(text::MD)).child(c.text.clone()))
                    })
                    .when(waits, |d| d.children(files(c, pal.muted_fg)))
                    .child(
                        div()
                            .text_size(px(text::SM))
                            .text_color(pal.muted_fg)
                            .child(line(c, &project)),
                    )
                    .children(below.map(|r| r.mt(px(8.)))),
            )
            .children(beside)
            .into_any_element()
    }

    fn edit_note(&mut self, env: EnvId, c: &NoteCard, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let view = cx.new(|cx| NoteEditor::new(app, env, c, window, cx));
        window.open_dialog(cx, move |d, _, _| {
            // Enter makes a new line.
            d.title("Edit note")
                .w(px(560.))
                .on_ok(|_, _, _| false)
                .child(view.clone())
        });
    }
}

/// A note as the user changes it.
struct NoteEditor {
    app: WeakEntity<BunshnApp>,
    env: EnvId,
    card: NoteCard,
    title: Entity<InputState>,
    text: Entity<TextareaState>,
    busy: bool,
    error: Option<String>,
    save: Option<Task<()>>,
}

impl NoteEditor {
    fn new(
        app: WeakEntity<BunshnApp>,
        env: EnvId,
        c: &NoteCard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).default_value(c.title.clone()));
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 14)
                .default_value(c.text.clone())
        });
        Self {
            app,
            env,
            card: c.clone(),
            title,
            text,
            busy: false,
            error: None,
            save: None,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_owned();
        let text = self.text.read(cx).value().trim().to_owned();
        let long = |s: &str, max| s.chars().count() > max;
        self.error = if title.is_empty() {
            Some("A note needs a title.".into())
        } else if long(&title, MAX_NOTE_TITLE) {
            Some(format!(
                "The title has more than {MAX_NOTE_TITLE} characters."
            ))
        } else if long(&text, MAX_NOTE_TEXT) {
            Some(format!(
                "The text has more than {MAX_NOTE_TEXT} characters."
            ))
        } else {
            None
        };
        cx.notify();
        if self.error.is_some() {
            return;
        }
        let req = Request::SaveNote {
            id: Some(self.card.note),
            scope: self.card.scope.clone(),
            title,
            text,
            files: self.card.files.clone(),
            base: self.card.version,
        };
        let app = self.app.upgrade();
        let sent = app.and_then(|a| a.read(cx).env(&self.env)?.dispatch(req));
        let Some(reply) = sent else {
            self.error = Some("Not connected.".into());
            return;
        };
        self.busy = true;
        self.save = Some(wait_for_reply(reply, window, cx, |v, reply, window, cx| {
            v.busy = false;
            match reply {
                Some(Ok(_)) => window.close_dialog(cx),
                Some(Err(e)) => v.error = Some(e),
                None => v.error = Some("Not connected.".into()),
            }
            cx.notify();
        }));
    }
}

impl Render for NoteEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(Input::new(&self.title))
            .child(Textarea::new(&self.text))
            .children(files(&self.card, pal.muted_fg))
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_size(px(text::SM))
                        .text_color(pal.error_fg)
                        .child(e),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("note-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("note-save")
                            .label("Save")
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|v, _, window, cx| v.submit(window, cx))),
                    ),
            )
    }
}
