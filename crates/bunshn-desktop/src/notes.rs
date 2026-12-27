//! The card in a chat that says what an agent did with a note (`bunshn_protocol::NoteCard`), and
//! the dialog in which the user changes it.

use bunshn_client::notes::{answers, checked, line};
use bunshn_protocol::{CardState, NoteAct, NoteCard, NoteScope, NoteWaits, Request, ThreadId};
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

/// The files that a note is about: agents get their paths.
fn files(files: &[String], color: Hsla) -> Option<Div> {
    (!files.is_empty()).then(|| {
        div()
            .text_size(px(text::SM))
            .text_color(color)
            .child(format!("Files: {}", files.join(", ")))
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
        let agent = thread.map(|t| t.provider);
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
                    app.edit_note(env.clone(), Draft::of(&card), window, cx);
                }))
        });
        let (yes, no) = answers(c.act);
        let acts = match (open, waits, c.act) {
            (false, ..) => Vec::new(),
            (_, true, _) => [answer("keep", yes, true, cx).primary()]
                .into_iter()
                .chain(edit)
                .chain([answer("no", no, false, cx)])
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
                    .when(waits, |d| d.children(files(&c.files, pal.muted_fg)))
                    .child(
                        div()
                            .text_size(px(text::SM))
                            .text_color(pal.muted_fg)
                            .child(line(c, &project, agent)),
                    )
                    .children(below.map(|r| r.mt(px(8.)))),
            )
            .children(beside)
            .into_any_element()
    }

    /// The dialog for a new note, or to change one.
    pub(crate) fn edit_note(
        &mut self,
        env: EnvId,
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.entity().downgrade();
        let title = if draft.id.is_some() {
            "Edit note"
        } else {
            "New note"
        };
        let view = cx.new(|cx| NoteEditor::new(app, env, draft, window, cx));
        window.open_dialog(cx, move |d, _, _| {
            // Enter makes a new line.
            d.title(title)
                .w(px(560.))
                .on_ok(|_, _, _| false)
                .child(view.clone())
        });
    }
}

/// What the dialog starts with.
pub(crate) struct Draft {
    id: Option<i64>,
    scope: NoteScope,
    pub title: String,
    pub text: String,
    files: Vec<String>,
    base: u64,
    /// It is made of a page that text from the web can be on.
    pub web: bool,
}

impl Draft {
    pub(crate) fn new(scope: NoteScope) -> Self {
        Self {
            id: None,
            scope,
            title: String::new(),
            text: String::new(),
            files: Vec::new(),
            base: 0,
            web: false,
        }
    }

    fn of(c: &NoteCard) -> Self {
        Self {
            id: Some(c.note),
            scope: c.scope.clone(),
            title: c.title.clone(),
            text: c.text.clone(),
            files: c.files.clone(),
            base: c.version,
            web: false,
        }
    }
}

/// A note as the user changes it.
struct NoteEditor {
    app: WeakEntity<BunshnApp>,
    env: EnvId,
    draft: Draft,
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
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Title")
                .default_value(draft.title.clone())
        });
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 14)
                .default_value(draft.text.clone())
        });
        Self {
            app,
            env,
            draft,
            title,
            text,
            busy: false,
            error: None,
            save: None,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().to_string();
        let typed = (title, self.text.read(cx).value().to_string());
        cx.notify();
        let (title, text) = match checked(&typed) {
            Ok(words) => words,
            Err(e) => return self.error = Some(e),
        };
        self.error = None;
        let req = Request::SaveNote {
            id: self.draft.id,
            scope: self.draft.scope.clone(),
            title,
            text,
            files: self.draft.files.clone(),
            base: self.draft.base,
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
                Some(Ok(_)) => {
                    v.app.update(cx, |app, cx| app.memory_changed(cx)).ok();
                    window.close_dialog(cx)
                }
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
            .when(self.draft.web, |d| {
                d.child(
                    div()
                        .debug_selector(|| "note-web".into())
                        .text_size(px(text::SM))
                        .text_color(pal.warning_fg)
                        .child(
                            "Text from the web can be on this page. Agents use the note as soon \
                             as you save it.",
                        ),
                )
            })
            .child(Input::new(&self.title))
            .child(Textarea::new(&self.text))
            .children(files(&self.draft.files, pal.muted_fg))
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
