//! The pages of the Settings window (`settings_window.rs`), in four groups: this app, projects
//! and agents, computers, Bunshn. Group 1 is about this device only.

use bunshn_client::turn::Detail;
use bunshn_protocol::{AgentLimits, AgentPriority, ChildEffort, EphemeralEvent, Request, Response};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    radio::{Radio, RadioGroup},
    select::{Select, SelectEvent},
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::env::EnvId;
use crate::keymap::{Cmd, OTHER_ENTER};
use crate::modelpick::PickTarget;
use crate::providers::HARNESSES;
use crate::settings::{
    ChatDetail, ChatWidth, Density, DiagramFont, DictationMode, Group, InboxMode, LineHeight,
    PaletteChoice, Settings, SubThreads, TabLabels, ThemeChoice,
};
use crate::settings_window::SETTINGS;
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette};
use crate::windows::KeepWindow as _;
use crate::{BunshnApp, Choice, choice, opts, windows};

/// First entry of the chat font list: follow the UI font.
const SAME_AS_UI: &str = "Same as UI font";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Appearance,
    Chats,
    Notifications,
    Voice,
    Shortcuts,
    Projects,
    Agents,
    Memory,
    Skills,
    Tools,
    Computers,
    Git,
    Advanced,
    About,
    /// A view of its own, opened from About and updates.
    WhatsNew,
}

/// The list at the left, in the same words and order as on the phone.
const GROUPS: [(&str, &[Page]); 4] = [
    (
        "This app",
        &[
            Page::Appearance,
            Page::Chats,
            Page::Notifications,
            Page::Voice,
            Page::Shortcuts,
        ],
    ),
    (
        "Projects and agents",
        &[
            Page::Projects,
            Page::Agents,
            Page::Memory,
            Page::Skills,
            Page::Tools,
        ],
    ),
    ("Computers", &[Page::Computers, Page::Git, Page::Advanced]),
    ("Bunshn", &[Page::About]),
];

impl Page {
    fn label(self) -> &'static str {
        match self {
            Page::Appearance => "Appearance",
            Page::Chats => "Chats",
            Page::Notifications => "Notifications",
            Page::Voice => "Voice",
            Page::Shortcuts => "Shortcuts",
            Page::Projects => "Projects",
            Page::Agents => "Agents",
            Page::Memory => "Memory",
            Page::Skills => "Skills",
            Page::Tools => "Tools",
            Page::Computers => "Computers",
            Page::Git => "Git & worktrees",
            Page::Advanced => "Advanced",
            Page::About => "About and updates",
            Page::WhatsNew => "What's new",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Page::Appearance => "palette",
            Page::Chats => "message-square",
            Page::Notifications => "bell",
            Page::Voice => "mic",
            Page::Shortcuts => "keyboard",
            Page::Projects => "folder",
            Page::Agents => "plug",
            Page::Memory => "notebook-pen",
            Page::Skills => "sparkles",
            Page::Tools => "wrench",
            Page::Computers => "server",
            Page::Git => "git-branch",
            Page::Advanced => "sliders-horizontal",
            Page::About => "info",
            Page::WhatsNew => "sparkles",
        }
    }
}

/// A key label in a small outlined box.
pub(crate) fn kbd(pal: &Palette, label: &str) -> Div {
    div()
        .h(px(20.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(pal.input)
        .text_size(px(crate::theme::text::XS))
        .text_color(pal.muted_fg)
        .child(label.to_owned())
}

const INBOX_LABELS: [&str; 2] = [
    "Most urgent section only (default)",
    "Every matching section",
];

/// Select entities of the settings screen.
pub struct PrefSelects {
    inbox: Entity<Choice>,
    group: Entity<Choice>,
    code_font: Entity<Choice>,
    syntax_theme: Entity<Choice>,
    ui_font: Entity<Choice>,
    chat_font: Entity<Choice>,
    reply_font: Entity<Choice>,
    dict_mode: Entity<Choice>,
    dict_custom: Entity<gpui_kit::component::input::TextareaState>,
    pub(crate) steering: crate::projects::Steering,
    pub(crate) offered: crate::actions::Offered,
    git_dir: Entity<InputState>,
    git_prefix: Entity<InputState>,
    pub(crate) own_editor: Entity<InputState>,
    /// The server's git settings, once it has answered.
    git: Option<bunshn_protocol::GitSettings>,
    /// The git hosts and who is signed in to each.
    forges: Vec<bunshn_protocol::Forge>,
    /// Asked since the Git page was last opened.
    git_asked: bool,
    /// Agent limits were asked for since the Advanced page was last opened.
    limits_asked: bool,
    /// The same of the Providers page.
    pub(crate) suggests_asked: bool,
    /// The computer the Git page is about.
    git_env: EnvId,
    pub(crate) tools: crate::tools::ToolsPage,
    pub(crate) skills: crate::skills::SkillsPage,
    pub(crate) memory: crate::memory::MemoryPage,
    /// The search of the model pickers on these pages.
    pub(crate) pick: Entity<InputState>,
}

/// A select's confirmed value, if any.
fn confirmed(
    ev: &SelectEvent<gpui_kit::component::select::SearchableVec<crate::composer::Opt>>,
) -> Option<String> {
    match ev {
        SelectEvent::Confirm(Some(v)) => Some(v.to_string()),
        _ => None,
    }
}

impl PrefSelects {
    pub fn new(window: &mut Window, cx: &mut Context<BunshnApp>, app: &BunshnSettings) -> Self {
        let inbox = choice(opts(INBOX_LABELS), window, cx);
        inbox.update(cx, |s, cx| {
            let ix = (app.inbox_mode == InboxMode::Every) as usize;
            s.set_selected_value(&SharedString::from(INBOX_LABELS[ix]), window, cx)
        });
        cx.subscribe_at(&inbox, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                this.settings.inbox_mode = if v.as_ref() == INBOX_LABELS[1] {
                    InboxMode::Every
                } else {
                    InboxMode::Urgent
                };
                this.save_settings();
                cx.notify();
            }
        })
        .detach();

        let group = choice(opts(Group::ALL.map(Group::label)), window, cx);
        group.update(cx, |s, cx| {
            s.set_selected_value(&SharedString::from(app.group.label()), window, cx)
        });
        cx.subscribe_at(
            &group,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev
                    && let Some(g) = Group::ALL.iter().find(|g| g.label() == v.as_ref())
                {
                    this.set_group(*g, window, cx);
                }
            },
        )
        .detach();

        let fonts = theme::code_fonts(cx);
        let code_font = choice(opts(fonts.iter().map(String::as_str)), window, cx);
        code_font.update(cx, |s, cx| {
            let cur = if app.code_font.is_empty() {
                theme::MONO
            } else {
                &app.code_font
            };
            s.set_selected_value(&SharedString::from(cur.to_owned()), window, cx)
        });
        cx.subscribe_at(&code_font, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                this.settings.code_font = if v.as_ref() == theme::MONO {
                    String::new()
                } else {
                    v.to_string()
                };
                this.apply_style(cx);
            }
        })
        .detach();

        let names = std::iter::once(theme::SYNTAX_MATCH)
            .chain(theme::SYNTAX_THEMES.iter().map(|(n, ..)| *n));
        let syntax_theme = choice(opts(names), window, cx);
        syntax_theme.update(cx, |s, cx| {
            let cur = if app.syntax_theme.is_empty() {
                theme::SYNTAX_MATCH
            } else {
                &app.syntax_theme
            };
            s.set_selected_value(&SharedString::from(cur.to_owned()), window, cx)
        });
        cx.subscribe_at(
            &syntax_theme,
            window,
            |this, _, ev: &SelectEvent<_>, _, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev {
                    this.settings.syntax_theme = if v.as_ref() == theme::SYNTAX_MATCH {
                        String::new()
                    } else {
                        v.to_string()
                    };
                    this.apply_style(cx);
                }
            },
        )
        .detach();

        let fonts = theme::ui_fonts(cx);
        let ui_font = choice(opts(fonts.iter().map(String::as_str)), window, cx);
        ui_font.update(cx, |s, cx| {
            let cur = if app.ui_font.is_empty() {
                theme::SANS
            } else {
                &app.ui_font
            };
            s.set_selected_value(&SharedString::from(cur.to_owned()), window, cx)
        });
        cx.subscribe_at(&ui_font, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                this.settings.ui_font = if v.as_ref() == theme::SANS {
                    String::new()
                } else {
                    v.to_string()
                };
                this.apply_style(cx);
            }
        })
        .detach();

        let chat_font = choice(
            opts(std::iter::once(SAME_AS_UI).chain(fonts.iter().map(String::as_str))),
            window,
            cx,
        );
        chat_font.update(cx, |s, cx| {
            let cur = if app.chat_font.is_empty() {
                SAME_AS_UI
            } else {
                &app.chat_font
            };
            s.set_selected_value(&SharedString::from(cur.to_owned()), window, cx)
        });
        cx.subscribe_at(&chat_font, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                this.settings.chat_font = if v.as_ref() == SAME_AS_UI {
                    String::new()
                } else {
                    v.to_string()
                };
                this.apply_style(cx);
            }
        })
        .detach();

        let reply_font = choice(opts(fonts.iter().map(String::as_str)), window, cx);
        reply_font.update(cx, |s, cx| {
            let cur = if app.reply_font.is_empty() {
                theme::SERIF
            } else {
                &app.reply_font
            };
            s.set_selected_value(&SharedString::from(cur.to_owned()), window, cx)
        });
        cx.subscribe_at(
            &reply_font,
            window,
            |this, _, ev: &SelectEvent<_>, _, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev {
                    this.settings.reply_font = if v.as_ref() == theme::SERIF {
                        String::new()
                    } else {
                        v.to_string()
                    };
                    this.apply_style(cx);
                }
            },
        )
        .detach();

        let d = &app.dictation;
        let dict_mode = choice(
            opts(DictationMode::ALL.map(DictationMode::label)),
            window,
            cx,
        );
        dict_mode.update(cx, |s, cx| {
            s.set_selected_value(&SharedString::from(d.mode.label()), window, cx)
        });
        cx.subscribe_at(&dict_mode, window, |this, _, ev, _, cx| {
            if let Some(v) = confirmed(ev)
                && let Some(m) = DictationMode::ALL.into_iter().find(|m| m.label() == v)
            {
                this.settings.dictation.mode = m;
                this.save_settings();
                cx.notify();
            }
        })
        .detach();
        let dict_custom = cx.new(|cx| {
            let mut s = gpui_kit::component::input::TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("e.g. Rewrite as a git commit message in the imperative mood.");
            s.set_value(d.custom.clone(), window, cx);
            s
        });
        cx.subscribe_at(
            &dict_custom,
            window,
            |this, s, ev: &gpui_kit::component::input::InputEvent, _, cx| {
                if let gpui_kit::component::input::InputEvent::Change = ev {
                    this.settings.dictation.custom = s.read(cx).value().to_string();
                    this.save_settings();
                }
            },
        )
        .detach();
        let steering = crate::projects::Steering::new(window, cx);
        let git_dir = cx.new(|cx| InputState::new(window, cx));
        let git_prefix = cx.new(|cx| InputState::new(window, cx));
        for input in [&git_dir, &git_prefix] {
            cx.subscribe_at(input, window, |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.git_settings_save(window, cx);
                }
            })
            .detach();
        }
        let own_editor = cx.new(|cx| {
            let example = if cfg!(windows) {
                r"C:\Tools\editor.exe {file}:{line}"
            } else {
                "/usr/bin/editor {file}:{line}"
            };
            InputState::new(window, cx)
                .default_value(app.own_editor.clone())
                .placeholder(example)
        });
        cx.subscribe(&own_editor, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.save_own_editor(cx);
            }
        })
        .detach();
        Self {
            inbox,
            group,
            code_font,
            syntax_theme,
            ui_font,
            chat_font,
            reply_font,
            dict_mode,
            dict_custom,
            steering,
            offered: Default::default(),
            git_dir,
            git_prefix,
            own_editor,
            git: None,
            forges: Vec::new(),
            git_asked: false,
            limits_asked: false,
            suggests_asked: false,
            git_env: crate::env::LOCAL.to_owned(),
            tools: Default::default(),
            skills: crate::skills::SkillsPage::new(window, cx),
            memory: crate::memory::MemoryPage::new(window, cx),
            pick: crate::modelpick::search(window, cx),
        }
    }
}

type BunshnSettings = crate::settings::Settings;

pub(crate) fn card(pal: &Palette, rows: Vec<AnyElement>) -> Div {
    let mut d = div()
        .flex()
        .flex_col()
        .rounded(px(10.))
        .border_1()
        .border_color(pal.border)
        .bg(pal.background)
        .overflow_hidden();
    for (i, r) in rows.into_iter().enumerate() {
        d = d.child(
            div()
                .when(i > 0, |d| d.border_t_1().border_color(pal.border))
                .child(r),
        );
    }
    d
}

pub(crate) fn heading(text: &str, pal: &Palette) -> Div {
    div()
        .mt(px(22.))
        .mb(px(8.))
        .text_size(px(crate::theme::text::MD))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.foreground)
        .child(text.to_owned())
}

pub(crate) fn row(
    pal: &Palette,
    title: &str,
    desc: Option<&str>,
    control: impl IntoElement,
) -> AnyElement {
    wrapping()
        .min_h(px(46.))
        .px(px(16.))
        .py(px(8.))
        .child(
            label_side()
                .flex()
                .flex_col()
                .gap(px(2.))
                .debug_selector(|| "row-text".into())
                .child(
                    div()
                        .text_size(px(crate::theme::text::MD))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title.to_owned()),
                )
                .when_some(desc, |d, t| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(t.to_owned()),
                    )
                }),
        )
        .child(control_side().child(control))
        .into_any_element()
}

/// The least room a row's label keeps before its control takes a line of its own.
const LABEL_MIN: f32 = 220.;

/// A row of a label and its controls, which breaks between them when they do not fit.
fn wrapping() -> Div {
    div().flex().flex_wrap().items_center().gap_x_4().gap_y_2()
}

/// Takes all the room beside the controls: the large share leaves them their own width.
fn label_side() -> Div {
    div().flex_basis(px(LABEL_MIN)).flex_grow(10_000.).min_w_0()
}

/// As wide as what it holds beside the label, and as wide as the row below it.
fn control_side() -> Div {
    let d = div().flex().flex_wrap().items_center().gap_4();
    d.flex_grow(1.).min_w_0().max_w_full()
}

/// A control of this width beside its label, and as wide as the row below it.
pub(crate) fn sized(w: f32) -> Div {
    div().w(px(w)).min_w_0().flex_grow(1.)
}

fn pick(sel: &Entity<Choice>, w: f32) -> Div {
    sized(w).child(Select::new(sel).small().menu_width(px(w.max(220.))))
}

/// A title strip to drag the window by. At the right of the window it stops short of the caption
/// buttons: on Windows a drag area under them turns their clicks into title-bar clicks (#2).
pub(crate) fn title_strip(rightmost: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .h(px(36.))
        .child(crate::chrome::drag_region(div().flex_1().h_full()))
        .when(rightmost, |d| {
            d.child(div().flex_none().w(px(crate::chrome::reserved_right())))
        })
}

impl BunshnApp {
    /// The Settings window in front, on this page.
    pub(crate) fn open_settings(&mut self, page: Page, cx: &mut Context<Self>) {
        self.with_settings(page, cx, |_, _, _| {});
    }

    /// Text boxes belong to the window that made them: all of Settings' are made anew, for
    /// `window`.
    pub(crate) fn new_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut prefs = PrefSelects::new(window, cx, &self.settings);
        prefs.memory.keep_of_thread(&mut self.prefs.memory);
        self.prefs = prefs;
        self.keys.new_fields(window, cx);
        self.drop_goal_defaults();
        if self.pick.open != Some(PickTarget::View) {
            self.pick.open = None;
        }
    }

    /// Whether the Settings window can close. What was typed in its fields is saved, as when they
    /// lose the focus: they do not when their window goes.
    pub(crate) fn leave_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.leave_note(window, cx) {
            self.page = Page::Memory;
            cx.notify();
            return false;
        }
        self.git_settings_save(window, cx);
        self.save_own_editor(cx);
        self.save_all_goal_defaults(cx);
        self.steering_left(false, cx);
        true
    }

    /// At the end of the app, also one that could not ask first (the system ends the session): what
    /// was typed in Settings reaches its server.
    pub(crate) fn save_settings_at_quit(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = ()> + use<> {
        let mut replies = Vec::new();
        if windows::find(SETTINGS, cx).is_some() {
            self.save_own_editor(cx);
            let git = self.git_settings_typed(cx);
            let mut unsaved = self.unsaved_goal_defaults(cx);
            unsaved.extend(git.map(|req| (self.prefs.git_env.clone(), req)));
            unsaved.extend(self.unsaved_steering(cx));
            unsaved.extend(self.prefs.memory.unsaved(cx));
            for (env, req) in unsaved {
                replies.extend(self.env(&env).and_then(|e| e.dispatch(req)));
            }
        }
        async move {
            for reply in replies {
                reply.recv().await.ok();
            }
        }
    }

    fn save_own_editor(&mut self, cx: &mut Context<Self>) {
        let typed = self.prefs.own_editor.read(cx).value().trim().to_owned();
        if typed != self.settings.own_editor {
            self.settings.own_editor = typed;
            self.save_settings();
            cx.notify();
        }
    }

    pub(crate) fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        // Memory and Skills start at the computer of the open thread, as Tools does by itself.
        if page != self.page {
            match page {
                Page::Memory if !self.prefs.memory.changed(cx) => {
                    self.memory_for(self.current_env().cfg.id.clone())
                }
                Page::Skills => self.prefs.skills.project = None,
                _ => {}
            }
        }
        self.page = page;
        self.prefs.git_asked = false;
        self.prefs.limits_asked = false;
        self.news.close();
        self.prefs.suggests_asked = false;
        self.prefs.tools.asked = false;
        self.prefs.memory.asked = false;
        self.prefs.skills.asked = false;
        match page {
            Page::Computers | Page::About => self.look_at_servers(cx),
            Page::Voice => self.voice_look(cx),
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn set_group(&mut self, g: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.group = g;
        self.save_settings();
        // Each window has a picker for it.
        let pick = move |app: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let label = SharedString::from(app.settings.group.label());
            app.group_sel
                .update(cx, |s, cx| s.set_selected_value(&label, window, cx));
        };
        if !self.to_main(window, cx, pick) {
            pick(self, window, cx);
        }
        if let Some(settings) = windows::find(SETTINGS, cx) {
            self.in_window(settings, cx, |app, window, cx| {
                let label = SharedString::from(app.settings.group.label());
                let group = app.prefs.group.clone();
                group.update(cx, |s, cx| s.set_selected_value(&label, window, cx));
            });
        }
        cx.notify();
    }

    pub(crate) fn apply_font_size(&self, cx: &mut App) {
        gpui_kit::component::Theme::global_mut(cx).font_size = px(self.settings.ui_font_size);
    }

    /// Re-register the themes after a palette or font change, then save.
    fn apply_style(&mut self, cx: &mut Context<Self>) {
        theme::set_style(&self.settings, cx);
        self.apply_font_size(cx);
        self.save_settings();
        cx.notify();
    }

    pub(crate) fn render_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.steering_left(self.page == Page::Projects, cx);
        self.goal_defaults_sync(window, cx);
        let pal = palette(cx);
        // What's new is reached from About and updates.
        let here = match self.page {
            Page::WhatsNew => Page::About,
            page => page,
        };
        let nav_item = |p: Page, cx: &mut Context<Self>| {
            let active = here == p;
            div()
                .id(p.label())
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(30.))
                .px_2()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(crate::theme::text::MD))
                .text_color(if active { pal.foreground } else { pal.muted_fg })
                .when(active, |d| d.bg(pal.accent).font_weight(FontWeight::MEDIUM))
                .when(!active, |d| d.hover(|s| s.bg(pal.accent.opacity(0.5))))
                .child(icon(p.glyph()).with_size(Size::Size(px(crate::theme::glyph::MD))))
                .child(p.label())
                .on_click(cx.listener(move |app, _, _, cx| app.show_page(p, cx)))
        };
        let nav = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(theme::layout::SIDEBAR))
            .h_full()
            .bg(pal.sidebar)
            .border_r_1()
            .border_color(pal.border)
            .text_size(px(crate::theme::text::MD))
            // Below the traffic lights.
            .when(cfg!(target_os = "macos"), |d| d.child(title_strip(false)))
            .child(
                div()
                    .id("settings-nav")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(2.))
                    .p_2()
                    .overflow_y_scroll()
                    .children(GROUPS.iter().enumerate().flat_map(|(i, (group, pages))| {
                        let title = div()
                            .flex_none()
                            .px_2()
                            .pb(px(2.))
                            .when(i > 0, |d| d.mt(px(10.)))
                            .text_size(px(crate::theme::text::XS))
                            .text_color(pal.muted_fg)
                            .child(*group);
                        let items = pages.iter().map(|p| nav_item(*p, cx).flex_none());
                        std::iter::once(title.into_any_element())
                            .chain(items.map(IntoElement::into_any_element))
                            .collect::<Vec<_>>()
                    })),
            )
            .child(
                div()
                    .h(px(36.))
                    .px_3()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(pal.border)
                    .text_size(px(crate::theme::text::XS))
                    .text_color(pal.muted_fg)
                    .child(format!("Bunshn {}", env!("CARGO_PKG_VERSION"))),
            );
        let body = match self.page {
            Page::Appearance => self.page_appearance(&pal, cx),
            Page::Chats => self.page_chats(&pal, cx),
            Page::Notifications => self.page_notifications(&pal, cx),
            Page::Voice => self.page_voice(&pal, cx),
            Page::Shortcuts => self.page_keys(&pal, cx),
            Page::Projects => self.page_projects(&pal, window, cx),
            Page::Agents => self.page_agents(&pal, cx),
            Page::Memory => self.page_memory(&pal, window, cx),
            Page::Skills => self.page_skills(&pal, window, cx),
            Page::Tools => self.page_tools(&pal, window, cx),
            Page::Computers => self.page_computers(&pal, cx),
            Page::Git => self.page_git(&pal, window, cx),
            Page::Advanced => self.page_advanced(&pal, window, cx),
            Page::About => self.page_about(&pal, cx),
            Page::WhatsNew => self.page_whats_new(&pal, cx),
        };
        let reset = (self.page == Page::Shortcuts)
            .then(|| self.render_reset_keys(cx))
            .flatten();
        let memory = (self.page == Page::Memory)
            .then(|| self.memory_switch(cx))
            .flatten();
        let note = self.render_open_note(cx);
        let back = (self.page == Page::WhatsNew).then(|| {
            Button::new("settings-back")
                .icon(icon("arrow-left"))
                .ghost()
                .small()
                .tooltip(Page::About.label())
                .on_click(cx.listener(|app, _, _, cx| app.show_page(Page::About, cx)))
        });
        // One picker for the pages that are about one computer at a time.
        let picker = self.page_picker(&pal, cx);
        let head = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .children(back)
            .child(
                div()
                    .text_size(px(crate::theme::text::XL))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.foreground)
                    .child(self.page.label()),
            )
            .children(picker)
            .child(div().flex_1())
            .children(reset)
            .children(memory);
        div()
            .flex()
            .size_full()
            .child(nav)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(title_strip(note.is_none()))
                    .child(
                        div()
                            .id("settings-scroll")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .w_full()
                                    .max_w(px(720.))
                                    .mx_auto()
                                    .px_4()
                                    .pt(px(4.))
                                    .pb(px(40.))
                                    .child(head)
                                    .child(body),
                            ),
                    ),
            )
            .children(note)
            .into_any_element()
    }

    /// The computer that Memory, Skills or Tools is about; nothing with one computer.
    fn page_picker(&self, pal: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let env = match self.page {
            Page::Memory => &self.prefs.memory.env,
            Page::Skills => &self.prefs.skills.env,
            Page::Tools => &self.prefs.tools.env,
            _ => return None,
        };
        let e = self.env(env).filter(|_| self.envs.len() > 1)?;
        let (app, page) = (cx.entity().downgrade(), self.page);
        let button = crate::picker::machine_button(
            app.clone(),
            e.cfg.id.clone(),
            crate::picker::machine_name(&e.cfg),
            false,
            pal.muted_fg,
            move |env, window, cx| {
                app.update(cx, |a, cx| match page {
                    Page::Memory => {
                        if a.leave_note(window, cx) {
                            a.memory_for(env);
                            cx.notify();
                        }
                    }
                    Page::Skills => a.skills_for(env, None, cx),
                    _ => a.tools_page_for(env, window, cx),
                })
                .ok();
            },
        );
        Some(button.into_any_element())
    }

    pub(crate) fn switch(
        &self,
        id: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, bool, &mut Window, &mut Context<Self>) + 'static,
    ) -> Switch {
        Switch::new(id)
            .checked(on)
            .on_click(cx.listener(move |app, v: &bool, window, cx| {
                f(app, *v, window, cx);
                app.save_settings();
                cx.notify();
            }))
    }

    fn page_voice(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .child(heading("Reading aloud", pal))
            .child(card(pal, self.aloud_rows(pal, cx)))
            .child(heading("Dictation", pal))
            .child(self.card_dictation(pal, cx))
            .into_any_element()
    }

    fn card_dictation(&self, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let d = &self.settings.dictation;
        let rewrites = d.mode.instruction(&d.custom).is_some();
        let key = crate::keymap::hint(crate::keymap::Cmd::Dictate, cx).unwrap_or_default();
        let mut mode_rows = vec![row(
            pal,
            "Tidy dictation",
            Some(d.mode.describe()),
            pick(&self.prefs.dict_mode, 200.),
        )];
        if d.mode == DictationMode::Custom {
            mode_rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(16.))
                    .py(px(10.))
                    .child(
                        div()
                            .text_size(px(crate::theme::text::MD))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Instruction"),
                    )
                    .child(gpui_kit::component::input::Textarea::new(
                        &self.prefs.dict_custom,
                    ))
                    .into_any_element(),
            );
        }
        // The download size matters only until the model is on disk.
        let download = (!crate::dictate::model_ready(&self.data_dir)).then(|| {
            format!(
                "{} MB, downloaded on first use",
                bunshn_dictate::MODEL_BYTES >> 20
            )
        });
        let mono = div()
            .font_family(theme::mono())
            .text_size(px(crate::theme::text::SM))
            .text_color(pal.muted_fg)
            .child("Parakeet TDT 0.6B v3");
        let mut rows = vec![row(pal, "Dictate", None, kbd(pal, &key))];
        rows.extend(mode_rows);
        if rewrites {
            rows.push(row(
                pal,
                "Rewrite with",
                None,
                self.render_settings_pick(PickTarget::Dictation, 300., cx),
            ));
        }
        rows.push(row(pal, "Speech model", download.as_deref(), mono));
        card(pal, rows)
    }

    fn page_computers(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let mono = |t: String| {
            div()
                .max_w(px(320.))
                .truncate()
                .font_family(theme::mono())
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t)
        };
        let rows: Vec<AnyElement> = self
            .envs
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let (dot, state) = match &e.status {
                    // The green dot says connected; the version is on Advanced.
                    crate::net::Status::Connected => (pal.success, None),
                    crate::net::Status::Connecting => {
                        (pal.warning_fg, Some(e.cfg.kind.connecting().to_owned()))
                    }
                    crate::net::Status::Disconnected(r) => (pal.error, Some(r.clone())),
                };
                let detail = match &e.cfg.kind {
                    crate::env::Kind::Quic { cert_sha256, .. } => format!(
                        "{} · cert {}",
                        e.cfg.describe(),
                        crate::env::short_fingerprint(cert_sha256)
                    ),
                    _ => e.cfg.describe(),
                };
                let update = self.server_update_line(&e.cfg.id, i, pal, cx);
                let (id, named) = (e.cfg.id.clone(), e.cfg.id.clone());
                let action = div().flex().when(id != crate::env::LOCAL, |d| {
                    d.child(
                        Button::new(("env-name", i))
                            .icon(icon("pencil"))
                            .ghost()
                            .small()
                            .tooltip("Rename computer")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                let what = crate::menus::Renamed::Environment(named.clone());
                                app.open_rename(what, window, cx)
                            })),
                    )
                    .child(
                        Button::new(("env-rm", i))
                            .icon(icon("trash"))
                            .ghost()
                            .small()
                            .tooltip("Remove computer")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.confirm_remove_environment(id.clone(), window, cx)
                            })),
                    )
                });
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px_4()
                    .py(px(10.))
                    .child(
                        icon(e.cfg.icon())
                            .with_size(Size::Size(px(crate::theme::glyph::MD)))
                            .text_color(pal.muted_fg),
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
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(div().size(px(7.)).rounded_full().bg(dot))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(e.cfg.name.clone()),
                                    ),
                            )
                            .child(mono(detail).max_w_full())
                            .when_some(state, |d, state| {
                                d.child(
                                    div()
                                        .text_size(px(crate::theme::text::SM))
                                        .text_color(pal.muted_fg)
                                        .truncate()
                                        .child(state),
                                )
                            })
                            .children(update),
                    )
                    .child(action)
                    .into_any_element()
            })
            .collect();
        let pairing = bunshn_client::load_pairing(&self.data_dir).ok();
        let local = vec![
            row(
                pal,
                "Server address",
                None,
                mono(
                    pairing
                        .as_ref()
                        .map_or("unknown".into(), |p| p.addr.to_string()),
                ),
            ),
            row(
                pal,
                "Certificate",
                None,
                mono(pairing.as_ref().map_or("unknown".into(), |p| {
                    crate::env::short_fingerprint(&p.cert_sha256)
                })),
            ),
            row(
                pal,
                "Allow other devices",
                self.pair_restart()
                    .then_some("Applies when Bunshn next starts"),
                self.switch(
                    "set-listen-public",
                    self.settings.listen_public,
                    cx,
                    |a, v, _, cx| {
                        a.settings.listen_public = v;
                        crate::net::set_listen_public(v);
                        a.hide_pair_code(cx);
                    },
                ),
            ),
        ];
        let mut local = local;
        local.extend(self.pair_phone_rows(pal, cx));
        let devices = self.device_rows(pal, cx);
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .mt(px(22.))
                    .mb(px(8.))
                    .child(div().flex_1())
                    .child(
                        Button::new("env-add")
                            .icon(icon("plus"))
                            .label("Add computer")
                            .small()
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.open_add_env(window, cx);
                            })),
                    ),
            )
            .child(card(pal, rows))
            .child(heading("Share this computer", pal))
            .child(card(pal, local))
            .when(!devices.is_empty(), |d| {
                d.child(heading("Paired devices", pal))
                    .child(card(pal, devices))
            })
            .into_any_element()
    }

    /// Ask `env` for its agent limits, or to change them.
    fn agent_limits_ask(
        &self,
        env: &EnvId,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = env.clone();
        let done = move |app: &mut Self, reply, window: &mut Window, cx: &mut Context<Self>| {
            use gpui_kit::component::notification::Notification;
            match reply {
                Some(Ok(Response::AgentLimits(limits))) => {
                    app.agent_limits.insert(id, limits);
                    cx.notify();
                }
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                _ => {}
            }
        };
        self.request_to(env, req, window, cx, done);
    }

    /// The limits on agents, for each connected computer whose server has them.
    fn agent_cards(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let known: Vec<_> = self
            .envs
            .iter()
            .filter(|e| e.connected())
            .filter_map(|e| Some((e, *self.agent_limits.get(&e.cfg.id)?)))
            .map(|(e, limits)| (e.cfg.id.clone(), e.cfg.name.clone(), limits))
            .collect();
        // Another desktop may have changed them.
        if !std::mem::replace(&mut self.prefs.limits_asked, true) {
            for (env, ..) in &known {
                self.agent_limits_ask(env, Request::GetAgentLimits, window, cx);
            }
        }
        let many = self.envs.len() > 1;
        known
            .into_iter()
            .enumerate()
            .map(|(i, (env, name, limits))| {
                let title = match many {
                    true => format!("Agents on {name}"),
                    false => "Agents".to_owned(),
                };
                let rows = self.agent_rows(pal, i, &env, limits, cx);
                div()
                    .child(heading(&title, pal))
                    .child(card(pal, rows))
                    .into_any_element()
            })
            .collect()
    }

    fn agent_rows(
        &self,
        pal: &Palette,
        card: usize,
        env: &EnvId,
        limits: AgentLimits,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let change = |sub_thread_minutes, other_minutes, warm, priority| Request::SetAgentLimits {
            sub_thread_minutes,
            other_minutes,
            warm,
            priority,
        };
        let radios = |id: &'static str,
                      labels: &[&'static str],
                      selected: Option<usize>,
                      request: Box<dyn Fn(usize) -> Request>| {
            let env = env.clone();
            labels
                .iter()
                .enumerate()
                .fold(RadioGroup::horizontal((id, card)), |g, (i, l)| {
                    g.child(Radio::new((id, card * 16 + i)).label(*l))
                })
                .selected_index(selected)
                .on_click(cx.listener(move |app, ix: &usize, window, cx| {
                    app.agent_limits_ask(&env, request(*ix), window, cx);
                }))
        };
        let at = |all: &[u32], value| all.iter().position(|v| *v == value);
        const SUB: [u32; 4] = [1, 5, 15, 30];
        const OTHER: [u32; 4] = [5, 15, 30, 60];
        const WARM: [u32; 5] = [0, 2, 4, 8, 16];
        const PRIORITY: [AgentPriority; 3] = [
            AgentPriority::Normal,
            AgentPriority::BelowNormal,
            AgentPriority::Low,
        ];
        let sub = radios(
            "sub-idle",
            &["1 min", "5 min", "15 min", "30 min"],
            at(&SUB, limits.sub_thread_minutes),
            Box::new(move |i| change(Some(SUB[i]), None, None, None)),
        );
        let other = radios(
            "other-idle",
            &["5 min", "15 min", "30 min", "60 min"],
            at(&OTHER, limits.other_minutes),
            Box::new(move |i| change(None, Some(OTHER[i]), None, None)),
        );
        let warm = radios(
            "warm",
            &["0", "2", "4", "8", "16"],
            at(&WARM, limits.warm),
            Box::new(move |i| change(None, None, Some(WARM[i]), None)),
        );
        let priority = radios(
            "priority",
            &["Normal", "Below normal", "Low"],
            PRIORITY.iter().position(|p| *p == limits.priority),
            Box::new(move |i| change(None, None, None, Some(PRIORITY[i]))),
        );
        vec![
            row(pal, "End idle sub-thread agents after", None, sub),
            row(pal, "End other idle agents after", None, other),
            row(pal, "Idle agents kept warm", None, warm),
            row(
                pal,
                "Agent CPU priority",
                Some(
                    "Agents and what they start themselves. Commands they run through Bunshn stay \
                     at normal. Applies to agents started after the change",
                ),
                priority,
            ),
        ]
    }

    fn page_advanced(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows = Vec::new();
        for (i, (title, switch)) in self.always_switches(cx).into_iter().enumerate() {
            let what = "Threads that a usage limit stopped, when it resets within a day";
            rows.push(row(pal, &title, (i == 0).then_some(what), switch));
        }
        let goals = self.goal_defaults(pal).into_iter().enumerate();
        rows.extend(goals.map(|(i, (title, fields))| {
            let what = "Whichever comes first. Tokens count where the harness gives no price";
            row(pal, &title, (i == 0).then_some(what), fields)
        }));
        let agents = self.agent_cards(pal, window, cx);
        div()
            .mt(px(22.))
            .child(card(pal, rows))
            .children(agents)
            .into_any_element()
    }

    fn page_about(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let mono = |t: String| {
            div()
                .max_w(px(360.))
                .truncate()
                .font_family(theme::mono())
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t)
        };
        let mut updates = self.update_rows(pal, cx);
        let news = Button::new("about-news")
            .label("Open")
            .small()
            .on_click(cx.listener(|app, _, _, cx| app.open_whats_new(cx)));
        updates.push(row(pal, "What's new", None, news));
        let mut about = vec![
            row(
                pal,
                "Bunshn desktop",
                None,
                mono(env!("CARGO_PKG_VERSION").to_owned()),
            ),
            row(
                pal,
                "Protocol",
                None,
                mono(format!("v{}", bunshn_protocol::PROTOCOL_VERSION)),
            ),
        ];
        for e in &self.envs {
            about.push(row(
                pal,
                &format!("{} server", e.cfg.name),
                None,
                mono(match (&e.version, e.connected()) {
                    (Some(v), true) => v.to_string(),
                    (Some(v), false) => format!("{v} (offline)"),
                    (None, _) => "not connected yet".to_owned(),
                }),
            ));
        }
        let dir = self.data_dir.clone();
        let files = vec![
            row(
                pal,
                "Data directory",
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(mono(crate::palette::short_path(&dir.to_string_lossy())))
                    .child(
                        Button::new("adv-open")
                            .label("Open")
                            .small()
                            .on_click(move |_, _, cx| cx.reveal_path(&dir.join("desktop.json"))),
                    ),
            ),
            row(
                pal,
                "ssh",
                None,
                mono(
                    std::env::var("BUNSHN_SSH_BIN")
                        .unwrap_or_else(|_| "ssh (from PATH)".to_owned()),
                )
                .id("adv-ssh")
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("BUNSHN_SSH_BIN overrides it")
                        .build(window, cx)
                }),
            ),
        ];
        let app = cx.entity();
        let reset = row(
            pal,
            "Reset desktop settings",
            None,
            Button::new("adv-reset")
                .label("Reset…")
                .small()
                .on_click(move |_, window, cx| {
                    let app = app.clone();
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let app = app.clone();
                        alert
                            .title("Reset desktop settings?")
                            .description(
                                "Back to their defaults: appearance and zoom, sidebar and panels, chat and thread list, archiving, notifications, voice, which agents are on and their defaults, your editor, the tray, updates and branch deletion. Computers, projects and their links, shortcuts and \u{201c}Allow other devices\u{201d} are kept.",
                            )
                            .confirm()
                            .ok_text("Reset")
                            .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                            .cancel_text("Cancel")
                            .on_ok(move |_, window, cx| {
                                app.update(cx, |app, cx| app.reset_settings(window, cx));
                                true
                            })
                    });
                }),
        );
        div()
            .child(heading("Updates", pal))
            .child(card(pal, updates))
            .child(heading("About", pal))
            .child(card(pal, about))
            .child(heading("Files", pal))
            .child(card(pal, files))
            .child(div().mt(px(22.)).child(card(pal, vec![reset])))
            .into_any_element()
    }

    fn reset_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.reset();
        self.save_settings();
        crate::theme::apply(self.settings.theme, cx);
        gpui_kit::component::Theme::global_mut(cx).font_size = px(self.settings.ui_font_size);
        crate::theme::set_reduce_motion(self.settings.reduce_motion);
        let g = self.settings.group;
        self.set_group(g, window, cx);
        self.new_fields(window, cx);
        self.sync_selects(window, cx);
        window.push_notification(
            gpui_kit::component::notification::Notification::success("Settings reset"),
            cx,
        );
        cx.notify();
    }

    /// Show the git settings and sign-ins of the computer `env`.
    fn git_page_for(&mut self, env: EnvId, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.git_asked = true;
        if self.prefs.git_env != env {
            self.prefs.git_env.clone_from(&env);
            self.prefs.git = None;
            self.prefs.forges.clear();
            for input in [&self.prefs.git_dir, &self.prefs.git_prefix] {
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
        }
        self.git_settings_ask(Request::GetGitSettings, window, cx);
        self.forges_ask(Request::ListForges, window, cx);
        cx.notify();
    }

    /// Ask the page's computer for its git settings, or to change them.
    fn git_settings_ask(&self, req: Request, window: &mut Window, cx: &mut Context<Self>) {
        let env = self.prefs.git_env.clone();
        let done = {
            let env = env.clone();
            move |app: &mut Self, reply, window: &mut Window, cx: &mut Context<Self>| {
                app.git_settings_got(&env, reply, window, cx);
            }
        };
        self.request_to(&env, req, window, cx, done);
    }

    /// Ask the page's computer for its sign-ins, or to change them.
    fn forges_ask(&self, req: Request, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::notification::Notification;
        let env = self.prefs.git_env.clone();
        let done = {
            let env = env.clone();
            move |app: &mut Self, reply, window: &mut Window, cx: &mut Context<Self>| match reply {
                Some(Ok(Response::Forges(all))) => app.set_forges(&env, all, cx),
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                _ => {}
            }
        };
        self.request_to(&env, req, window, cx, done);
    }

    /// The answer of the computer `env` to a git settings request: show it, or say why it was
    /// refused and put the last known values back.
    fn git_settings_got(
        &mut self,
        env: &EnvId,
        reply: Option<crate::net::Reply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_page = self.prefs.git_env == *env;
        match reply {
            Some(Ok(Response::GitSettings(s))) if on_page => self.prefs.git = Some(s),
            Some(Err(e)) => {
                window.push_notification(
                    gpui_kit::component::notification::Notification::error(e),
                    cx,
                );
            }
            _ => {}
        }
        if !on_page {
            return;
        }
        if let Some(s) = self.prefs.git.clone() {
            self.prefs
                .git_dir
                .update(cx, |i, cx| i.set_value(s.worktree_dir, window, cx));
            self.prefs
                .git_prefix
                .update(cx, |i, cx| i.set_value(s.branch_prefix, window, cx));
        }
        cx.notify();
    }

    /// The sign-ins of the computer `env`; kept when the Git page is about that one.
    pub(crate) fn set_forges(
        &mut self,
        env: &EnvId,
        all: Vec<bunshn_protocol::Forge>,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.git_env == *env {
            self.prefs.forges = all;
            cx.notify();
        }
        self.pull_signed_in(cx);
    }

    /// One row per git host: who is signed in, or one button to sign in.
    fn forge_rows(&self, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.prefs
            .forges
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let control = match &f.user {
                    Some(user) => {
                        let host = f.host.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                icon("check")
                                    .with_size(Size::Size(px(crate::theme::glyph::SM)))
                                    .text_color(pal.success_fg),
                            )
                            .child(
                                div()
                                    .font_family(theme::mono())
                                    .text_size(px(crate::theme::text::SM))
                                    .text_color(pal.muted_fg)
                                    .child(user.clone()),
                            )
                            .child(
                                Button::new(("forge-out", i))
                                    .label("Sign out")
                                    .small()
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        let host = host.clone();
                                        app.forges_ask(Request::ForgeSignOut { host }, window, cx)
                                    })),
                            )
                    }
                    None => {
                        let forge = f.clone();
                        div().child(
                            Button::new(("forge-in", i))
                                .primary()
                                .label("Sign in")
                                .small()
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    let env = app.prefs.git_env.clone();
                                    app.open_forge_sign_in(env, forge.clone(), window, cx)
                                })),
                        )
                    }
                };
                row(pal, crate::forge::name(&f.host), None, control)
            })
            .collect()
    }

    /// Send the values that differ from what the server has.
    fn git_settings_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(req) = self.git_settings_typed(cx) {
            self.git_settings_ask(req, window, cx);
        }
    }

    /// What was typed and is not saved.
    fn git_settings_typed(&self, cx: &App) -> Option<Request> {
        let known = self.prefs.git.as_ref()?;
        let dir = self.prefs.git_dir.read(cx).value().trim().to_owned();
        let prefix = self.prefs.git_prefix.read(cx).value().trim().to_owned();
        let worktree_dir = (dir != known.worktree_dir).then_some(dir);
        let branch_prefix = (prefix != known.branch_prefix).then_some(prefix);
        if worktree_dir.is_none() && branch_prefix.is_none() {
            return None;
        }
        Some(Request::SetGitSettings {
            worktree_dir,
            branch_prefix,
        })
    }

    fn page_git(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.prefs.git_asked {
            let env = self.current_env().cfg.id.clone();
            self.git_page_for(env, window, cx);
        }
        let mono = |t: String| {
            div()
                .font_family(theme::mono())
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t)
        };
        let info = self.prefs.git.as_ref();
        let author = match info.map(|g| g.author.clone()) {
            Some(Some(a)) => mono(a),
            Some(None) => mono("not set".into()),
            None => div(),
        };
        let input = |state: &Entity<InputState>, w: f32| {
            sized(w)
                .font_family(theme::mono())
                .child(Input::new(state).small())
        };
        let forges = self.forge_rows(pal, cx);
        let machine = self
            .env(&self.prefs.git_env)
            .filter(|_| self.envs.len() > 1);
        let machine = machine.map(|e| {
            let app = cx.entity().downgrade();
            crate::picker::machine_button(
                app.clone(),
                e.cfg.id.clone(),
                crate::picker::machine_name(&e.cfg),
                false,
                pal.muted_fg,
                move |env, window, cx| {
                    app.update(cx, |a, cx| a.git_page_for(env, window, cx)).ok();
                },
            )
        });
        div()
            .when_some(machine, |d, m| {
                d.child(card(pal, vec![row(pal, "Computer", None, m)]).mb(px(16.)))
            })
            .child(card(
                pal,
                vec![
                    row(
                        pal,
                        "New worktrees go in",
                        None,
                        input(&self.prefs.git_dir, 460.),
                    ),
                    row(
                        pal,
                        "Branch names start with",
                        None,
                        input(&self.prefs.git_prefix, 140.),
                    ),
                    row(pal, "Author", None, author),
                ],
            ))
            // Hosts come from the projects' remotes: with none, there is nothing to sign in to.
            .when(!forges.is_empty(), |d| {
                d.child(heading("Pull requests", pal))
                    .child(card(pal, forges))
            })
            .into_any_element()
    }

    fn page_chats(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        const WIDTHS: [ChatWidth; 3] = [ChatWidth::Fixed, ChatWidth::Wider, ChatWidth::Full];
        let chat_width = RadioGroup::horizontal("chat-width")
            .child(Radio::new("cw-fixed").label("Fixed"))
            .child(Radio::new("cw-wider").label("Wider"))
            .child(Radio::new("cw-full").label("Full"))
            .selected_index(WIDTHS.iter().position(|w| *w == self.settings.chat_width))
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.chat_width = WIDTHS[*ix];
                app.save_settings();
                cx.notify();
            }));
        let chat_detail = RadioGroup::horizontal("chat-detail")
            .children(ChatDetail::ALL.map(|d| {
                let label = Detail::from(d).label();
                Radio::new(label).label(label)
            }))
            .selected_index(
                ChatDetail::ALL
                    .iter()
                    .position(|d| *d == self.settings.chat_detail),
            )
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.chat_detail = ChatDetail::ALL[*ix];
                app.save_settings();
                cx.notify();
            }));
        let stamps = self.switch(
            "set-stamps",
            self.settings.show_timestamps,
            cx,
            |a, v, _, _| a.settings.show_timestamps = v,
        );
        let enter = RadioGroup::horizontal("set-steer")
            .child(Radio::new("enter-queues").label("Queues it"))
            .child(Radio::new("enter-steers").label("Gives it at once"))
            .selected_index(Some(usize::from(self.settings.steer_by_default)))
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.steer_by_default = *ix == 1;
                app.save_settings();
                cx.notify();
            }));
        let sub_threads = SubThreads::ALL
            .iter()
            .enumerate()
            .fold(RadioGroup::horizontal("sub-threads"), |g, (i, m)| {
                g.child(Radio::new(("sub-threads", i)).label(m.label()))
            })
            .selected_index(
                SubThreads::ALL
                    .iter()
                    .position(|m| *m == self.settings.sub_threads),
            )
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.sub_threads = SubThreads::ALL[*ix];
                app.save_settings();
                cx.notify();
            }));
        let density = RadioGroup::horizontal("density")
            .child(Radio::new("d-compact").label("Compact"))
            .child(Radio::new("d-comfy").label("Comfortable"))
            .selected_index(Some(
                (self.settings.density == Density::Comfortable) as usize,
            ))
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.density = if *ix == 0 {
                    Density::Compact
                } else {
                    Density::Comfortable
                };
                app.save_settings();
                cx.notify();
            }));
        const ARCHIVE_DAYS: [(u32, &str); 4] =
            [(1, "1 day"), (7, "7 days"), (30, "30 days"), (0, "Never")];
        let auto = ARCHIVE_DAYS
            .iter()
            .fold(RadioGroup::horizontal("auto-archive"), |g, (d, l)| {
                g.child(Radio::new(("auto-archive", *d as usize)).label(*l))
            })
            .selected_index(
                ARCHIVE_DAYS
                    .iter()
                    .position(|(d, _)| *d == self.settings.auto_archive_days),
            )
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.auto_archive_days = ARCHIVE_DAYS[*ix].0;
                app.save_settings();
                app.send_auto_archive(None);
                cx.notify();
            }));
        let orchestrator = self.switch(
            "set-global",
            self.settings.global_thread,
            cx,
            |a, v, _, cx| {
                a.settings.global_thread = v;
                a.ensure_orchestrator(cx);
            },
        );
        let delete = self.switch(
            "git-delete-branch",
            self.settings.delete_branch,
            cx,
            |app, on, _, _| app.settings.delete_branch = on,
        );
        let in_a_chat = vec![
            row(
                pal,
                "Agent's work",
                Some(Detail::from(self.settings.chat_detail).about()),
                chat_detail,
            ),
            row(pal, "Chat width", None, chat_width),
            row(pal, "Show timestamps", None, stamps),
        ];
        let sending = vec![row(
            pal,
            "While an agent works, Enter",
            Some(&format!(
                "What it does with your message. {OTHER_ENTER} does the other. Grok is stopped first"
            )),
            enter,
        )];
        let list = vec![
            row(pal, "Group threads", None, pick(&self.prefs.group, 270.)),
            row(
                pal,
                "Sub-threads",
                Some(
                    "Folded lists them only under the open thread; Tabs moves them above the chat",
                ),
                sub_threads,
            ),
            row(
                pal,
                "Density",
                Some("Comfortable adds project, branch and PR under each thread"),
                density,
            ),
            row(
                pal,
                "Inbox: show a thread in",
                Some("A thread whose sub-thread needs you appears once, under Needs you"),
                pick(&self.prefs.inbox, 270.),
            ),
            row(
                pal,
                "Archive settled threads",
                Some("On all computers"),
                auto,
            ),
            row(
                pal,
                "Global orchestrator thread",
                Some(
                    "Pin one thread with no project at the top of the sidebar; its agent manages threads in every project through the Bunshn tools",
                ),
                orchestrator,
            ),
        ];
        let worktrees = vec![row(
            pal,
            "Delete the branch with its worktree",
            None,
            delete,
        )];
        div()
            .child(heading("In a chat", pal))
            .child(card(pal, in_a_chat))
            .child(heading("Sending", pal))
            .child(card(pal, sending))
            .child(heading("Thread list", pal))
            .child(card(pal, list))
            .child(heading("Worktrees", pal))
            .child(card(pal, worktrees))
            .into_any_element()
    }

    fn theme_card(
        &self,
        pal: &Palette,
        id: &'static str,
        c: ThemeChoice,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (latte, mocha) = theme::palettes();
        let sel = self.settings.theme == c;
        let mini = |p: Palette| {
            div()
                .flex_1()
                .h_full()
                .flex()
                .bg(p.background)
                .child(div().w(px(34.)).h_full().bg(p.sidebar))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .p(px(10.))
                        .child(
                            div()
                                .h(px(5.))
                                .w(px(70.))
                                .rounded_full()
                                .bg(p.foreground.opacity(0.6)),
                        )
                        .child(
                            div()
                                .h(px(5.))
                                .w(px(46.))
                                .rounded_full()
                                .bg(p.muted_fg.opacity(0.5)),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .h(px(12.))
                                .rounded(px(6.))
                                .bg(p.card)
                                .border_1()
                                .border_color(p.border)
                                .flex()
                                .items_center()
                                .justify_end()
                                .pr(px(3.))
                                .child(div().size(px(6.)).rounded_full().bg(p.primary)),
                        ),
                )
        };
        let preview = match c {
            ThemeChoice::Latte => div().flex().size_full().child(mini(latte)),
            ThemeChoice::Mocha => div().flex().size_full().child(mini(mocha)),
            // Half light, half dark.
            ThemeChoice::System => div()
                .flex()
                .size_full()
                .child(div().flex_1().overflow_hidden().child(mini(latte)))
                .child(div().flex_1().overflow_hidden().child(mini(mocha))),
        };
        let catppuccin = self.settings.palette == PaletteChoice::Catppuccin;
        let label = match (c, catppuccin) {
            (ThemeChoice::Latte, true) => "Catppuccin Latte",
            (ThemeChoice::Mocha, true) => "Catppuccin Mocha",
            (ThemeChoice::Latte, false) => "Light",
            (ThemeChoice::Mocha, false) => "Dark",
            (ThemeChoice::System, _) => "System",
        };
        div()
            .id(id)
            .flex_1()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .overflow_hidden()
            .cursor_pointer()
            .border_2()
            .border_color(if sel { pal.primary } else { pal.border })
            .bg(pal.card)
            .child(div().h(px(84.)).child(preview))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(38.))
                    .px(px(12.))
                    .text_size(px(crate::theme::text::MD))
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        div()
                            .size(px(14.))
                            .rounded_full()
                            .border_1()
                            .border_color(if sel { pal.primary } else { pal.muted_fg })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(sel, |d| {
                                d.child(div().size(px(8.)).rounded_full().bg(pal.primary))
                            }),
                    )
                    .child(label),
            )
            .on_click(cx.listener(move |app, _, _, cx| {
                app.settings.theme = c;
                theme::apply(c, cx);
                app.save_settings();
                cx.notify();
            }))
            .into_any_element()
    }

    /// A "− 14 px +" control for one size setting, kept within `(min, max)`.
    fn size_stepper(
        &mut self,
        pal: &Palette,
        id: &'static str,
        (min, max): (f32, f32),
        field: fn(&mut Settings) -> &mut f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let size = *field(&mut self.settings);
        let step = |glyph: &'static str, delta: f32, cx: &mut Context<Self>| {
            Button::new(SharedString::from(format!("{id}-{glyph}")))
                .icon(icon(glyph))
                .ghost()
                .xsmall()
                .disabled((delta < 0. && size <= min) || (delta > 0. && size >= max))
                .on_click(cx.listener(move |app, _, _, cx| {
                    let v = field(&mut app.settings);
                    *v = (*v + delta).clamp(min, max);
                    app.apply_style(cx);
                }))
        };
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(32.))
            .px(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(pal.input)
            .child(step("minus", -1., cx))
            .child(
                div()
                    .min_w(px(44.))
                    .flex()
                    .justify_center()
                    .text_size(px(crate::theme::text::MD))
                    .child(format!("{size:.0} px")),
            )
            .child(step("plus", 1., cx))
    }

    fn page_appearance(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let zoom = self.settings.zoom;
        let zoom_btn = |id: &'static str, glyph: &'static str, dir: i32, cx: &mut Context<Self>| {
            Button::new(id)
                .icon(icon(glyph))
                .ghost()
                .xsmall()
                .disabled(crate::zoom::step(zoom, dir) == zoom)
                .on_click(cx.listener(move |app, _, _, cx| app.zoom_step(dir, cx)))
        };
        let zoom_ctl = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(32.))
                    .px(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(pal.input)
                    .child(zoom_btn("zoom-out", "minus", -1, cx))
                    .child(
                        div()
                            .min_w(px(44.))
                            .flex()
                            .justify_center()
                            .text_size(px(crate::theme::text::MD))
                            .child(format!("{:.0}%", zoom * 100.)),
                    )
                    .child(zoom_btn("zoom-in", "plus", 1, cx)),
            )
            .child(
                Button::new("zoom-reset")
                    .label("Reset")
                    .ghost()
                    .small()
                    .disabled((zoom - 1.).abs() < 0.001)
                    .on_click(cx.listener(|app, _, _, cx| app.set_zoom(1., cx))),
            );
        let stepper = self.size_stepper(pal, "fs", (12., 18.), |s| &mut s.ui_font_size, cx);
        let chat_size =
            self.size_stepper(pal, "chat-fs", (12., 20.), |s| &mut s.chat_font_size, cx);
        let code_size =
            self.size_stepper(pal, "code-fs", (10., 18.), |s| &mut s.code_block_size, cx);
        let line_height = RadioGroup::horizontal("line-height")
            .children(
                LineHeight::ALL.map(|l| Radio::new(SharedString::from(l.label())).label(l.label())),
            )
            .selected_index(
                LineHeight::ALL
                    .iter()
                    .position(|l| *l == self.settings.chat_line_height),
            )
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.chat_line_height = LineHeight::ALL[*ix];
                app.save_settings();
                cx.notify();
            }));
        let motion = self.switch(
            "set-motion",
            self.settings.reduce_motion,
            cx,
            |a, v, _, cx| {
                a.settings.reduce_motion = v;
                crate::theme::set_reduce_motion(v);
                let _ = cx;
            },
        );
        let diagram_font = RadioGroup::horizontal("diagram-font")
            .child(Radio::new("df-ui").label("UI font"))
            .child(Radio::new("df-code").label("Code font"))
            .selected_index(Some(
                (self.settings.diagram_font == DiagramFont::Code) as usize,
            ))
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.diagram_font = if *ix == 0 {
                    DiagramFont::Ui
                } else {
                    DiagramFont::Code
                };
                app.apply_style(cx);
            }));
        let family = PaletteChoice::ALL
            .iter()
            .enumerate()
            .fold(RadioGroup::horizontal("palette"), |g, (i, p)| {
                g.child(Radio::new(("palette", i)).label(p.label()))
            })
            .selected_index(
                PaletteChoice::ALL
                    .iter()
                    .position(|p| *p == self.settings.palette),
            )
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.palette = PaletteChoice::ALL[*ix];
                app.apply_style(cx);
            }));
        let tab_labels = TabLabels::ALL
            .iter()
            .enumerate()
            .fold(RadioGroup::horizontal("tab-labels"), |g, (i, m)| {
                g.child(Radio::new(("tab-labels", i)).label(m.label()))
            })
            .selected_index(
                TabLabels::ALL
                    .iter()
                    .position(|m| *m == self.settings.tab_labels),
            )
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.tab_labels = TabLabels::ALL[*ix];
                app.save_settings();
                cx.notify();
            }));
        let details = self.switch(
            "set-details",
            self.settings.places.dock_open(),
            cx,
            |a, v, _, _| a.settings.places.show_dock(v),
        );
        let sidebar = self.switch(
            "set-sidebar",
            self.settings.sidebar_open,
            cx,
            |a, v, _, _| a.settings.sidebar_open = v,
        );
        let key = |c| crate::keymap::hint(c, cx);
        let own = sized(340.)
            .font_family(theme::mono())
            .child(Input::new(&self.prefs.own_editor).small());
        let mut window = vec![
            row(pal, "Sidebar", key(Cmd::ToggleSidebar).as_deref(), sidebar),
            row(
                pal,
                "Details panel",
                key(Cmd::ToggleDetails).as_deref(),
                details,
            ),
            row(
                pal,
                "Open files in another editor",
                crate::open_in::own_problem(&self.settings.own_editor),
                own,
            ),
        ];
        if !cfg!(target_os = "macos") {
            let tray = self.switch(
                "close-to-tray",
                self.settings.close_to_tray,
                cx,
                |app, v, _, _| app.settings.close_to_tray = v,
            );
            #[cfg(target_os = "linux")]
            let no_tray = (!crate::linux::in_tray())
                .then_some("This desktop has no tray for it: the window is minimised instead");
            #[cfg(not(target_os = "linux"))]
            let no_tray = None;
            window.push(row(
                pal,
                "Keep running in the tray when the window closes",
                no_tray,
                tray,
            ));
        }
        window.push(row(pal, "Tools open in", None, self.render_opens(cx)));
        window.push(row(pal, "Tool panel tabs", None, tab_labels));
        let themes = div()
            .flex()
            .gap(px(12.))
            .mb(px(12.))
            .child(self.theme_card(pal, "th-latte", ThemeChoice::Latte, cx))
            .child(self.theme_card(pal, "th-mocha", ThemeChoice::Mocha, cx))
            .child(self.theme_card(pal, "th-system", ThemeChoice::System, cx));
        let look = vec![
            row(pal, "Palette", None, family),
            row(pal, "Reduce motion", None, motion),
        ];
        let text = vec![
            row(pal, "Zoom", None, zoom_ctl),
            row(pal, "Font", None, pick(&self.prefs.ui_font, 220.)),
            row(pal, "Font size", None, stepper),
            row(pal, "Chat font", None, pick(&self.prefs.chat_font, 220.)),
            row(pal, "Chat font size", None, chat_size),
            row(pal, "Reply font", None, pick(&self.prefs.reply_font, 220.)),
            row(pal, "Line height", None, line_height),
            row(pal, "Code font", None, pick(&self.prefs.code_font, 220.)),
            row(pal, "Code block size", None, code_size),
            row(
                pal,
                "Code colours",
                None,
                pick(&self.prefs.syntax_theme, 220.),
            ),
            row(
                pal,
                "Diagram font",
                Some("Mermaid diagrams in chat"),
                diagram_font,
            ),
        ];
        div()
            .child(heading("Look", pal))
            .child(themes)
            .child(card(pal, look))
            .child(heading("Text", pal))
            .child(card(pal, text))
            .child(heading("Window and files", pal))
            .child(card(pal, window))
            .into_any_element()
    }

    fn page_agents(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if !self.prefs.suggests_asked {
            self.fetch_suggests(cx);
        }
        let mut rows = Vec::new();
        for (i, h) in HARNESSES.iter().enumerate() {
            let p = h.provider;
            // One entry per environment: where the harness would run.
            let many = self.envs.len() > 1;
            let status = div()
                .flex()
                .flex_wrap()
                .gap_x(px(12.))
                .children(self.envs.iter().map(|e| {
                    let found = e.harnesses.as_ref().and_then(|l| {
                        l.iter()
                            .find(|x| x.provider == p)
                            .map(|x| x.version.clone())
                    });
                    let (glyph, colour, text) = match (found, e.connected()) {
                        (Some(Some(v)), _) => ("check", pal.success_fg, format!("v{v}")),
                        (Some(None), _) => ("circle-alert", pal.warning_fg, "not found".to_owned()),
                        (None, true) => ("loader-circle", pal.muted_fg, "checking…".to_owned()),
                        (None, false) => ("circle-off", pal.muted_fg, "offline".to_owned()),
                    };
                    let label = match (many, text.as_str()) {
                        (true, t) => format!("{} · {t}", e.cfg.name),
                        (false, "not found") => "Not found".to_owned(),
                        (false, t) => t.to_owned(),
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_color(colour)
                        .child(icon(glyph).with_size(Size::Size(px(crate::theme::glyph::MD))))
                        .child(label)
                }));
            let key = h.key;
            let switch = Switch::new(("harness", i))
                .checked(self.settings.harness_enabled(key))
                .on_click(cx.listener(move |app, v: &bool, window, cx| {
                    app.settings.disabled_harnesses.retain(|k| k != key);
                    if !*v {
                        app.settings.disabled_harnesses.push(key.to_owned());
                    }
                    app.save_settings();
                    app.sync_selects(window, cx);
                    cx.notify();
                }));
            let model = self.render_settings_pick(PickTarget::Default(p), 240., cx);
            // Below the harness, where its name begins.
            let suggests = match p == crate::suggest::HARNESS {
                true => self.suggest_switches(cx),
                false => Vec::new(),
            };
            let suggests = suggests
                .into_iter()
                .enumerate()
                .map(|(i, (title, switch))| {
                    let what = "One more request after each reply, from your plan";
                    let row = div()
                        .ml(px(32.))
                        .border_t_1()
                        .border_color(pal.border)
                        .child(row(pal, &title, (i == 0).then_some(what), switch));
                    div().ml_4().child(row)
                });
            rows.push(
                div()
                    .child(
                        wrapping()
                            .min_h(px(56.))
                            .px(px(16.))
                            .py(px(8.))
                            .child(
                                label_side()
                                    .flex()
                                    .items_center()
                                    .gap_4()
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(32.))
                                            .rounded(px(8.))
                                            .bg(pal.accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                icon(crate::providers::glyph(p))
                                                    .with_size(Size::Size(px(
                                                        crate::theme::glyph::MD,
                                                    )))
                                                    .text_color(pal.muted_fg),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_size(px(crate::theme::text::MD))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(h.name),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(crate::theme::text::SM))
                                                    .text_color(pal.muted_fg)
                                                    .child(status),
                                            ),
                                    ),
                            )
                            .child(
                                control_side()
                                    .justify_between()
                                    .child(div().flex().flex_col().min_w_0().child(model))
                                    .child(switch),
                            ),
                    )
                    .children(suggests)
                    .into_any_element(),
            );
        }
        let children = self.child_effort_rows(pal, cx);
        div()
            .child(div().mt(px(14.)).child(card(pal, rows)))
            .when(!children.is_empty(), |d| {
                d.child(div().mt(px(14.)).child(card(pal, children)))
            })
            .into_any_element()
    }

    /// The effort of sub-threads that agents start: each server keeps its own, one that says so.
    fn child_effort_rows(&self, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        const CHOICES: [(&str, ChildEffort); 2] = [
            ("The model's default effort", ChildEffort::ModelDefault),
            ("The parent's effort", ChildEffort::Parent),
        ];
        let known = self.envs.iter().filter(|e| e.connected());
        let known = known.filter_map(|e| Some((e, e.runs.get()?.children)));
        known
            .enumerate()
            .map(|(i, (env, now))| {
                let env_id = env.cfg.id.clone();
                let pick = RadioGroup::horizontal(("child-effort", i))
                    .children(CHOICES.map(|(label, _)| Radio::new(label).label(label)))
                    .selected_index(CHOICES.iter().position(|(_, c)| *c == now))
                    .on_click(cx.listener(move |app, ix: &usize, _, cx| {
                        app.set_child_effort(&env_id, CHOICES[*ix].1, cx);
                    }));
                let title = match self.envs.len() {
                    1 => "Sub-threads that agents start".to_owned(),
                    _ => format!("Sub-threads that agents start \u{b7} {}", env.cfg.name),
                };
                row(pal, &title, None, pick)
            })
            .collect()
    }

    fn set_child_effort(&mut self, env: &str, effort: ChildEffort, cx: &mut Context<Self>) {
        let Some(e) = self.env_mut(env) else {
            return;
        };
        let Some(mut told) = e.runs.get().cloned() else {
            return;
        };
        // Shown at once; what the server says then holds.
        told.children = effort;
        e.runs.hear(&EphemeralEvent::RunDefaults(told));
        if let Some(rx) = e.dispatch(Request::SetChildEffort(effort)) {
            cx.spawn(async move |this, cx| {
                let reply = rx.recv().await.ok();
                this.update(cx, |app, cx| app.on_reply(reply, cx)).ok();
            })
            .detach();
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{
        InteractiveElement as _, ParentElement as _, Styled as _, TestAppContext,
        VisualTestContext, div, point, px, size,
    };

    use super::{Page, Request};
    use crate::{drawn, settings_window::SETTINGS, windows};

    fn settings(cx: &mut VisualTestContext) -> VisualTestContext {
        cx.run_until_parked();
        let window = cx.update(|_, cx| windows::find(SETTINGS, cx).unwrap());
        VisualTestContext::from_window(window, cx)
    }

    fn git() -> bunshn_protocol::GitSettings {
        bunshn_protocol::GitSettings {
            worktree_dir: String::new(),
            branch_prefix: "bunshn/".into(),
            author: None,
        }
    }

    #[gpui_kit::test]
    fn a_narrow_row_puts_its_control_on_a_line_of_its_own(cx: &mut TestAppContext) {
        let (_, cx) = drawn::main_window(cx);
        let mut at = |width: f32| {
            cx.draw(point(px(0.), px(0.)), size(px(width), px(600.)), |_, cx| {
                let control = super::sized(270.)
                    .h(px(24.))
                    .debug_selector(|| "control".into());
                div().w(px(width)).child(super::row(
                    &crate::theme::palette(cx),
                    "Inbox: show a thread in",
                    Some("A thread whose sub-thread needs you appears once"),
                    control,
                ))
            });
            let text = cx.debug_bounds("row-text").unwrap();
            (text, cx.debug_bounds("control").unwrap())
        };
        let (text, control) = at(800.);
        assert!(control.left() > text.right(), "beside: {control:?}");
        assert!((control.size.width - px(270.)).abs() < px(1.));
        let (text, control) = at(360.);
        assert!(control.top() >= text.bottom(), "below: {control:?}");
        assert_eq!(text.size.width, px(328.));
        assert_eq!(control.size.width, px(328.));
    }

    /// A field loses no focus when its window goes.
    #[gpui_kit::test]
    fn closing_settings_saves_what_was_typed(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        app.update(cx, |app, cx| app.open_settings(Page::Appearance, cx));
        let mut there = settings(cx);
        app.update_in(&mut there, |app, window, cx| {
            let field = app.prefs.own_editor.clone();
            field.update(cx, |i, cx| {
                i.set_value("ed {file}", window, cx);
                i.focus(window, cx);
            });
        });
        there.update(windows::close);
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert_eq!(app.settings.own_editor, "ed {file}");
        });
        // The fields of the next window say so.
        app.update(cx, |app, cx| app.open_settings(Page::Appearance, cx));
        settings(cx);
        app.read_with(cx, |app, cx| {
            assert_eq!(app.prefs.own_editor.read(cx).value(), "ed {file}");
        });
    }

    #[gpui_kit::test]
    fn a_refusal_is_said_in_settings_or_after_it_in_the_main_window(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        app.update(cx, |app, cx| {
            app.envs[0].cmds = cmds;
            app.open_settings(Page::Appearance, cx);
        });
        let mut there = settings(cx);
        let refuse = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            while let Ok(cmd) = asked.try_recv() {
                match cmd.req {
                    Request::SetGitSettings { .. } => {
                        let _ = cmd.reply.try_send(Err("Not a branch name".into()));
                    }
                    // Not answered, but not lost either: that has a notice of its own.
                    _ => std::mem::forget(cmd.reply),
                }
            }
            cx.run_until_parked();
        };
        let said = |cx: &mut VisualTestContext| cx.update(|w, cx| w.notifications(cx).len());
        // Not `update_in`: that is always the main window.
        there.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.prefs.git_env.clone_from(&app.envs[0].cfg.id);
                app.prefs.git = Some(git());
                let field = app.prefs.git_prefix.clone();
                field.update(cx, |i, cx| i.set_value("no good", window, cx));
                app.git_settings_save(window, cx);
            })
        });
        refuse(cx);
        assert_eq!((said(&mut there), said(cx)), (1, 0));

        app.update_in(&mut there, |app, window, cx| {
            let field = app.prefs.git_prefix.clone();
            assert_eq!(field.read(cx).value(), "bunshn/");
            field.update(cx, |i, cx| i.set_value("no good", window, cx));
        });
        there.update(windows::close);
        refuse(cx);
        assert!(cx.update(|_, cx| windows::find(SETTINGS, cx).is_none()));
        assert_eq!(said(cx), 1);
    }

    /// Nor when Bunshn quits.
    #[gpui_kit::test]
    fn quitting_saves_what_was_typed_in_settings(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        app.update(cx, |app, cx| {
            app.envs[0].cmds = cmds;
            app.open_settings(Page::Appearance, cx);
        });
        let mut there = settings(cx);
        app.update_in(&mut there, |app, window, cx| {
            app.prefs.git_env.clone_from(&app.envs[0].cfg.id);
            app.prefs.git = Some(git());
            for (field, text) in [
                (&app.prefs.own_editor, "ed {file}"),
                (&app.prefs.git_prefix, "mine/"),
            ] {
                field.update(cx, |i, cx| i.set_value(text, window, cx));
            }
        });
        drawn::quit(cx);
        let prefix = std::iter::from_fn(|| asked.try_recv().ok()).find_map(|cmd| match cmd.req {
            Request::SetGitSettings { branch_prefix, .. } => branch_prefix,
            _ => None,
        });
        assert_eq!(prefix.as_deref(), Some("mine/"));
        // `cx` ends with the app.
        app.read_with(&there, |app, _| {
            assert_eq!(app.settings.own_editor, "ed {file}");
        });
    }

    #[gpui_kit::test]
    fn a_reset_reaches_the_fields_of_both_windows(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        app.update_in(cx, |app, window, cx| {
            app.open_settings(Page::Advanced, cx);
            app.set_group(crate::settings::Group::ALL[1], window, cx);
        });
        let mut there = settings(cx);
        let shown = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            app.read_with(cx, |app, cx| {
                let one = |s: &gpui_kit::Entity<crate::Choice>| {
                    s.read(cx).selected_value().map(|v| v.to_string())
                };
                (one(&app.group_sel), one(&app.prefs.group))
            })
        };
        let says = |g: crate::settings::Group| Some(g.label().to_owned());
        let second = says(crate::settings::Group::ALL[1]);
        assert_eq!(shown(cx), (second.clone(), second));
        let said = app.update_in(&mut there, |app, window, cx| {
            app.reset_settings(window, cx);
            window.notifications(cx).len()
        });
        assert_eq!(said, 1, "where it was asked for");
        let first = says(crate::settings::Settings::default().group);
        assert_eq!(shown(cx), (first.clone(), first));
    }

    /// An older server ends the connection on a request it does not know.
    #[gpui_kit::test]
    fn agent_limits_are_asked_only_of_a_server_that_has_them(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        app.update(cx, |app, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.open_settings(Page::Advanced, cx);
        });
        let there = settings(cx);
        let asks = || {
            std::iter::from_fn(|| asked.try_recv().ok())
                .filter(|c| matches!(c.req, Request::GetAgentLimits))
                .count()
        };
        assert_eq!(asks(), 0);
        app.update(cx, |app, cx| {
            let limits = bunshn_protocol::AgentLimits {
                sub_thread_minutes: 5,
                other_minutes: 15,
                warm: 4,
                priority: bunshn_protocol::AgentPriority::BelowNormal,
            };
            app.agent_limits.insert(app.envs[0].cfg.id.clone(), limits);
            app.show_page(Page::Advanced, cx);
        });
        there.run_until_parked();
        assert_eq!(asks(), 1);
    }

    /// Only a changed switch waits for the next start.
    #[gpui_kit::test]
    fn the_restart_line_comes_and_goes_with_the_change(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        app.update(cx, |app, _| {
            assert!(!app.pair_restart());
            app.settings.listen_public = true;
            assert!(app.pair_restart());
            app.settings.listen_public = false;
            assert!(!app.pair_restart());
        });
    }
}
