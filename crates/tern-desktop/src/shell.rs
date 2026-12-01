//! App shell pieces around the timeline: chat header, details dock and status bar.

use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    status_bar::StatusBar,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::{Thread, ThreadOrigin, ThreadStatus};

use crate::TernApp;
use crate::composer::{mode_label, model_label, provider_label};
use crate::net::Status;
use crate::sidebar::icon;
use crate::theme::{layout, palette};

impl TernApp {
    /// 52px header: thread title (with a breadcrumb for children), project chip, panel toggles.
    pub(crate) fn render_header(
        &self,
        title: String,
        thread: Option<&Thread>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let project = thread
            .and_then(|t| self.projects.iter().find(|p| p.id == t.project_id))
            .or_else(|| {
                self.draft
                    .as_ref()
                    .and_then(|d| self.projects.iter().find(|p| p.id == d.project_id))
            })
            .map(|p| p.name.clone());
        let parent = thread
            .and_then(|t| t.parent_id.as_ref())
            .and_then(|id| self.threads.iter().find(|x| &x.id == id));
        let chip = |glyph: &str, text: String| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(22.))
                .px(px(7.))
                .rounded(px(6.))
                .border_1()
                .border_color(pal.border)
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .child(
                    icon(glyph)
                        .with_size(Size::Size(px(12.)))
                        .text_color(pal.muted_fg),
                )
                .child(text)
        };
        let soon = |id: &'static str, glyph: &str, tip: &'static str| {
            div()
                .id(id)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                })
                .child(Button::new(id).icon(icon(glyph)).ghost().disabled(true))
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_none()
            .h(px(layout::TOPBAR))
            .px_4()
            .border_b_1()
            .border_color(pal.border)
            .text_size(px(14.))
            .when_some(parent, |d, p| {
                d.child(
                    div()
                        .truncate()
                        .max_w(px(160.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.muted_fg)
                        .child(p.title.clone()),
                )
                .child(div().text_color(pal.muted_fg).child("›"))
            })
            .when_some(thread.and_then(|t| t.origin), |d, o| {
                d.child(
                    icon(match o {
                        ThreadOrigin::Fork => "git-fork",
                        ThreadOrigin::Spawn => "split",
                        ThreadOrigin::Agent => "bot",
                    })
                    .with_size(Size::Size(px(14.)))
                    .text_color(pal.foreground),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .when_some(project, |d, p| d.child(chip("folder-git-2", p)))
            .child(div().flex_1())
            .child(soon(
                "toggle-terminal",
                "terminal",
                "Terminal (coming soon)",
            ))
            .child(soon("toggle-diff", "diff", "Diff (coming soon)"))
            .child(
                Button::new("toggle-details")
                    .icon(icon("panel-right"))
                    .ghost()
                    .selected(self.settings.details_open)
                    .tooltip("Toggle details panel")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.settings.details_open = !app.settings.details_open;
                        app.save_settings();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// Right dock: basic thread info until the details panel is built.
    pub(crate) fn render_details(
        &self,
        thread: Option<&Thread>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let kv = |label: &str, value: String, sub: Option<String>| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.muted_fg)
                        .child(label.to_uppercase()),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(value),
                )
                .when_some(sub, |d, s| {
                    d.child(div().text_size(px(12.)).text_color(pal.muted_fg).child(s))
                })
        };
        let body = thread.map(|t| {
            let project = self.projects.iter().find(|p| p.id == t.project_id);
            let status = match t.status {
                ThreadStatus::Idle => "Idle",
                ThreadStatus::Working => "Working",
                ThreadStatus::NeedsYou => "Needs you",
            };
            let mut c = div()
                .flex()
                .flex_col()
                .gap(px(18.))
                .p_4()
                .child(kv(
                    "Provider",
                    provider_label(t.provider).to_owned(),
                    Some(format!(
                        "{} · {}",
                        model_label(&t.model),
                        mode_label(t.permission_mode)
                    )),
                ))
                .child(kv(
                    "Workspace",
                    project.map_or_else(String::new, |p| p.path.clone()),
                    Some("Local environment".to_owned()),
                ))
                .child(kv("Status", status.to_owned(), None));
            if let Some(u) = self.usage.get(&t.id) {
                c = c.child(kv(
                    "Usage",
                    format!(
                        "{} in · {} out",
                        crate::tokens(u.input_tokens),
                        crate::tokens(u.output_tokens)
                    ),
                    Some(format!("${:.4}", u.cost_usd)),
                ));
            }
            c
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(pal.background)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .h(px(layout::TOPBAR))
                    .px_4()
                    .border_b_1()
                    .border_color(pal.border)
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Thread details")
                    .child(div().flex_1())
                    .child(
                        Button::new("close-details")
                            .icon(icon("x"))
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.settings.details_open = false;
                                app.save_settings();
                                cx.notify();
                            })),
                    ),
            )
            .children(body)
            .into_any_element()
    }

    /// 24px status bar: connection state on the left, usage on the right.
    pub(crate) fn render_status_bar(
        &self,
        usage: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let (dot, text) = match (&self.status, &self.error) {
            (Status::Connecting, _) => (pal.warning_fg, "Local · Connecting…".to_owned()),
            (Status::Connected, None) => (pal.success, "Local · Connected".to_owned()),
            (Status::Connected, Some(e)) => (pal.warning_fg, format!("Local · Connected: {e}")),
            (Status::Disconnected(r), _) => (pal.error, format!("Local · Disconnected: {r}")),
        };
        let mut bar = StatusBar::new()
            .h(px(layout::STATUSBAR))
            .py_0()
            .px_3()
            .text_size(px(11.5))
            .bg(pal.sidebar)
            .left(div().size(px(6.)).rounded_full().bg(dot))
            .left(text);
        if let Some(u) = usage {
            bar = bar.right(u);
        }
        bar.into_any_element()
    }
}
