//! Settings > Allowed: what runs without asking, on one computer, until the user takes it back.

use bunshn_protocol::{AllowScope, AllowedLine, Request, Response};
use gpui_kit::component::{
    Sizable as _, Size,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::mono;
use crate::env::EnvId;
use crate::git::wait_for_reply;
use crate::prefs::{card, heading};
use crate::sidebar::icon;
use crate::theme::{self, Palette};

pub struct AllowedPage {
    pub env: EnvId,
    /// Asked since the page was last opened, or the list last changed.
    pub asked: bool,
    lines: Option<Vec<AllowedLine>>,
}

impl Default for AllowedPage {
    fn default() -> Self {
        Self {
            env: crate::env::LOCAL.to_owned(),
            asked: false,
            lines: None,
        }
    }
}

impl BunshnApp {
    pub(crate) fn allowed_for(&mut self, env: EnvId, cx: &mut Context<Self>) {
        self.prefs.allowed = AllowedPage {
            env,
            ..AllowedPage::default()
        };
        cx.notify();
    }

    /// This computer keeps a list, and it may be another one now.
    pub(crate) fn allowed_changed(&mut self, env: EnvId, cx: &mut Context<Self>) {
        if self.prefs.allowed.env == env {
            self.prefs.allowed.asked = false;
        }
        self.allow_servers.insert(env);
        cx.notify();
    }

    fn look_at_allowed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.allowed.asked = true;
        let env = self.prefs.allowed.env.clone();
        let asked = self.env(&env).map(|e| e.dispatch(Request::ListAllowed));
        let Some(rx) = asked.flatten() else { return };
        wait_for_reply(rx, window, cx, move |app, reply, _, cx| {
            if app.prefs.allowed.env != env {
                return;
            }
            match reply {
                Some(Ok(Response::Allowed(lines))) => app.prefs.allowed.lines = Some(lines),
                reply => app.on_reply(reply, cx),
            }
            cx.notify();
        })
        .detach();
    }

    /// The server tells every app of the new list, this one too.
    fn take_back_allowed(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let env = self.env(&self.prefs.allowed.env);
        let Some(rx) = env.and_then(|e| e.dispatch(Request::TakeBackAllowed { id })) else {
            return;
        };
        wait_for_reply(rx, window, cx, |app, reply, _, cx| app.on_reply(reply, cx)).detach();
    }

    fn allowed_row(&self, pal: &Palette, l: &AllowedLine, cx: &mut Context<Self>) -> AnyElement {
        let id = l.id;
        let (mark, command) = match &*l.kind {
            "command" | "run" => ("terminal", true),
            "fetch" => ("globe", false),
            "key" => ("key", false),
            _ => ("wrench", false),
        };
        let what = match command {
            true => mono(l.text.clone(), theme::text::SM),
            false => div().text_size(px(theme::text::MD)).child(l.text.clone()),
        };
        let small = |text: String| {
            div()
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(text)
        };
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(46.))
            .px(px(16.))
            .py(px(8.))
            .child(icon(mark).with_size(Size::Size(px(theme::glyph::MD))))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .gap_x(px(10.))
                    .child(
                        div()
                            .flex_basis(px(200.))
                            .flex_grow(10_000.)
                            .min_w_0()
                            .child(what)
                            .children(l.folder.clone().map(small)),
                    )
                    .child(small(l.by.clone())),
            )
            .child(
                Button::new(("allowed-take-back", id as u64))
                    .debug_selector(move || format!("take-back-{id}"))
                    .small()
                    .ghost()
                    .icon(icon("x"))
                    .tooltip("Ask again")
                    .on_click(
                        cx.listener(move |app, _, window, cx| {
                            app.take_back_allowed(id, window, cx)
                        }),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn page_allowed(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let env = self.prefs.allowed.env.clone();
        let words = |text: &'static str| {
            div()
                .mt(px(4.))
                .text_size(px(theme::text::MD))
                .text_color(pal.muted_fg)
                .child(text)
        };
        let keeps = self.allow_servers.contains(&env);
        if !keeps && self.env(&env).is_some_and(|e| e.connected()) {
            return words("Bunshn on that computer needs an update for this").into_any_element();
        }
        if keeps && !self.prefs.allowed.asked {
            self.look_at_allowed(window, cx);
        }
        let all = self.prefs.allowed.lines.as_deref();
        // A group for everywhere, then the projects and the threads in the order they came up.
        let mut groups: Vec<(AllowScope, String, Vec<&AllowedLine>)> = Vec::new();
        let scopes = [
            AllowScope::Everywhere,
            AllowScope::Project,
            AllowScope::Thread,
        ];
        for scope in scopes {
            let of = |l: &&AllowedLine| l.scope == scope;
            for l in all.unwrap_or_default().iter().filter(of) {
                let same = |g: &&mut (AllowScope, String, Vec<&AllowedLine>)| {
                    let its = g.2[0];
                    g.0 == scope
                        && (&its.thread_id, &its.project_id) == (&l.thread_id, &l.project_id)
                };
                match groups.iter_mut().find(same) {
                    Some(g) => g.2.push(l),
                    None => groups.push((scope, self.allowed_name(l), vec![l])),
                }
            }
        }
        let empty = all.is_some_and(<[_]>::is_empty);
        div()
            .child(words(
                "What runs without asking you. Take a line away and it asks again.",
            ))
            .children(empty.then(|| words("Nothing yet").mt(px(16.))))
            .children(groups.into_iter().map(|(_, name, lines)| {
                let rows = lines.into_iter().map(|l| self.allowed_row(pal, l, cx));
                let rows = card(pal, rows.collect());
                div().child(heading(&name, pal)).child(rows)
            }))
            .into_any_element()
    }

    /// For what a line is allowed.
    fn allowed_name(&self, l: &AllowedLine) -> String {
        let project = l.project_id.as_ref().and_then(|id| self.project(id));
        match (&l.thread_id, project) {
            (Some(t), _) => format!("Thread {}", self.thread_label(&t.0)),
            (_, Some(p)) => p.name.clone(),
            _ if l.scope == AllowScope::Everywhere => "Everywhere".to_owned(),
            _ => "A project".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{AllowScope, AllowedLine, ApprovalId, ProjectId, Request, ThreadId};
    use gpui_kit::{Modifiers, TestAppContext};

    use crate::prefs::{Page, tests::settings};
    use crate::{BunshnApp, drawn, timeline::ApprovalItem};

    fn line(id: i64, scope: AllowScope, kind: &str, text: &str) -> AllowedLine {
        AllowedLine {
            id,
            scope,
            thread_id: (scope == AllowScope::Thread).then(|| ThreadId("t1".into())),
            project_id: (scope == AllowScope::Project).then(|| ProjectId("p".into())),
            kind: kind.into(),
            text: text.into(),
            folder: (kind == "command").then(|| "/shop".into()),
            by: "Codex, shell".into(),
            added_at: 0,
        }
    }

    #[gpui_kit::test]
    fn the_x_takes_back_that_line(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            app.envs[0].cmds = cmds;
            let env = app.envs[0].cfg.id.clone();
            app.allowed_changed(env, cx);
        });
        app.update(cx, |app, cx| app.open_settings(Page::Allowed, cx));
        let mut cx = settings(cx);
        let cx = &mut cx;
        app.update(cx, |app, cx| {
            app.prefs.allowed.asked = true;
            app.prefs.allowed.lines = Some(vec![
                line(7, AllowScope::Thread, "command", "cargo test"),
                line(8, AllowScope::Everywhere, "tool", "linear: get_issue"),
            ]);
            cx.notify();
        });
        cx.run_until_parked();
        let x = cx.debug_bounds("take-back-7").expect("the x of the line");
        assert!(cx.debug_bounds("take-back-8").unwrap().origin.y < x.origin.y);
        cx.simulate_click(x.center(), Modifiers::default());
        cx.run_until_parked();
        let sent: Vec<_> = std::iter::from_fn(|| asked.try_recv().ok()).collect();
        let took = |c: &crate::net::Cmd| c.req == Request::TakeBackAllowed { id: 7 };
        assert_eq!(sent.iter().filter(|c| took(c)).count(), 1);
        for c in sent {
            let _ = c.reply.try_send(Err("test over".into()));
        }
    }

    /// The menu is there only for what the card offers, and only if the server keeps a list: an
    /// older one shows as the agent wrote it.
    #[gpui_kit::test]
    fn always_says_for_how_long(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let card = r#"{"command":"make","newer_apps_offer":"this thread, this project"}"#;
        let item = |json: &str| {
            let id = ApprovalId("a".into());
            ApprovalItem::new(id, None, "Bash".into(), "make".into(), json.into())
        };
        app.update(cx, |app, cx| {
            app.threads = vec![drawn::working(1)].into();
            let scopes = |app: &BunshnApp, json| app.may_allow_for(&item(json), None);
            assert!(scopes(app, card).is_empty());
            let env = app.envs[0].cfg.id.clone();
            app.allowed_changed(env, cx);
            let both = [AllowScope::Thread, AllowScope::Project];
            assert_eq!(scopes(app, card), both);
            assert!(scopes(app, r#"{"command":"make"}"#).is_empty());
        });
    }
}
