//! Play on a shell block in the chat: the user's press runs it on a terminal of its own in the
//! thread's folder (`Request::RunScript`). Which blocks, what runs and when to ask first is in
//! `bunshn_client::script`. Nothing else than the button and its dialog may start one.

use bunshn_client::script::{RunState, Script, doubtful, revealed, run_of, script_of};
use bunshn_protocol::{Request, Response, Run, ThreadId};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
    text::TextView,
};
use gpui_kit::*;

use crate::cards::glyph;
use crate::panel::dot;
use crate::sidebar::icon;
use crate::theme::{self, palette};
use crate::{BunshnApp, View};

/// How the button says that the last run went; nothing before one, or after a stop.
fn mark(state: RunState, cx: &App) -> Option<Div> {
    let pal = palette(cx);
    let (sign, words, colour) = match state {
        RunState::Running => (
            dot(&pal).bg(pal.success_fg).into_any_element(),
            "running".to_owned(),
            pal.muted_fg,
        ),
        RunState::Done => (
            glyph("circle-check", theme::glyph::SM, pal.success_fg).into_any_element(),
            "done".to_owned(),
            pal.muted_fg,
        ),
        RunState::Failed(code) => (
            glyph("circle-x", theme::glyph::SM, pal.error_fg).into_any_element(),
            format!("failed ({code})"),
            pal.error_fg,
        ),
        RunState::Stopped => return None,
    };
    let row = div().flex().items_center().gap(px(4.)).text_color(colour);
    Some(row.child(sign).child(words))
}

impl BunshnApp {
    /// `view` with a play button on its shell blocks, which run in `thread`. Only for a finished
    /// message: a block that is still being written must not run.
    pub(crate) fn playable(
        &self,
        view: TextView,
        thread: Option<&ThreadId>,
        cx: &mut Context<Self>,
    ) -> TextView {
        let thread = thread.and_then(|id| self.threads.iter().find(|t| t.id == *id));
        let Some(t) = thread.filter(|t| !t.archived) else {
            return view;
        };
        let env = self.env_of_project(&t.project_id);
        if !self.script_servers.contains(&env.cfg.id) {
            return view;
        }
        let (app, thread, live) = (cx.weak_entity(), t.id.clone(), env.connected());
        let runs: Vec<Run> = self.runs.get(&thread).cloned().unwrap_or_default();
        view.code_block_actions(move |cb, _, cx| {
            let lang = cb.lang().unwrap_or_default();
            let code = cb.code();
            let play = script_of(&lang, &code).map(|script| {
                let state = run_of(&runs, &script).and_then(|(_, state)| mark(state, cx));
                let id = crate::timeline::hash(&format!("{} {code}", thread.0));
                let (app, thread) = (app.clone(), thread.clone());
                let button = Button::new(ElementId::Name(format!("play-{id}").into()))
                    .icon(icon("play"))
                    .ghost()
                    .xsmall()
                    .disabled(!live)
                    .tooltip("Run")
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let (thread, script) = (thread.clone(), script.clone());
                        let _ = app.update(cx, |app, cx| app.play(thread, script, window, cx));
                    });
                let button = div().debug_selector(|| "play".into()).child(button);
                let row = div().flex().items_center().gap(px(6.));
                let row = match state {
                    Some(state) => row.child(state),
                    None => row,
                };
                row.child(button).into_any_element()
            });
            crate::timeline::block_tools(cb.lang(), code, play, cx)
        })
    }

    /// The user pressed play.
    fn play(
        &mut self,
        thread: ThreadId,
        script: Script,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let runs = self.runs.get(&thread).map_or(&[][..], Vec::as_slice);
        let going = run_of(runs, &script).filter(|(_, state)| *state == RunState::Running);
        if let Some((id, _)) = going {
            return self.show_in_main(window, cx, move |app, window, cx| {
                app.visit(&thread, window, cx);
                app.pick_terminal(id, window, cx);
            });
        }
        if !doubtful(&script.text) {
            return self.run_script(thread, script, window, cx);
        }
        let app = cx.entity();
        let shown = SharedString::from(revealed(&script.text));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, thread, script) = (app.clone(), thread.clone(), script.clone());
            let text = div()
                .id("play-text")
                .debug_selector(|| "play-text".into())
                .max_h(px(320.))
                .overflow_y_scroll()
                .font_family(theme::mono())
                .text_size(px(theme::text::SM))
                .child(shown.clone());
            alert
                .title(format!("Run this {}?", script.shell.run_name()))
                .description(
                    "It has hidden characters, shown as \u{27e8}U+\u{2026}\u{27e9}, or a placeholder.",
                )
                .child(text)
                .confirm()
                // Enter would run it even with Cancel focused.
                .keyboard(false)
                .ok_text("Run")
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    let (thread, script) = (thread.clone(), script.clone());
                    app.update(cx, |app, cx| app.run_script(thread, script, window, cx));
                    true
                })
        });
    }

    /// Show the thread's chat, whose drawer has its terminals.
    fn visit(&mut self, thread: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Chat;
        if self.selected.as_ref() != Some(thread) || self.draft.is_some() {
            self.select(thread.clone(), window, cx);
        }
    }

    pub(crate) fn run_script(
        &mut self,
        thread: ThreadId,
        script: Script,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, move |app, window, cx| {
                app.run_script(thread, script, window, cx)
            });
        }
        // A block of a sub-thread beside the chat runs in that thread, so it comes to the front.
        self.visit(&thread, window, cx);
        let req = Request::RunScript {
            thread_id: thread.clone(),
            shell: script.shell,
            script: script.text,
        };
        // Its terminal gets the keyboard once it is there, and no other one before that.
        window.blur(cx);
        self.request_in(req, window, cx, move |app, reply, window, cx| match reply {
            Some(Ok(Response::Runs(runs))) => {
                for run in runs {
                    let id = run.id;
                    // It may have ended before this came.
                    let known = app.runs.get(&thread).into_iter().flatten();
                    if !known.into_iter().any(|r| r.id == id) {
                        app.run_changed(thread.clone(), run, cx);
                    }
                    if app.selected.as_ref() == Some(&thread) && app.draft.is_none() {
                        app.show_started(id, window, cx);
                    }
                }
            }
            Some(Err(e)) => window.push_notification(Notification::error(e), cx),
            other => app.on_reply(other, cx),
        });
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        EphemeralEvent, Event, Request, Response, Role, Run, ScriptShell, ThreadId,
    };
    use gpui_kit::{Modifiers, TestAppContext};

    use crate::drawn;
    use crate::net::NetEvent;

    /// A finished shell block gets the button, a press sends exactly its text, and hidden
    /// characters are asked about first. A rust block, a block that is still written, and a server
    /// that does not run scripts get none.
    #[gpui_kit::test]
    fn play_runs_a_finished_shell_block_by_a_press(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, _, _| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.settings.places.show_dock(false);
            app.put_project(app.envs[0].cfg.id.clone(), drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.selected = Some(ThreadId("t1".into()));
        });
        let hear = |event: NetEvent, cx: &mut gpui_kit::VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.apply(env, event, window, cx);
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        let said = |text: &str| {
            NetEvent::Event(Event::MessageAppended {
                thread_id: ThreadId("t1".into()),
                role: Role::Assistant,
                text: text.into(),
                message_id: None,
            })
        };
        let runs = NetEvent::Ephemeral(EphemeralEvent::RunsScripts);
        hear(said("```rust\nfn main() {}\n```"), cx);
        hear(said("```bash\necho 'a \"$b\" \\n'\necho c\n```"), cx);
        assert!(cx.debug_bounds("play").is_none(), "the server cannot");
        hear(runs, cx);
        let sent = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            std::iter::from_fn(|| asked.try_recv().ok())
                .filter_map(|c| match c.req {
                    Request::RunScript { shell, script, .. } => Some((c.reply, shell, script)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(sent(cx).is_empty(), "nothing runs by itself");
        let at = cx.debug_bounds("play").expect("a button").center();
        cx.simulate_click(at, Modifiers::none());
        let mut got = sent(cx);
        let (reply, shell, script) = got.pop().expect("a press runs it");
        assert!(got.is_empty());
        assert_eq!(shell, ScriptShell::Bash);
        assert_eq!(script, "echo 'a \"$b\" \\n'\necho c");
        let run = Run {
            id: 9,
            command: script,
            started_at: 0,
            ended_at: None,
            code: None,
            last_line: String::new(),
            action: Some(shell.run_name().into()),
            setup: false,
        };
        reply.try_send(Ok(Response::Runs(vec![run]))).unwrap();
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert!(app.in_sight(crate::settings::PanelTab::Terminal));
            assert_eq!(app.term_at().map(|at| at.1), Some(9));
        });
        // "Run again" on its tab runs the script, not a saved action of that name.
        app.update_in(cx, |app, _, cx| {
            let ended = Run {
                ended_at: Some(1),
                code: Some(0),
                ..app.run_here(9).unwrap().clone()
            };
            app.run_changed(ThreadId("t1".into()), ended, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let at = cx.debug_bounds("run-again").expect("a button").center();
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(sent(cx).len(), 1);

        // In another thread, so that only this block is there.
        app.update(cx, |app, _| {
            app.threads.push(drawn::working(2));
            app.tl = Default::default();
            app.selected = Some(ThreadId("t2".into()));
        });
        let hidden = NetEvent::Event(Event::MessageAppended {
            thread_id: ThreadId("t2".into()),
            role: Role::Assistant,
            text: "```sh\nrm \u{202e}x\n```".into(),
            message_id: None,
        });
        hear(hidden, cx);
        let at = cx.debug_bounds("play").expect("a button").center();
        cx.simulate_click(at, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(sent(cx).is_empty(), "it asks first");
        assert!(cx.debug_bounds("play-text").is_some());
    }
}
