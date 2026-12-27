//! The suggested next prompt: grey text in the empty message box after a reply, which Tab puts in.
//! It is the harness's guess (`EphemeralEvent::PromptSuggested`), so it is never sent by itself.
//! Its switch is in Settings > Providers, one for each machine, as it uses that machine's plan.

use bunshn_protocol::{
    MessageTo, PermissionMode, Provider, Request, Response, ThreadId, ThreadStatus,
};
use gpui_kit::component::{Disableable as _, switch::Switch};
use gpui_kit::*;

use crate::{BunshnApp, env::EnvId, flow::is_side, theme::Palette};

/// The only harness that suggests something.
pub(crate) const HARNESS: Provider = Provider::ClaudeCode;

impl BunshnApp {
    pub(crate) fn suggested(&mut self, id: ThreadId, text: String, cx: &mut Context<Self>) {
        // It comes after the reply; for a thread that works again it is too late.
        let idle = |t: &bunshn_protocol::Thread| t.id == id && t.status == ThreadStatus::Idle;
        if self.threads.iter().any(idle) {
            self.flow.suggested.insert(id, text);
            cx.notify();
        }
    }

    /// What is suggested in the message box on screen: only while nothing else is in it or waits.
    pub(crate) fn suggestion(&self, cx: &App) -> Option<&str> {
        let t = self.selected_thread().filter(|_| self.draft.is_none())?;
        let to = self.unsent.to.as_ref()?;
        let says = self.flow.suggested.get(&t.id)?;
        let free = *to == MessageTo::Thread(t.id.clone())
            && t.status == ThreadStatus::Idle
            && t.permission_mode != PermissionMode::Plan
            && !is_side(t)
            && !self.goal_works(&t.id)
            && self.tl.pending_approval().is_none()
            && self.queued.get(&t.id).is_none_or(Vec::is_empty)
            && self.review.of(to).is_empty()
            && !self.has_attached(to)
            && self.input.read(cx).value().is_empty();
        free.then_some(says)
    }

    /// The user types: it is gone, also when the box is empty again.
    pub(crate) fn suggestion_typed_over(&mut self, cx: &App) {
        if let Some(MessageTo::Thread(id)) = &self.unsent.to
            && !self.input.read(cx).value().is_empty()
        {
            self.flow.suggested.remove(id);
        }
    }

    /// Tab: put it in the box as if it was typed. Esc: away with it. False when there is none.
    pub(crate) fn suggestion_key(
        &mut self,
        take: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(text) = self.suggestion(cx).map(str::to_owned) else {
            return false;
        };
        if let Some(id) = &self.selected {
            self.flow.suggested.remove(id);
        }
        if take {
            self.input
                .update(cx, |i, cx| i.replace_text_in_range(None, &text, window, cx));
        }
        cx.notify();
        true
    }

    /// Over the empty message box, where its text begins.
    pub(crate) fn render_suggestion(&self, pal: &Palette, cx: &App) -> Option<AnyElement> {
        // Not over the placeholder, which goes just after the suggestion came.
        let text = self.suggestion(cx).filter(|_| self.flow.blank)?.to_owned();
        let el = div()
            .debug_selector(|| "suggestion".to_owned())
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .px(component::Size::Medium.input_px())
            .py(component::Size::Medium.input_py())
            // As the box writes its text.
            .text_sm()
            .line_height(rems(1.25))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(pal.muted_fg.opacity(0.7))
            .child(div().min_w_0().truncate().child(text))
            .child(crate::palette::kbd_box(pal, "Tab"));
        Some(el.into_any_element())
    }

    /// Ask each machine whether its switch is on.
    pub(crate) fn fetch_suggests(&mut self, cx: &mut Context<Self>) {
        self.prefs.suggests_asked = true;
        for e in &self.envs {
            let get = Request::GetPromptSuggestions { provider: HARNESS };
            let Some(rx) = e.dispatch(get).filter(|_| e.connected()) else {
                continue;
            };
            let env = e.cfg.id.clone();
            cx.spawn(async move |this, cx| {
                if let Ok(Ok(Response::PromptSuggestions(on))) = rx.recv().await {
                    this.update(cx, |app, cx| app.put_suggests(&env, on, cx))
                        .ok();
                }
            })
            .detach();
        }
    }

    fn put_suggests(&mut self, env: &EnvId, on: bool, cx: &mut Context<Self>) {
        if let Some(e) = self.env_mut(env) {
            e.suggests = Some(on);
            cx.notify();
        }
    }

    fn set_suggests(&mut self, env: &EnvId, on: bool, cx: &mut Context<Self>) {
        let provider = HARNESS;
        let ask = |e: &crate::env::Env| e.dispatch(Request::SetPromptSuggestions { provider, on });
        let Some(rx) = self.env(env).and_then(ask) else {
            return;
        };
        self.put_suggests(env, on, cx);
        let env = env.clone();
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| {
                if !matches!(reply, Some(Ok(_))) {
                    app.put_suggests(&env, !on, cx);
                    app.on_reply(reply, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// For Settings: the switch of each machine that said how it stands, with its name when there
    /// are several.
    pub(crate) fn suggest_switches(&self, cx: &mut Context<Self>) -> Vec<(String, Switch)> {
        let several = self.envs.len() > 1;
        let one = |e: &crate::env::Env| {
            let on = e.suggests?;
            let title = match several {
                true => format!("Suggest the next prompt on {}", e.cfg.name),
                false => "Suggest the next prompt".to_owned(),
            };
            let env = e.cfg.id.clone();
            let switch = Switch::new(SharedString::from(format!("suggest-{env}")))
                .checked(on)
                .disabled(!e.connected())
                .on_click(
                    cx.listener(move |app, on: &bool, _, cx| app.set_suggests(&env, *on, cx)),
                );
            Some((title, switch))
        };
        self.envs.iter().filter_map(one).collect()
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{EphemeralEvent, Event, QueuedPrompt, TurnId};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::{BunshnApp, MessageTo, PermissionMode, Request, ThreadId, ThreadStatus};
    use crate::{goal::tests as goals, net::NetEvent};

    const TEXT: &str = "Add a test for a budget of zero";

    fn t1() -> ThreadId {
        ThreadId("t1".into())
    }

    fn hear(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, event: NetEvent) {
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.apply(env, event, window, cx);
        });
        cx.run_until_parked();
    }

    fn suggest(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
        let (thread_id, text) = (t1(), TEXT.to_owned());
        let e = EphemeralEvent::PromptSuggested { thread_id, text };
        hear(app, cx, NetEvent::Ephemeral(e));
    }

    /// It is drawn, and the app says the same.
    fn shown(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> bool {
        app.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let says = app.read_with(cx, |app, cx| app.suggestion(cx).is_some());
        assert_eq!(cx.debug_bounds("suggestion").is_some(), says);
        says
    }

    fn typed(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> String {
        app.read_with(cx, |app, cx| app.input.read(cx).value().to_string())
    }

    /// The app with the idle thread t1 open and its message box in focus.
    fn open(
        cx: &mut TestAppContext,
    ) -> (
        Entity<BunshnApp>,
        async_channel::Receiver<crate::net::Cmd>,
        &mut VisualTestContext,
    ) {
        let (app, sent, cx) = goals::app(cx);
        app.update_in(cx, |app, window, cx| {
            app.write_to(MessageTo::Thread(t1()), window, cx);
            app.input.update(cx, |i, cx| i.focus(window, cx));
        });
        cx.run_until_parked();
        (app, sent, cx)
    }

    #[gpui_kit::test]
    fn tab_puts_the_suggestion_in_and_nothing_sends_it(cx: &mut TestAppContext) {
        let (app, sent, cx) = open(cx);
        assert!(!shown(&app, cx));
        suggest(&app, cx);
        assert!(shown(&app, cx));
        assert_eq!(typed(&app, cx), "", "grey, not text");
        // Enter does not send what is only suggested.
        app.update_in(cx, |app, window, cx| app.enter(window, cx));
        cx.run_until_parked();
        assert_eq!(typed(&app, cx), "");
        assert!(shown(&app, cx));
        cx.simulate_keystrokes("tab");
        assert_eq!(typed(&app, cx), TEXT);
        assert!(!shown(&app, cx));
        while let Ok(c) = sent.try_recv() {
            let sends = matches!(
                c.req,
                Request::SendPrompt { .. } | Request::QueuePrompt { .. }
            );
            assert!(!sends, "{:?}", c.req);
            std::mem::forget(c.reply);
        }
    }

    #[gpui_kit::test]
    fn typing_or_esc_ends_the_suggestion(cx: &mut TestAppContext) {
        let (app, _sent, cx) = open(cx);
        suggest(&app, cx);
        cx.simulate_keystrokes("escape");
        assert!(!shown(&app, cx));

        suggest(&app, cx);
        assert!(shown(&app, cx));
        cx.simulate_input("x");
        assert!(!shown(&app, cx));
        assert_eq!(typed(&app, cx), "x");
        // Not over text, and not again for this reply.
        cx.simulate_keystrokes("backspace");
        assert_eq!(typed(&app, cx), "");
        assert!(!shown(&app, cx));

        suggest(&app, cx);
        let (thread_id, turn_id) = (t1(), TurnId("next".into()));
        let begun = Event::TurnStarted { thread_id, turn_id };
        hear(&app, cx, NetEvent::Event(begun));
        assert!(!shown(&app, cx));
    }

    #[gpui_kit::test]
    fn a_suggestion_waits_for_an_empty_box_and_an_idle_thread(cx: &mut TestAppContext) {
        let (app, _sent, cx) = open(cx);
        suggest(&app, cx);
        type Change = fn(&mut BunshnApp, bool);
        let changes: [(&str, Change); 5] = [
            ("it works", |app, on| {
                app.threads[0].status = match on {
                    true => ThreadStatus::Working,
                    false => ThreadStatus::Idle,
                }
            }),
            ("Plan mode", |app, on| {
                app.threads[0].permission_mode = match on {
                    true => PermissionMode::Plan,
                    false => PermissionMode::Default,
                }
            }),
            ("a side chat", |app, on| {
                app.threads[0].origin = on.then_some(bunshn_protocol::ThreadOrigin::Side)
            }),
            ("a queue", |app, on| {
                let (thread_id, text) = (t1(), "next".to_owned());
                let p = QueuedPrompt {
                    thread_id,
                    id: 1,
                    text,
                    user: true,
                };
                app.queued
                    .insert(t1(), if on { vec![p] } else { Vec::new() });
            }),
            ("another box", |app, on| {
                let id = if on { "t2" } else { "t1" };
                app.unsent.to = Some(MessageTo::Thread(ThreadId(id.into())));
            }),
        ];
        for (what, change) in changes {
            assert!(shown(&app, cx), "before {what}");
            app.update(cx, |app, _| change(app, true));
            assert!(!shown(&app, cx), "{what}");
            app.update(cx, |app, _| change(app, false));
        }
        assert!(shown(&app, cx));

        // One that comes when the thread works again is about an older reply.
        app.update(cx, |app, _| {
            app.flow.suggested.clear();
            app.threads[0].status = ThreadStatus::Working;
        });
        suggest(&app, cx);
        app.update(cx, |app, _| app.threads[0].status = ThreadStatus::Idle);
        assert!(!shown(&app, cx));
    }
}
