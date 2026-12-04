//! Automations tab and the agent-tools controls of the Context tab.
//!
//! Automations are prompts the server sends on a schedule or when a thread's turn ends; agents
//! create them through the Bunshn MCP tools and the user through the form here. The thread's
//! agent access level and auto-continue switch also live here.

use bunshn_protocol::{
    AgentAccess, Automation, AutomationTarget, Request, Response, Thread, ThreadId, Trigger,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::panel::{section, toolbar};
use crate::sidebar::icon;
use crate::theme::palette;

/// The new-automation form.
pub(crate) struct AutoForm {
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    /// Minutes for "Every", HH:MM for "Daily".
    when: Entity<InputState>,
    kind: Kind,
    target: Target,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Every,
    Daily,
    TurnEnded,
    NeedsApproval,
}

impl Kind {
    const ALL: [Kind; 4] = [
        Kind::Every,
        Kind::Daily,
        Kind::TurnEnded,
        Kind::NeedsApproval,
    ];

    fn label(self) -> &'static str {
        match self {
            Kind::Every => "Every N minutes",
            Kind::Daily => "Daily at",
            Kind::TurnEnded => "When a child finishes a turn",
            Kind::NeedsApproval => "When a child needs approval",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    This,
    NewChild,
    NewThread,
}

impl Target {
    const ALL: [Target; 3] = [Target::This, Target::NewChild, Target::NewThread];

    fn label(self) -> &'static str {
        match self {
            Target::This => "To this thread",
            Target::NewChild => "To a new child each run",
            Target::NewThread => "To a new thread each run",
        }
    }
}

pub(crate) fn access_label(a: AgentAccess) -> &'static str {
    match a {
        AgentAccess::Off => "Off",
        AgentAccess::Tree => "Its own children",
        AgentAccess::Project => "Threads in this project",
        AgentAccess::All => "All threads",
    }
}

fn trigger_text(t: &Trigger, title_of: impl Fn(&ThreadId) -> String) -> String {
    match t {
        Trigger::Every { minutes } if minutes % 60 == 0 => match minutes / 60 {
            1 => "Every hour".into(),
            h => format!("Every {h} hours"),
        },
        Trigger::Every { minutes } => format!("Every {minutes} min"),
        Trigger::Daily { minute, days } => {
            let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            let on = if *days == 0 || *days == 0x7f {
                "Daily".to_owned()
            } else {
                (0..7)
                    .filter(|d| days & (1 << d) != 0)
                    .map(|d| names[d])
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!("{on} at {:02}:{:02}", minute / 60, minute % 60)
        }
        Trigger::TurnEnded {
            source,
            children,
            ok,
        } => format!(
            "When {}{} {}",
            title_of(source),
            if *children { " or a child" } else { "" },
            match ok {
                Some(true) => "finishes a turn",
                Some(false) => "fails a turn",
                None => "ends a turn",
            }
        ),
        Trigger::NeedsApproval { source, children } => format!(
            "When {}{} needs approval",
            title_of(source),
            if *children { " or a child" } else { "" }
        ),
    }
}

impl BunshnApp {
    fn title_of(&self, id: &ThreadId) -> String {
        self.threads.iter().find(|t| &t.id == id).map_or_else(
            || "a deleted thread".into(),
            |t| format!("\u{201c}{}\u{201d}", t.title),
        )
    }

    pub(crate) fn apply_automation(&mut self, a: Automation) {
        match self.automations.iter_mut().find(|x| x.id == a.id) {
            Some(x) => *x = a,
            None => self.automations.push(a),
        }
    }

    fn save_auto(&mut self, a: Automation, cx: &mut Context<Self>) {
        self.request(Request::SaveAutomation(Box::new(a)), cx, |app, r, cx| {
            if let Some(Err(e)) = r {
                app.error = Some(e);
            }
            cx.notify();
        });
    }

    /// Context tab: what the thread's agent may do through the Bunshn tools.
    pub(crate) fn render_agent_tools(&self, t: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let is_default = self
            .projects
            .iter()
            .any(|p| p.id == t.project_id && p.default_thread_id == t.id);
        let current = t
            .agent_access
            .unwrap_or_else(|| AgentAccess::default_for(is_default));
        let app = cx.entity();
        let tid = t.id.clone();
        let access = Button::new("agent-access")
            .small()
            .outline()
            .icon(icon("bot"))
            .label(format!(
                "{}{}",
                access_label(current),
                if t.agent_access.is_none() {
                    " (default)"
                } else {
                    ""
                }
            ))
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.min_w(px(220.));
                for a in [
                    AgentAccess::Off,
                    AgentAccess::Tree,
                    AgentAccess::Project,
                    AgentAccess::All,
                ] {
                    let (app, tid) = (app.clone(), tid.clone());
                    menu = menu.item(
                        PopupMenuItem::new(access_label(a))
                            .checked(a == current)
                            .on_click(move |_, _, cx| {
                                app.update(cx, |app, cx| {
                                    let req = Request::SetAgentAccess {
                                        thread_id: tid.clone(),
                                        access: Some(a),
                                    };
                                    app.request(req, cx, |_, _, _| {});
                                });
                            }),
                    );
                }
                menu
            });
        let tid = t.id.clone();
        let auto = Switch::new("auto-continue")
            .checked(t.auto_continue)
            .small()
            .label("Continue when a child finishes")
            .on_click(cx.listener(move |app, on: &bool, _, cx| {
                let req = Request::SetAutoContinue {
                    thread_id: tid.clone(),
                    on: *on,
                };
                app.request(req, cx, |_, _, _| {});
            }));
        section(
            &pal,
            "Agent tools",
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(8.))
                .child(access)
                .child(auto)
                .child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(
                            "What this thread's agent may reach with the Bunshn tools: spawn, \
                             message, wait on and read threads, and create automations.",
                        ),
                )
                .into_any_element(),
        )
        .into_any_element()
    }

    fn open_auto_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_form = Some(AutoForm {
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Name")),
            prompt: cx.new(|cx| {
                TextareaState::new(window, cx).auto_grow(6, 20).placeholder(
                    "Prompt ({title}, {result}, {thread_id} come from the thread that fired it)",
                )
            }),
            when: cx.new(|cx| InputState::new(window, cx).placeholder("60")),
            kind: Kind::Every,
            target: Target::This,
            error: None,
        });
        cx.notify();
    }

    fn submit_auto_form(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.selected_thread().cloned() else {
            return;
        };
        let Some(f) = self.auto_form.as_mut() else {
            return;
        };
        let name = f.name.read(cx).value().trim().to_owned();
        let prompt = f.prompt.read(cx).value().trim().to_owned();
        let when = f.when.read(cx).value().trim().to_owned();
        let trigger = match f.kind {
            Kind::Every => match when.parse::<u32>() {
                Ok(m) if m >= 5 => Ok(Trigger::Every { minutes: m }),
                _ => Err("Minutes must be a number, at least 5."),
            },
            Kind::Daily => when
                .split_once(':')
                .and_then(|(h, m)| Some((h.parse::<u16>().ok()?, m.parse::<u16>().ok()?)))
                .filter(|(h, m)| *h < 24 && *m < 60)
                .map(|(h, m)| Trigger::Daily {
                    minute: h * 60 + m,
                    days: 0,
                })
                .ok_or("Time must be HH:MM."),
            Kind::TurnEnded => Ok(Trigger::TurnEnded {
                source: t.id.clone(),
                children: true,
                ok: None,
            }),
            Kind::NeedsApproval => Ok(Trigger::NeedsApproval {
                source: t.id.clone(),
                children: true,
            }),
        };
        let trigger = match trigger {
            Ok(tr) if !name.is_empty() && !prompt.is_empty() => tr,
            Ok(_) => {
                f.error = Some("Give it a name and a prompt.".into());
                return cx.notify();
            }
            Err(e) => {
                f.error = Some(e.into());
                return cx.notify();
            }
        };
        let target = match f.target {
            Target::This => AutomationTarget::Thread(t.id.clone()),
            Target::NewChild => AutomationTarget::NewChild(t.id.clone()),
            Target::NewThread => AutomationTarget::NewThread,
        };
        let a = Automation {
            id: String::new(),
            project_id: t.project_id.clone(),
            name,
            prompt,
            trigger,
            target,
            enabled: true,
            created_by: None,
            last_run: None,
            next_run: None,
            last_error: None,
        };
        self.request(Request::SaveAutomation(Box::new(a)), cx, |app, r, cx| {
            match r {
                Some(Ok(Response::Automation(a))) => {
                    app.apply_automation(a);
                    app.auto_form = None;
                }
                Some(Err(e)) => {
                    if let Some(f) = app.auto_form.as_mut() {
                        f.error = Some(e);
                    }
                }
                _ => {}
            }
            cx.notify();
        });
    }

    fn render_auto_form(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.auto_form.as_ref()?;
        let pal = palette(cx);
        let kind = f.kind;
        let target = f.target;
        let kind_menu = Button::new("auto-kind")
            .small()
            .outline()
            .label(kind.label())
            .dropdown_menu({
                let app = cx.entity();
                move |mut menu, _, _| {
                    for k in Kind::ALL {
                        let app = app.clone();
                        menu =
                            menu.item(PopupMenuItem::new(k.label()).checked(k == kind).on_click(
                                move |_, _, cx| {
                                    app.update(cx, |app, cx| {
                                        if let Some(f) = app.auto_form.as_mut() {
                                            f.kind = k;
                                        }
                                        cx.notify();
                                    });
                                },
                            ));
                    }
                    menu
                }
            });
        let target_menu = Button::new("auto-target")
            .small()
            .outline()
            .label(target.label())
            .dropdown_menu({
                let app = cx.entity();
                move |mut menu, _, _| {
                    for t in Target::ALL {
                        let app = app.clone();
                        menu =
                            menu.item(PopupMenuItem::new(t.label()).checked(t == target).on_click(
                                move |_, _, cx| {
                                    app.update(cx, |app, cx| {
                                        if let Some(f) = app.auto_form.as_mut() {
                                            f.target = t;
                                        }
                                        cx.notify();
                                    });
                                },
                            ));
                    }
                    menu
                }
            });
        let needs_when = matches!(kind, Kind::Every | Kind::Daily);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p_3()
                .border_b_1()
                .border_color(pal.border)
                .child(Input::new(&f.name).small())
                .child(Textarea::new(&f.prompt))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(kind_menu)
                        .when(needs_when, |d| {
                            d.child(div().w(px(80.)).child(Input::new(&f.when).small()))
                        })
                        .child(target_menu),
                )
                .when_some(f.error.clone(), |d, e| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.error_fg)
                            .child(e),
                    )
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(6.))
                        .child(
                            Button::new("auto-cancel")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.auto_form = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("auto-save")
                                .small()
                                .primary()
                                .label("Create")
                                .on_click(cx.listener(|app, _, _, cx| app.submit_auto_form(cx))),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The Automations tab: the project's automations, newest last, and the form.
    pub(crate) fn render_automations(&self, t: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let now = chrono::Local::now();
        let list: Vec<&Automation> = self
            .automations
            .iter()
            .filter(|a| a.project_id == t.project_id)
            .collect();
        let target_text = |a: &Automation| match &a.target {
            AutomationTarget::Thread(id) => format!("Prompts {}", self.title_of(id)),
            AutomationTarget::NewChild(id) => format!("Starts a child of {}", self.title_of(id)),
            AutomationTarget::NewThread => "Starts a new thread".into(),
        };
        let form = self.render_auto_form(cx);
        let rows = list.iter().enumerate().map(|(i, a)| {
            let when = [
                a.next_run
                    .map(|n| format!("Next {}", crate::timeline::clock_time(n, now))),
                a.last_run
                    .map(|n| format!("Last {}", crate::timeline::clock_time(n, now))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let (on, run, del) = ((*a).clone(), a.id.clone(), a.id.clone());
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px_3()
                .py(px(10.))
                .border_b_1()
                .border_color(pal.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            icon(match a.trigger {
                                Trigger::Every { .. } | Trigger::Daily { .. } => "clock",
                                _ => "zap",
                            })
                            .text_color(pal.muted_fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(crate::theme::text::MD))
                                .font_weight(FontWeight::MEDIUM)
                                .child(a.name.clone()),
                        )
                        .when(a.created_by.is_some(), |d| {
                            d.child(icon("bot").xsmall().text_color(pal.muted_fg))
                        })
                        .child(
                            Button::new(("auto-run", i))
                                .xsmall()
                                .ghost()
                                .icon(icon("play"))
                                .tooltip("Run now")
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    let req = Request::RunAutomation { id: run.clone() };
                                    app.request(req, cx, |_, _, _| {});
                                })),
                        )
                        .child(
                            Button::new(("auto-del", i))
                                .xsmall()
                                .ghost()
                                .icon(icon("trash"))
                                .tooltip("Delete")
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    let req = Request::DeleteAutomation { id: del.clone() };
                                    app.request(req, cx, |_, _, _| {});
                                })),
                        )
                        .child(
                            Switch::new(("auto-on", i))
                                .small()
                                .checked(a.enabled)
                                .on_click(cx.listener(move |app, v: &bool, _, cx| {
                                    let mut a = on.clone();
                                    a.enabled = *v;
                                    app.save_auto(a, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!(
                            "{} · {}",
                            trigger_text(&a.trigger, |id| self.title_of(id)),
                            target_text(a)
                        )),
                )
                .child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .line_clamp(2)
                        .child(a.prompt.clone()),
                )
                .when(!when.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::XS))
                            .text_color(pal.muted_fg)
                            .child(when),
                    )
                })
                .when_some(a.last_error.clone(), |d, e| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.error_fg)
                            .child(e),
                    )
                })
        });
        let empty = list.is_empty() && self.auto_form.is_none();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                toolbar(&pal)
                    .child(
                        Button::new("auto-new")
                            .small()
                            .ghost()
                            .icon(icon("plus"))
                            .label("New automation")
                            .disabled(self.auto_form.is_some())
                            .on_click(cx.listener(|app, _, window, cx| app.open_auto_form(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(format!("{} in this project", list.len())),
                    ),
            )
            .child(
                div()
                    .id("automations")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(form)
                    .children(rows)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .p_4()
                                .text_size(px(crate::theme::text::MD))
                                .text_color(pal.muted_fg)
                                .child(
                                    "No automations. Create one here, or ask an agent: it can \
                                     schedule prompts and react to its children with the Bunshn tools.",
                                ),
                        )
                    }),
            )
            .into_any_element()
    }
}
