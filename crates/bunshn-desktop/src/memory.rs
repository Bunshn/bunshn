//! Settings > Memory: the notes of a project or about the user, on one computer, and the switches.
//! The open note is at the right; `notes.rs` has the card in a chat and the dialog for a new one.

use bunshn_client::notes::{
    self, OWN_MEMORY, Sorted, answers, checked, sort, to_check, tokens, used, with_note,
    without_gone, words,
};
use bunshn_protocol::{
    Event, MAX_STEERING, Note, NoteAct, NoteScope, NoteState, NoteWaits, Notes,
    ORCHESTRATOR_PROJECT, Project, ProjectId, Request, Response, ThreadId, page_title,
};
use chrono::TimeZone as _;
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::EnvId;
use crate::notes::Draft;
use crate::panel::tip;
use crate::prefs::{Page, card, row};
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette};
use crate::timeline::now_ms;

/// Rows of a list before the user asks for more of them, and how many more they then get.
const ROWS: usize = 20;

/// What the page shows.
pub struct MemoryPage {
    env: EnvId,
    /// Asked since the page was opened or a note changed.
    pub asked: bool,
    /// The project of the first tab, and whether the other one is open.
    project: Option<ProjectId>,
    you: bool,
    list: Option<Notes>,
    find: Entity<InputState>,
    /// The open note, and the version that is in the fields.
    open: Option<(i64, u64)>,
    title: Entity<InputState>,
    text: Entity<TextareaState>,
    /// What the fields were filled with.
    shown: (String, String),
    /// Rows on show of the lists that have more, by their heading.
    more: Vec<(&'static str, usize)>,
    /// The notes that the open thread started with.
    pub of_thread: Vec<Note>,
    /// The notice of `tell_of_memory` is on show.
    telling: bool,
}

impl MemoryPage {
    pub fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        let find = cx.new(|cx| InputState::new(window, cx));
        let title = cx.new(|cx| InputState::new(window, cx));
        let text = cx.new(|cx| TextareaState::new(window, cx).auto_grow(5, 16));
        let changed = |_: &mut BunshnApp, ev: &InputEvent, cx: &mut Context<BunshnApp>| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        };
        for input in [&find, &title] {
            cx.subscribe(input, move |app, _, ev, cx| changed(app, ev, cx))
                .detach();
        }
        cx.subscribe(&text, move |app, _, ev, cx| changed(app, ev, cx))
            .detach();
        Self {
            env: crate::env::LOCAL.to_owned(),
            asked: false,
            project: None,
            you: false,
            list: None,
            find,
            open: None,
            title,
            text,
            shown: Default::default(),
            more: Vec::new(),
            of_thread: Vec::new(),
            telling: false,
        }
    }

    /// What it knows of the open thread, and not of the page.
    pub(crate) fn keep_of_thread(&mut self, old: &mut Self) {
        self.of_thread = std::mem::take(&mut old.of_thread);
        self.telling = old.telling;
    }

    fn scope(&self) -> NoteScope {
        match &self.project {
            Some(p) if !self.you => NoteScope::Project(p.clone()),
            _ => NoteScope::You,
        }
    }

    fn typed(&self, cx: &App) -> (String, String) {
        let title = self.title.read(cx).value().to_string();
        (title, self.text.read(cx).value().to_string())
    }

    /// The user changed the open note and did not save it.
    pub(crate) fn changed(&self, cx: &App) -> bool {
        self.open.is_some() && self.typed(cx) != self.shown
    }

    fn note(&self) -> Option<&Note> {
        let (id, _) = self.open?;
        self.list.as_ref()?.notes.iter().find(|n| n.id == id)
    }

    /// The open note as it is typed, or why it cannot be saved so.
    fn to_save(&self, cx: &App) -> Option<Result<Request, String>> {
        let (n, (id, base)) = (self.note()?, self.open?);
        Some(
            checked(&self.typed(cx)).map(|(title, text)| Request::SaveNote {
                id: Some(id),
                scope: n.scope.clone(),
                title,
                text,
                // Those on show.
                files: notes::files(n).to_vec(),
                base,
            }),
        )
    }

    /// The note the user changed and did not save, and its computer.
    pub(crate) fn unsaved(&self, cx: &App) -> Option<(EnvId, Request)> {
        let req = self.to_save(cx).filter(|_| self.changed(cx))?.ok()?;
        Some((self.env.clone(), req))
    }
}

fn count(n: usize) -> String {
    format!("{n} note{}", if n == 1 { "" } else { "s" })
}

/// `today`, `yesterday`, else the day.
fn day(ms: i64) -> String {
    let at = |ms| chrono::Local.timestamp_millis_opt(ms).single();
    let (Some(t), Some(now)) = (at(ms), at(now_ms())) else {
        return String::new();
    };
    match (now.date_naive() - t.date_naive()).num_days() {
        0 => "today".into(),
        1 => "yesterday".into(),
        ..300 => t.format("%-d %B").to_string(),
        _ => t.format("%-d %B %Y").to_string(),
    }
}

impl BunshnApp {
    /// The projects that can have notes, on the page's computer.
    pub(crate) fn memory_projects(&self, env: &EnvId) -> Vec<&Project> {
        let its = self.projects_on(env).into_iter();
        its.filter(|p| p.main_thread().is_some() && p.id.0 != ORCHESTRATOR_PROJECT)
            .collect()
    }

    /// Settings > Memory with this note open, of the open thread's computer.
    pub(crate) fn open_memory(&mut self, at: Option<(NoteScope, i64)>, cx: &mut Context<Self>) {
        let env = self.current_env().cfg.id.clone();
        self.with_settings(Page::Memory, cx, move |app, window, cx| {
            if !app.leave_note(window, cx) {
                return;
            }
            app.memory_for(env);
            if let Some((scope, id)) = at {
                let page = &mut app.prefs.memory;
                match scope {
                    NoteScope::You => page.you = true,
                    NoteScope::Project(p) => page.project = Some(p),
                }
                // Filled in once the list is here.
                page.open = Some((id, 0));
            }
            cx.notify();
        });
    }

    fn memory_for(&mut self, env: EnvId) {
        let open = self.selected_thread().map(|t| t.project_id.clone());
        let all = self.memory_projects(&env);
        let its = all.iter().find(|p| Some(&p.id) == open.as_ref());
        let project = its.or(all.first()).map(|p| p.id.clone());
        let page = &mut self.prefs.memory;
        (page.env, page.project, page.you) = (env, project, false);
        (page.list, page.open, page.asked) = (None, None, false);
    }

    /// Ask for the notes on show.
    fn memory_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (env, scope) = (self.prefs.memory.env.clone(), self.prefs.memory.scope());
        self.prefs.memory.asked = true;
        let req = Request::ListNotes(scope.clone());
        self.request_to(
            &env.clone(),
            req,
            window,
            cx,
            move |app, reply, window, cx| {
                let page = &mut app.prefs.memory;
                if page.env != env || page.scope() != scope {
                    return;
                }
                match reply {
                    Some(Ok(Response::Notes(notes))) => page.list = Some(notes),
                    Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                    _ => {}
                }
                app.fill_note(window, cx);
                cx.notify();
            },
        );
    }

    /// The fields get the open note as it is now, unless the user is changing it.
    fn fill_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = &self.prefs.memory;
        let Some((id, version)) = page.open else {
            return;
        };
        let Some(n) = page.note() else {
            if version == 0 || !page.changed(cx) {
                self.prefs.memory.open = None;
            }
            return;
        };
        if version != 0 && page.changed(cx) {
            return;
        }
        let (shown, version) = (words(n), n.version);
        let page = &mut self.prefs.memory;
        page.open = Some((id, version));
        if page.typed(cx) != shown {
            let (title, text) = shown.clone();
            page.title
                .update(cx, |s, cx| s.set_value(title, window, cx));
            page.text.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        // As the fields give it back: they may write line ends in another way.
        page.shown = page.typed(cx);
    }

    /// Whether the open note can be left: what the user typed is not thrown away.
    pub(crate) fn leave_note(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let free = !self.prefs.memory.changed(cx);
        if !free {
            let text = "Save the note you changed first, or cancel the change";
            window.push_notification(Notification::warning(text), cx);
        }
        free
    }

    fn open_note(&mut self, id: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.leave_note(window, cx) {
            self.prefs.memory.open = id.map(|id| (id, 0));
            self.fill_note(window, cx);
            cx.notify();
        }
    }

    fn memory_tab(
        &mut self,
        you: bool,
        project: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.leave_note(window, cx) {
            return;
        }
        let page = &mut self.prefs.memory;
        page.you = you;
        if project.is_some() {
            page.project = project;
        }
        (page.list, page.open, page.asked) = (None, None, false);
        page.more.clear();
        cx.notify();
    }

    /// Ask the page's computer to change something, then show how it is.
    fn memory_do(&mut self, req: Request, window: &mut Window, cx: &mut Context<Self>) {
        let env = self.prefs.memory.env.clone();
        self.memory_do_on(env, req, window, cx, |_, _, _| {});
    }

    fn memory_do_on(
        &mut self,
        env: EnvId,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.request_to(&env, req, window, cx, move |app, reply, window, cx| {
            match reply {
                Some(Ok(_)) => done(app, window, cx),
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                None => app.on_reply(None, cx),
            }
            app.prefs.memory.asked = false;
            cx.notify();
        });
    }

    /// Something about notes changed, or their server is back.
    pub(crate) fn memory_changed(&mut self, cx: &mut Context<Self>) {
        self.prefs.memory.asked = false;
        cx.notify();
    }

    pub(crate) fn memory_event(&mut self, ev: &Event, cx: &mut Context<Self>) {
        if matches!(ev, Event::NoteChanged { .. }) {
            self.memory_changed(cx);
        }
    }

    /// The notes that the open thread started with, for the Session tab.
    pub(crate) fn fetch_thread_notes(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let req = Request::ListThreadNotes {
            thread_id: thread_id.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            if let Some(Ok(Response::Notes(n))) = reply
                && app.selected.as_ref() == Some(&thread_id)
            {
                app.prefs.memory.of_thread = n.notes;
                cx.notify();
            }
        });
    }

    /// When the agents of a server first have memory, until the user has closed or opened it.
    pub(crate) fn tell_of_memory(
        &mut self,
        env: &EnvId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.memory_told {
            return;
        }
        let req = Request::ListNotes(NoteScope::You);
        self.request_to(env, req, window, cx, |app, reply, window, cx| {
            let on = matches!(reply, Some(Ok(Response::Notes(Notes { on: true, .. }))));
            if on && let Some(note) = app.memory_notice(cx) {
                window.push_notification(note, cx);
            }
        });
    }

    /// `None`: the user has seen it, or it is on show.
    fn memory_notice(&mut self, cx: &mut Context<Self>) -> Option<Notification> {
        if self.settings.memory_told || std::mem::replace(&mut self.prefs.memory.telling, true) {
            return None;
        }
        let app = cx.entity().downgrade();
        let seen = app.clone();
        let note = Notification::info("Claude\u{2019}s own memory is off in Bunshn.")
            .title("Agents now share notes")
            .autohide(false)
            // Also by the button below.
            .on_close(move |_, cx| {
                seen.update(cx, |a, _| a.memory_seen()).ok();
            })
            .action(move |_, _, cx| {
                let app = app.clone();
                Button::new("memory-told")
                    .label("Open Memory")
                    .small()
                    .on_click(cx.listener(move |note, _, window, cx| {
                        note.dismiss(window, cx);
                        app.update(cx, |a, cx| a.open_memory(None, cx)).ok();
                    }))
            });
        Some(note)
    }

    fn memory_seen(&mut self) {
        self.settings.memory_told = true;
        self.save_settings();
    }

    /// The shown page of the scratchpad as a new note, for the user to shorten and save.
    pub(crate) fn note_of_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((page, web)), Some(t)) = (self.shown_scratch(), self.selected_thread()) else {
            return;
        };
        let scope = match self.project(&t.project_id) {
            Some(p) if p.id.0 != ORCHESTRATOR_PROJECT => NoteScope::Project(p.id.clone()),
            _ => NoteScope::You,
        };
        let env = self.env_of_project(&t.project_id).cfg.id.clone();
        let (title, text) = of_page(&page);
        let mut draft = Draft::new(scope);
        (draft.title, draft.text, draft.web) = (title, text, web);
        self.edit_note(env, draft, window, cx);
    }

    /// The notes that the open thread started with. A click opens one.
    pub(crate) fn started_with(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        /// Rows before the rest is one line.
        const MOST: usize = 5;
        let pal = palette(cx);
        let notes = &self.prefs.memory.of_thread;
        let line = |id: SharedString, at: Option<(NoteScope, i64)>, text: String, cx: &mut _| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .min_h(px(26.))
                .mx(px(-6.))
                .px(px(6.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.bg(pal.accent))
                .text_size(px(theme::text::MD))
                .child(
                    icon("notebook-pen")
                        .with_size(Size::Size(px(theme::glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(div().flex_1().min_w_0().truncate().child(text))
                .on_click(Context::listener(cx, move |app: &mut Self, _, _, cx| {
                    app.open_memory(at.clone(), cx)
                }))
        };
        let rows = notes.iter().take(MOST).map(|n| {
            let id = SharedString::from(format!("thread-note-{}", n.id));
            line(id, Some((n.scope.clone(), n.id)), n.title.clone(), cx)
                .tooltip(tip("The agent knows of this note".into()))
        });
        let mut rows: Vec<_> = rows.collect();
        if let rest @ 1.. = notes.len().saturating_sub(MOST) {
            rows.push(line(
                "thread-notes".into(),
                None,
                format!("{rest} more"),
                cx,
            ));
        }
        (!rows.is_empty()).then(|| div().children(rows).into_any_element())
    }

    fn note_thread(&self, id: &Option<ThreadId>) -> Option<(ThreadId, String)> {
        let t = self.threads.iter().find(|t| Some(&t.id) == id.as_ref())?;
        Some((t.id.clone(), t.title.clone()))
    }

    /// The switch for all memory, beside the page's title.
    pub(crate) fn memory_switch(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let on = self.prefs.memory.list.as_ref()?.on;
        Some(self.one_memory_switch("memory-on", None, on, cx))
    }

    fn one_memory_switch(
        &self,
        id: &'static str,
        project_id: Option<ProjectId>,
        on: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Off everywhere, a project's own switch changes nothing.
        let list = self.prefs.memory.list.as_ref();
        let moot = project_id.is_some() && list.is_some_and(|l| !l.on);
        self.switch(id, on, cx, move |app, on, window, cx| {
            if let Some(list) = &mut app.prefs.memory.list {
                match project_id {
                    Some(_) => list.project_on = on,
                    None => list.on = on,
                }
            }
            let project_id = project_id.clone();
            let req = Request::SetMemory { project_id, on };
            app.memory_do(req, window, cx);
        })
        .disabled(moot)
        .into_any_element()
    }

    pub(crate) fn page_memory(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let env = self.prefs.memory.env.clone();
        let there = |p: &ProjectId| self.memory_projects(&env).iter().any(|q| q.id == *p);
        let gone = match &self.prefs.memory.project {
            Some(p) => !there(p),
            None => !self.memory_projects(&env).is_empty() && !self.prefs.memory.you,
        };
        if (self.env(&env).is_none() || gone) && !self.prefs.memory.changed(cx) {
            self.memory_for(self.current_env().cfg.id.clone());
        }
        let live = |app: &Self| {
            let env = app.env(&app.prefs.memory.env);
            env.is_some_and(|e| e.connected())
        };
        if !self.prefs.memory.asked && live(self) {
            self.memory_ask(window, cx);
        }
        let page = &self.prefs.memory;
        let own = div()
            .mt(px(4.))
            .text_size(px(theme::text::SM))
            .text_color(pal.muted_fg)
            .child(OWN_MEMORY);
        let tools = div().child(own).child(self.memory_tools(pal, cx));
        let Some(list) = &page.list else {
            let away = (!live(self)).then(|| {
                div()
                    .mt(px(16.))
                    .text_size(px(theme::text::MD))
                    .text_color(pal.muted_fg)
                    .child("Not connected")
            });
            return div().child(tools).children(away).into_any_element();
        };
        let project = page.project.as_ref().filter(|_| !page.you);
        let project = project.and_then(|id| self.project(id));
        let switch = project.map(|p| {
            let on = list.project_on;
            let switch = self.one_memory_switch("memory-project", Some(p.id.clone()), on, cx);
            let title = format!("Use memory in {}", p.name);
            let what = "Off: agents get no notes here and save none. The notes stay.";
            card(pal, vec![row(pal, &title, Some(what), switch)]).mt(px(12.))
        });
        let find = page.find.read(cx).value();
        let s = sort(&list.notes, &find);
        let none = s == Sorted::default();
        let cost = format!(
            "{}, {} tokens a session",
            count(s.start.len()),
            tokens(&s.start)
        );
        let check = s.check.len().to_string();
        div()
            .child(tools)
            .children(switch)
            .child(self.note_list(pal, "To check", check, &s.check, cx))
            .child(self.note_list(pal, "Agents start with these", cost, &s.start, cx))
            .child(self.note_list(
                pal,
                "Found by search only",
                count(s.search.len()),
                &s.search,
                cx,
            ))
            .child(self.note_list(pal, "Deleted", "kept for 30 days".into(), &s.deleted, cx))
            .when(none, |d| {
                d.child(
                    div()
                        .mt(px(22.))
                        .text_size(px(theme::text::MD))
                        .text_color(pal.muted_fg)
                        .child("No notes"),
                )
            })
            .into_any_element()
    }

    /// The computer, the tabs, the search and New note.
    fn memory_tools(&self, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let page = &self.prefs.memory;
        let machine = self.env(&page.env).filter(|_| self.envs.len() > 1);
        let machine = machine.map(|e| {
            let app = cx.entity().downgrade();
            crate::picker::machine_button(
                app.clone(),
                e.cfg.id.clone(),
                crate::picker::machine_name(&e.cfg),
                false,
                pal.muted_fg,
                move |env, window, cx| {
                    app.update(cx, |a, cx| {
                        if a.leave_note(window, cx) {
                            a.memory_for(env);
                            cx.notify();
                        }
                    })
                    .ok();
                },
            )
        });
        let all = self.memory_projects(&page.env);
        let mine = page.project.as_ref();
        let mine = mine.and_then(|id| all.iter().find(|p| p.id == *id));
        let tab = mine.map(|p| {
            let tab = Button::new("memory-tab-project")
                .label(p.name.clone())
                .selected(!page.you);
            if all.len() < 2 {
                let open =
                    cx.listener(|app, _, window, cx| app.memory_tab(false, None, window, cx));
                return tab.on_click(open).into_any_element();
            }
            let all: Vec<_> = all.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
            let (app, on) = (cx.entity().downgrade(), p.id.clone());
            tab.dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    all.iter().fold(menu.scrollable(true), |menu, (id, name)| {
                        let (app, pick) = (app.clone(), id.clone());
                        menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(*id == on)
                                .on_click(move |_, window, cx| {
                                    let pick = Some(pick.clone());
                                    app.update(cx, |a, cx| a.memory_tab(false, pick, window, cx))
                                        .ok();
                                }),
                        )
                    })
                })
                .into_any_element()
        });
        let you = Button::new("memory-tab-you")
            .label("About you")
            .selected(page.you || mine.is_none())
            .on_click(cx.listener(|app, _, window, cx| app.memory_tab(true, None, window, cx)));
        let new = Button::new("memory-new")
            .icon(icon("plus"))
            .label("New note")
            .disabled(page.list.is_none())
            .on_click(cx.listener(|app, _, window, cx| {
                let page = &app.prefs.memory;
                let draft = Draft::new(page.scope());
                app.edit_note(page.env.clone(), draft, window, cx);
            }));
        let search = icon("search")
            .with_size(Size::Size(px(theme::glyph::MD)))
            .text_color(pal.muted_fg);
        div()
            .children(machine.map(|m| div().flex().mt(px(12.)).child(m)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .mt(px(12.))
                    .children(tab)
                    .child(you)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(140.))
                            .child(Input::new(&page.find).prefix(search)),
                    )
                    .child(new),
            )
    }

    /// One list with its heading; nothing without notes.
    fn note_list(
        &self,
        pal: &Palette,
        name: &'static str,
        says: String,
        notes: &[&Note],
        cx: &mut Context<Self>,
    ) -> Div {
        if notes.is_empty() {
            return div();
        }
        let more = &self.prefs.memory.more;
        let most = more.iter().find(|m| m.0 == name).map_or(ROWS, |m| m.1);
        let rest = notes.len().saturating_sub(most);
        let rows = notes.iter().take(most).map(|n| self.note_row(pal, n, cx));
        let check = name == "To check";
        let colour = if check {
            pal.warning_fg
        } else {
            pal.foreground
        };
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .when(check, |d| d.justify_start().gap(px(8.)))
                    .mt(px(22.))
                    .mb(px(8.))
                    .text_size(px(theme::text::MD))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colour)
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(says),
                    ),
            )
            .child(card(pal, rows.collect()))
            .when(rest > 0, |d| {
                d.child(
                    div().flex().justify_center().mt(px(8.)).child(
                        Button::new(SharedString::from(format!("more-{name}")))
                            .label(format!("{rest} more"))
                            .ghost()
                            .small()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                let more = &mut app.prefs.memory.more;
                                more.retain(|m| m.0 != name);
                                more.push((name, most + ROWS));
                                cx.notify();
                            })),
                    ),
                )
            })
    }

    fn note_row(&self, pal: &Palette, n: &Note, cx: &mut Context<Self>) -> AnyElement {
        let (id, by) = (n.id, notes::by(n));
        let deleted = n.state == NoteState::Deleted;
        let check = n.waits.is_some() || !n.missing.is_empty() && !deleted;
        let web = |n: &Note| {
            n.waits
                .as_ref()
                .is_some_and(|c| c.why == Some(NoteWaits::Web))
        };
        let (glyph, colour) = match () {
            _ if web(n) => ("globe", pal.warning_fg),
            _ if n.waits.is_some() => ("notebook-pen", pal.warning_fg),
            _ if check => ("file-x", pal.warning_fg),
            _ if n.pinned => ("pin", pal.primary),
            _ if n.listed => ("notebook-pen", pal.muted_fg),
            _ => ("archive", pal.muted_fg),
        };
        let says = if check {
            let ago = n.waits.is_some().then(|| day(n.changed_at));
            let ago = ago.filter(|_| n.state == NoteState::Waiting);
            [Some(to_check(n, by)), ago]
        } else if deleted {
            [Some(day(n.changed_at)), None]
        } else {
            let who = match self.note_thread(&n.by) {
                Some((_, title)) => format!("{by}, in {title}"),
                None => by.to_owned(),
            };
            [Some(who), used(n, now_ms())]
        };
        let says: Vec<String> = says.into_iter().flatten().collect();
        let open = self.prefs.memory.open.is_some_and(|(o, _)| o == id);
        let live = self.env(&self.prefs.memory.env);
        let live = live.is_some_and(|e| e.connected());
        // A row does not show the text, so what brings it to agents is on the open note only.
        let drop = if let Some(c) = &n.waits {
            let no = Request::KeepNote {
                card: c.id,
                keep: false,
            };
            Some((answers(c.act).1, no))
        } else {
            check.then_some(("Delete", Request::DeleteNote { id }))
        };
        let drop = drop.map(|(tip, req)| {
            Button::new(SharedString::from(format!("note-drop-{id}")))
                .icon(icon("x"))
                .ghost()
                .xsmall()
                .tooltip(tip)
                .disabled(!live)
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    if app.prefs.memory.open.is_some_and(|(o, _)| o == id)
                        && !app.leave_note(window, cx)
                    {
                        return;
                    }
                    app.memory_do(req.clone(), window, cx);
                }))
        });
        div()
            .id(SharedString::from(format!("note-row-{id}")))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(8.))
            .cursor_pointer()
            .when(open, |d| d.bg(pal.accent))
            .when(!open, |d| d.hover(|s| s.bg(pal.accent.opacity(0.5))))
            .on_click(cx.listener(move |app, _, window, cx| app.open_note(Some(id), window, cx)))
            .child(
                icon(glyph)
                    .with_size(Size::Size(px(theme::glyph::MD)))
                    .text_color(colour),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::text::MD))
                            .child(words(n).0),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(says.join(" · ")),
                    ),
            )
            .children(drop)
            .into_any_element()
    }

    /// The open note, at the right of the page.
    pub(crate) fn render_open_note(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = palette(cx);
        let page = &self.prefs.memory;
        let n = page.note().filter(|_| self.page == Page::Memory)?;
        let (id, by) = (n.id, notes::by(n));
        let changed = page.changed(cx);
        let deleted = n.state == NoteState::Deleted;
        let live = self.env(&page.env).is_some_and(|e| e.connected());
        let small = |text: String| {
            div()
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(text)
        };
        let fact = |name: &'static str, what: AnyElement| {
            div()
                .flex()
                .gap(px(12.))
                .text_size(px(theme::text::MD))
                .child(
                    div()
                        .flex_none()
                        .w(px(84.))
                        .text_color(pal.muted_fg)
                        .child(name),
                )
                .child(div().flex_1().min_w_0().child(what))
        };
        let act =
            |name: &'static str, glyph: &str, label: &str, req: Request, cx: &mut Context<Self>| {
                Button::new(name)
                    .icon(icon(glyph))
                    .label(label.to_owned())
                    .small()
                    .disabled(!live || changed)
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.memory_do(req.clone(), window, cx);
                    }))
            };
        let thread = self.note_thread(&n.by).map(|(id, title)| {
            let link = div()
                .id("note-thread")
                .cursor_pointer()
                .truncate()
                .text_color(pal.primary)
                .hover(|s| s.underline())
                .child(title)
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.show_in_main(window, cx, {
                        let id = id.clone();
                        move |app, window, cx| app.open_thread(id, window, cx)
                    });
                }));
            fact("In", link.into_any_element())
        });
        let its = notes::files(n);
        let files = (!its.is_empty()).then(|| {
            let files = its.iter().map(|f| match n.missing.contains(f) {
                true => div()
                    .text_color(pal.warning_fg)
                    .child(format!("{f} (gone)")),
                false => div().child(f.clone()),
            });
            fact("Belongs to", div().children(files).into_any_element())
        });
        let last = n
            .used_at
            .map(|at| fact("Last used", day(at).into_any_element()));
        let older = n.older.iter().map(|o| {
            let who = match (&o.by, self.note_thread(&o.by)) {
                (None, _) => "You",
                (Some(by), Some(_)) => {
                    let t = self.threads.iter().find(|t| t.id == *by);
                    t.map_or("An agent", |t| t.provider.agent())
                }
                (Some(_), None) => "An agent",
            };
            let version = Some(o.version);
            let back = Request::RestoreNote { id, version };
            div()
                .id(SharedString::from(format!("note-older-{}", o.version)))
                .flex()
                .items_center()
                .gap(px(12.))
                .text_size(px(theme::text::MD))
                .text_color(pal.muted_fg)
                .tooltip(tip(format!("{}\n\n{}", o.title, o.text)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("{}, {who}", day(o.at))),
                )
                .when(n.waits.is_none() && !deleted, |d| {
                    d.child(
                        Button::new(SharedString::from(format!("note-restore-{}", o.version)))
                            .label("Restore")
                            .ghost()
                            .xsmall()
                            .disabled(!live || changed)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.memory_do(back.clone(), window, cx);
                            })),
                    )
                })
        });
        let older: Vec<_> = older.collect();
        let acts = if deleted {
            let back = Request::RestoreNote { id, version: None };
            vec![act("note-back", "undo-2", "Restore", back, cx)]
        } else if let Some(c) = &n.waits {
            let answer = |keep| Request::KeepNote { card: c.id, keep };
            let (yes, no) = answers(c.act);
            vec![
                act("note-keep", "check", yes, answer(true), cx).primary(),
                act("note-drop", "x", no, answer(false), cx),
            ]
        } else {
            let pinned = !n.pinned;
            let pin = if n.pinned {
                ("pin-off", "Unpin")
            } else {
                ("pin", "Pin")
            };
            let pin = act(
                "note-pin",
                pin.0,
                pin.1,
                Request::PinNote { id, pinned },
                cx,
            )
            .tooltip("Agents start with it, however long it is not used");
            let steer = matches!(n.scope, NoteScope::Project(_)).then(|| {
                Button::new("note-steer")
                    .icon(icon("megaphone"))
                    .label("Make it steering")
                    .small()
                    .tooltip("Every prompt in the project then has it, as a rule of yours")
                    .disabled(!live || changed)
                    .on_click(cx.listener(move |app, _, window, cx| app.steer_with(id, window, cx)))
            });
            let delete = act(
                "note-delete",
                "trash",
                "Delete",
                Request::DeleteNote { id },
                cx,
            );
            let keep = (!n.missing.is_empty()).then(|| {
                let label = "Keep without the file";
                act("note-keep", "check", label, without_gone(n), cx).primary()
            });
            [keep, Some(pin), steer, Some(delete)]
                .into_iter()
                .flatten()
                .collect()
        };
        let waits = n.waits.as_ref().map(|_| {
            div()
                .text_size(px(theme::text::SM))
                .text_color(pal.warning_fg)
                .child(to_check(n, by))
        });
        // What is in use while a change waits.
        let now = n.waits.as_ref().filter(|c| c.act == NoteAct::Changed);
        let now = now.map(|_| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(theme::text::MD))
                        .font_weight(FontWeight::MEDIUM)
                        .child("As it is now"),
                )
                .child(small(n.title.clone()))
                .child(small(n.text.clone()))
                .when(!n.files.is_empty() && n.files != its, |d| {
                    d.child(small(format!("Files: {}", n.files.join(", "))))
                })
        });
        let save = changed.then(|| {
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("note-cancel-edit")
                        .label("Cancel")
                        .small()
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.prefs.memory.open = Some((id, 0));
                            app.fill_note(window, cx);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("note-save-edit")
                        .label("Save")
                        .small()
                        .primary()
                        .disabled(!live)
                        .on_click(cx.listener(|app, _, window, cx| app.save_open_note(window, cx))),
                )
        });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px_4()
            .pb(px(40.))
            .children(waits)
            .child(Input::new(&page.title).disabled(deleted))
            .child(Textarea::new(&page.text).disabled(deleted))
            .children(save)
            .children(now)
            .child(fact(
                "Written by",
                format!("{by}, {}", day(n.changed_at)).into_any_element(),
            ))
            .children(thread)
            .children(files)
            .children(last)
            .when(!older.is_empty(), |d| {
                d.child(
                    div()
                        .mt(px(8.))
                        .text_size(px(theme::text::MD))
                        .font_weight(FontWeight::MEDIUM)
                        .child("Earlier"),
                )
                .children(older)
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .mt(px(8.))
                    .children(acts),
            );
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(360.))
                .h_full()
                .bg(pal.sidebar)
                .border_l_1()
                .border_color(pal.border)
                .child(crate::prefs::title_strip(true))
                .child(
                    div()
                        .id("note-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(body),
                )
                .into_any_element(),
        )
    }

    fn save_open_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = &self.prefs.memory;
        let (Some((id, base)), Some(req)) = (page.open, page.to_save(cx)) else {
            return;
        };
        let req = match req {
            Ok(req) => req,
            Err(e) => return window.push_notification(Notification::error(e), cx),
        };
        let sent = page.typed(cx);
        let env = page.env.clone();
        self.memory_do_on(env, req, window, cx, move |app, _, _| {
            // What was typed since stays, and is not saved yet.
            let page = &mut app.prefs.memory;
            if page.open == Some((id, base)) {
                page.shown = sent;
                page.open = Some((id, base + 1));
            }
        });
    }

    /// Move a note into its project's steering.
    fn steer_with(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let page = &self.prefs.memory;
        let Some(n) = page.note().filter(|n| n.id == id) else {
            return;
        };
        let NoteScope::Project(project_id) = n.scope.clone() else {
            return;
        };
        let Some(p) = self.project(&project_id) else {
            return;
        };
        let (before, name) = (p.steering.clone(), p.name.clone());
        let text = with_note(&before, &n.title, &n.text);
        if text.chars().count() > MAX_STEERING {
            let e = format!("The steering of {name} would be over {MAX_STEERING} characters");
            return window.push_notification(Notification::error(e), cx);
        }
        let set = |text: &str| Request::SetProjectSteering {
            project_id: project_id.clone(),
            text: text.to_owned(),
        };
        let (req, back) = (set(&text), set(&before));
        let env = page.env.clone();
        self.memory_do_on(env.clone(), req, window, cx, move |app, window, cx| {
            let req = Request::DeleteNote { id };
            app.memory_do_on(env, req, window, cx, move |_, window, cx| {
                let app = cx.entity().downgrade();
                let note = Notification::success(format!("Moved to the steering of {name}"));
                let note = note.action(move |_, _, cx| {
                    let undo = (app.clone(), project_id.clone(), text.clone(), back.clone());
                    Button::new("steer-undo")
                        .label("Undo")
                        .small()
                        .on_click(cx.listener(move |note, _, window, cx| {
                            note.dismiss(window, cx);
                            let (app, project, text, back) = undo.clone();
                            app.update(cx, |a, cx| {
                                a.steer_back(id, &project, &text, back, window, cx)
                            })
                            .ok();
                        }))
                });
                window.push_notification(note, cx);
            });
        });
    }

    /// Undo of [`Self::steer_with`]: the steering was made `text`, and `back` undoes that.
    fn steer_back(
        &mut self,
        id: i64,
        project: &ProjectId,
        text: &str,
        back: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project(project).is_none_or(|p| p.steering != text) {
            let e = "Not undone: the steering has changed since";
            return window.push_notification(Notification::error(e), cx);
        }
        // The note first: were only one of them to work, nothing is lost.
        let note = Request::RestoreNote { id, version: None };
        let env = self.env_of_project(project).cfg.id.clone();
        self.memory_do_on(env.clone(), note, window, cx, |app, window, cx| {
            app.memory_do_on(env, back, window, cx, |_, _, _| {});
        });
    }
}

/// The title and text of a note made of a page: its heading is the title.
fn of_page(page: &str) -> (String, String) {
    let text = page.trim();
    let first = text.lines().next().unwrap_or_default();
    let rest = match first.starts_with('#') {
        true => text[first.len()..].trim(),
        false => text,
    };
    (page_title(text), rest.to_owned())
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        CardState, Event, Note, NoteAct, NoteCard, NoteScope, NoteState, NoteWaits, Notes,
        Provider, Request, Response, ThreadId,
    };
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::of_page;
    use crate::prefs::Page;
    use crate::settings_window::SETTINGS;

    fn note(id: i64, title: &str) -> Note {
        Note {
            id,
            scope: NoteScope::Project(crate::drawn::project("p", "t1").id),
            title: title.into(),
            text: "The text".into(),
            files: Vec::new(),
            state: NoteState::Active,
            pinned: false,
            yours: false,
            by: Some(ThreadId("t1".into())),
            harness: Some(Provider::Codex),
            created_at: 0,
            changed_at: id,
            used_at: None,
            uses: 0,
            version: 3,
            missing: Vec::new(),
            listed: true,
            waits: None,
            older: Vec::new(),
        }
    }

    fn waits(n: Note, act: NoteAct, why: NoteWaits) -> Note {
        let card = NoteCard {
            id: 70 + n.id,
            note: n.id,
            scope: n.scope.clone(),
            act,
            state: CardState::Waiting,
            why: Some(why),
            title: n.title.clone(),
            text: "As the agent wants it".into(),
            files: vec!["new.rs".into()],
            version: n.version,
        };
        Note {
            waits: Some(card),
            ..n
        }
    }

    fn some() -> Vec<Note> {
        let gone = vec!["a.rs".to_owned()];
        vec![
            note(1, "Plain"),
            Note {
                pinned: true,
                ..note(2, "Pinned")
            },
            Note {
                listed: false,
                ..note(3, "Old")
            },
            Note {
                state: NoteState::Deleted,
                missing: gone.clone(),
                ..note(4, "Deleted")
            },
            waits(note(5, "Changed"), NoteAct::Changed, NoteWaits::Yours),
            Note {
                files: vec!["a.rs".into(), "b.rs".into()],
                missing: gone,
                listed: false,
                ..note(6, "Its file is gone")
            },
        ]
    }

    #[core::prelude::v1::test]
    fn a_page_becomes_a_note() {
        let page = of_page("# Heading\n\nText\n");
        assert_eq!(page, ("Heading".to_owned(), "Text".to_owned()));
        assert_eq!(of_page("One line").1, "One line");
    }

    #[gpui_kit::test]
    fn the_notice_comes_back_until_it_is_closed(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        app.update_in(cx, |app, _, cx| {
            let shown = app.memory_notice(cx).unwrap();
            // A second server has memory as well: one notice is enough.
            assert!(app.memory_notice(cx).is_none() && !app.settings.memory_told);
            // The next start of the app.
            drop(shown);
            app.prefs.memory.telling = false;
        });
        app.update(cx, |app, cx| {
            assert!(app.memory_notice(cx).is_some());
            app.memory_seen();
            app.prefs.memory.telling = false;
            assert!(app.memory_notice(cx).is_none());
        });
    }

    #[gpui_kit::test]
    fn what_is_typed_is_kept_until_it_is_saved(cx: &mut TestAppContext) {
        let (app, main) = crate::drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        app.update(main, |app, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.projects = vec![crate::drawn::project("p", "t1")];
            let env = app.envs[0].cfg.id.clone();
            app.project_env.insert(app.projects[0].id.clone(), env);
            let at = note(1, "").scope;
            app.open_memory(Some((at, 1)), cx);
        });
        main.run_until_parked();
        let window = main.update(|_, cx| crate::windows::find(SETTINGS, cx).unwrap());
        let cx = &mut VisualTestContext::from_window(window, main);
        // The server has these notes; what it was asked for else comes back.
        let answer = |notes: Vec<Note>, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let mut other = Vec::new();
            while let Ok(cmd) = asked.try_recv() {
                let got = match cmd.req {
                    Request::ListNotes(_) => Response::Notes(Notes {
                        notes: notes.clone(),
                        on: true,
                        project_on: true,
                    }),
                    req => {
                        other.push(req);
                        Response::Ok
                    }
                };
                let _ = cmd.reply.try_send(Ok(got));
                cx.run_until_parked();
            }
            other
        };
        answer(some(), cx);
        app.update_in(cx, |app, window, cx| {
            assert!(app.page == Page::Memory);
            let page = &app.prefs.memory;
            assert_eq!(page.typed(cx).0, "Plain");
            assert!(!page.changed(cx) && app.render_open_note(cx).is_some());
            let title = app.prefs.memory.title.clone();
            title.update(cx, |s, cx| s.set_value("Mine", window, cx));
            let card = waits(note(1, "x"), NoteAct::Added, NoteWaits::Web).waits;
            let thread_id = ThreadId("t1".into());
            let card = card.unwrap();
            app.memory_event(&Event::NoteChanged { thread_id, card }, cx);
        });
        // The note changed meanwhile: the fields keep what was typed, and its version.
        let mut changed = some();
        (changed[0].title, changed[0].version) = ("Theirs".into(), 4);
        answer(changed, cx);
        app.update_in(cx, |app, window, cx| {
            let page = &app.prefs.memory;
            assert_eq!(page.typed(cx).0, "Mine");
            assert_eq!(page.open, Some((1, 3)));
            app.save_open_note(window, cx);
        });
        let mut saved = some();
        (saved[0].title, saved[0].version) = ("Mine".into(), 4);
        let asked = answer(saved, cx);
        let is =
            |r: &Request| matches!(r, Request::SaveNote { title, base: 3, .. } if title == "Mine");
        assert!(asked.iter().any(is), "{asked:?}");
        app.update_in(cx, |app, window, cx| {
            assert!(!app.prefs.memory.changed(cx));
            app.open_note(Some(5), window, cx);
            // What the agent wants is in the fields.
            assert_eq!(app.prefs.memory.typed(cx).1, "As the agent wants it");
            // A change of it goes with the files on show, which are the agent's.
            let text = app.prefs.memory.text.clone();
            text.update(cx, |s, cx| s.set_value("Better", window, cx));
            app.save_open_note(window, cx);
        });
        let asked = answer(some(), cx);
        let is = |r: &Request| matches!(r, Request::SaveNote { files, .. } if files == &["new.rs"]);
        assert!(asked.iter().any(is), "{asked:?}");
    }

    #[gpui_kit::test]
    fn a_half_written_note_keeps_settings_open(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        app.update(cx, |app, cx| app.open_settings(Page::Memory, cx));
        cx.run_until_parked();
        let find = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| crate::windows::find(SETTINGS, cx))
        };
        let window = find(cx).expect("a window of its own");
        let mut there = VisualTestContext::from_window(window, cx);
        app.update_in(&mut there, |app, window, cx| {
            app.prefs.memory.open = Some((1, 3));
            let text = app.prefs.memory.text.clone();
            text.update(cx, |s, cx| s.set_value("Half", window, cx));
            // Also from another page: the note is shown.
            app.page = Page::General;
        });
        there.update(crate::windows::close);
        assert_eq!(find(cx), Some(window));
        app.update(cx, |app, cx| {
            assert!(app.page == Page::Memory && app.prefs.memory.changed(cx));
            app.prefs.memory.open = None;
        });
        there.update(crate::windows::close);
        assert_eq!(find(cx), None);
    }

    #[gpui_kit::test]
    fn quitting_asks_about_a_half_written_note(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        app.update(cx, |app, cx| app.open_settings(Page::Memory, cx));
        cx.run_until_parked();
        let window = cx.update(|_, cx| crate::windows::find(SETTINGS, cx).unwrap());
        let mut there = VisualTestContext::from_window(window, cx);
        app.update_in(&mut there, |app, window, cx| {
            app.prefs.memory.open = Some((1, 3));
            let text = app.prefs.memory.text.clone();
            text.update(cx, |s, cx| s.set_value("Half", window, cx));
            app.page = Page::General;
        });
        let quits = |cx: &mut VisualTestContext| {
            let went = std::rc::Rc::new(std::cell::Cell::new(false));
            let goes = went.clone();
            // Asked for by the app at work, as an update does.
            app.update(cx, |_, cx| {
                crate::settings_window::quit(cx, move |_| {
                    goes.set(true);
                    false
                })
            });
            cx.run_until_parked();
            went.get()
        };
        assert!(!quits(cx));
        app.update(cx, |app, cx| {
            assert!(app.page == Page::Memory && app.prefs.memory.changed(cx));
            app.prefs.memory.open = None;
        });
        assert!(quits(cx));
    }

    /// Another device asked for the restart: who is at this one may be typing.
    #[gpui_kit::test]
    fn a_remote_restart_leaves_the_note_and_the_keyboard(cx: &mut TestAppContext) {
        use gpui_kit::Focusable as _;
        use gpui_kit::component::WindowExt as _;
        let (app, cx) = crate::drawn::main_window(cx);
        let main = cx.update(|window, _| window.window_handle());
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, crate::drawn::project("p", "t1"));
            app.threads = vec![crate::drawn::working(1)];
            app.selected = Some(ThreadId("t1".into()));
            app.open_settings(Page::Memory, cx)
        });
        cx.run_until_parked();
        let window = cx.update(|_, cx| crate::windows::find(SETTINGS, cx).unwrap());
        let mut there = VisualTestContext::from_window(window, cx);
        app.update_in(&mut there, |app, window, cx| {
            app.prefs.memory.open = Some((1, 3));
            let text = app.prefs.memory.text.clone();
            text.update(cx, |s, cx| s.set_value("Half", window, cx));
            app.page = Page::General;
        });
        // Not `update_in`: that takes the window that drew the app last.
        let in_main = |cx: &mut VisualTestContext,
                       run: &dyn Fn(
            &mut crate::BunshnApp,
            &mut gpui_kit::Window,
            &mut gpui_kit::Context<crate::BunshnApp>,
        )| {
            cx.update(|window, cx| app.update(cx, |app, cx| run(app, window, cx)));
            cx.run_until_parked();
        };
        in_main(cx, &|app, window, cx| {
            window.activate_window();
            app.input.update(cx, |i, cx| i.focus(window, cx));
        });
        let writes = |app: &crate::BunshnApp, window: &gpui_kit::Window, cx: &gpui_kit::App| {
            app.input.read(cx).focus_handle(cx).is_focused(window)
        };
        assert_eq!(cx.update(|_, cx| crate::windows::front(cx)), Some(main));
        in_main(cx, &|app, window, cx| assert!(writes(app, window, cx)));
        for _ in 0..2 {
            in_main(cx, &|app, window, cx| {
                app.updates.asked = Some(std::time::Instant::now());
                app.restart_if_asked(window, cx);
            });
        }
        assert_eq!(cx.update(|_, cx| crate::windows::front(cx)), Some(main));
        in_main(cx, &|app, window, cx| {
            assert!(writes(app, window, cx));
            assert_eq!(window.notifications(cx).len(), 1, "it is said, once");
            assert!(app.page == Page::General && app.prefs.memory.changed(cx));
        });
    }

    /// The close button of the main window, as the tray has it.
    #[cfg(windows)]
    #[gpui_kit::test]
    fn the_main_windows_close_hides_it_or_quits(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        let hidden = std::rc::Rc::new(std::cell::Cell::new(0));
        let hides = hidden.clone();
        cx.update(|window, cx| {
            let hide = move || hides.set(hides.get() + 1);
            crate::main_closes(app.downgrade(), hide, window, cx)
        });
        app.update(cx, |app, cx| {
            app.settings.places = crate::place::Places::docked(&[crate::settings::PanelTab::Diff]);
            app.set_opens(crate::place::Opens::Windows, cx);
            app.open_settings(Page::Memory, cx);
        });
        cx.run_until_parked();
        let window = cx.update(|_, cx| crate::windows::find(SETTINGS, cx).unwrap());
        let mut there = VisualTestContext::from_window(window, cx);
        // It keeps Settings open, and Bunshn with it: a sign that Bunshn was to quit.
        app.update_in(&mut there, |app, window, cx| {
            app.prefs.memory.open = Some((1, 3));
            let text = app.prefs.memory.text.clone();
            text.update(cx, |s, cx| s.set_value("Half", window, cx));
        });
        let open = cx.windows().len();
        assert_eq!(open, 3, "a tool's window too");
        for (to_tray, asked) in [(true, false), (false, true)] {
            app.update(cx, |app, _| {
                app.settings.close_to_tray = to_tray;
                app.page = Page::General;
            });
            assert!(!cx.update(crate::windows::may_close), "never closed");
            cx.run_until_parked();
            assert_eq!(app.read_with(cx, |app, _| app.page == Page::Memory), asked);
            assert_eq!((hidden.get(), cx.windows().len()), (1, open));
        }
    }

    /// The system ends the session without asking: the note is saved as it is.
    #[gpui_kit::test]
    fn quitting_saves_a_half_written_note(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        app.update(cx, |app, cx| {
            app.envs[0].cmds = cmds;
            app.open_settings(Page::General, cx);
        });
        cx.run_until_parked();
        let window = cx.update(|_, cx| crate::windows::find(SETTINGS, cx).unwrap());
        let mut there = VisualTestContext::from_window(window, cx);
        app.update_in(&mut there, |app, window, cx| {
            let page = &mut app.prefs.memory;
            page.env.clone_from(&app.envs[0].cfg.id);
            page.list = Some(Notes {
                notes: some(),
                on: true,
                project_on: true,
            });
            page.open = Some((1, 3));
            let (title, text) = (page.title.clone(), page.text.clone());
            title.update(cx, |s, cx| s.set_value("Plain", window, cx));
            text.update(cx, |s, cx| s.set_value("Half", window, cx));
        });
        crate::drawn::quit(cx);
        let sent = std::iter::from_fn(|| asked.try_recv().ok()).find_map(|cmd| match cmd.req {
            Request::SaveNote { id, text, base, .. } => Some((id, text, base)),
            _ => None,
        });
        assert_eq!(sent, Some((Some(1), "Half".to_owned(), 3)));
    }
}
