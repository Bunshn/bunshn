//! Composer: textarea, send/stop, model and permission-mode selects.

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::Textarea,
    select::Select,
};
use gpui_kit::*;
use tern_protocol::{PermissionMode, Request, Thread, ThreadStatus};

use crate::TernApp;

pub const MODELS: [&str; 4] = ["Default", "haiku", "sonnet", "opus"];
pub const MODES: [(&str, PermissionMode); 4] = [
    ("Default", PermissionMode::Default),
    ("Accept edits", PermissionMode::AcceptEdits),
    ("Plan", PermissionMode::Plan),
    ("Bypass", PermissionMode::BypassPermissions),
];

pub fn model_label(model: &Option<String>) -> &str {
    model.as_deref().unwrap_or(MODELS[0])
}

pub fn mode_label(mode: PermissionMode) -> &'static str {
    MODES
        .iter()
        .find(|(_, m)| *m == mode)
        .map_or("Default", |(l, _)| l)
}

impl TernApp {
    pub(crate) fn render_composer(&self, thread: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let working = thread.status == ThreadStatus::Working;
        let action = if working {
            Button::new("stop")
                .label("Stop")
                .danger()
                .on_click(cx.listener(|app, _, _, cx| app.interrupt(cx)))
        } else {
            Button::new("send")
                .label("Send")
                .primary()
                .disabled(!self.connected() || thread.status != ThreadStatus::Idle)
                .on_click(cx.listener(|app, _, window, cx| app.send(window, cx)))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Textarea::new(&self.input).disabled(!self.connected())),
                    )
                    .child(action),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Select::new(&self.model_sel)
                            .small()
                            .w(px(120.))
                            .disabled(!self.connected()),
                    )
                    .child(
                        Select::new(&self.mode_sel)
                            .small()
                            .w(px(140.))
                            .disabled(!self.connected()),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn interrupt(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        self.request(Request::Interrupt { thread_id }, cx, |app, reply, cx| {
            if let Some(Err(e)) = reply {
                app.error = Some(e);
                cx.notify();
            }
        });
    }

    pub(crate) fn set_options(
        &mut self,
        model: Option<Option<String>>,
        mode: Option<PermissionMode>,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let req = Request::SetThreadOptions {
            thread_id: thread.id.clone(),
            model: model.unwrap_or_else(|| thread.model.clone()),
            permission_mode: mode.unwrap_or(thread.permission_mode),
        };
        self.request(req, cx, |app, reply, cx| {
            if let Some(Err(e)) = reply {
                app.error = Some(e);
                cx.notify();
            }
        });
    }
}
