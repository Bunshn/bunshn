//! Settings screen: replaces the sidebar and main area. General, Appearance and Providers are
//! implemented; Models, Keybindings, Environments and Git & worktrees are read-only info, Advanced says "Coming soon". Layout follows `docs/design/settings-*.png`.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    radio::{Radio, RadioGroup},
    select::{Select, SelectEvent},
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use tern_protocol::{Effort, Provider};

use crate::composer::{DEFAULT_MODEL, PROVIDERS, models_for, provider_label};
use crate::keymap::KEYMAP;
use crate::providers::HARNESSES;
use crate::settings::{
    ChatWidth, Density, DiagramFont, DictationMode, Group, InboxMode, LineHeight, NewOpens,
    PaletteChoice, Settings, ThemeChoice,
};
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette};
use crate::{Choice, TernApp, choice, opts};

/// First entry of the chat font list: follow the UI font.
const SAME_AS_UI: &str = "Same as UI font";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Appearance,
    Providers,
    Models,
    Dictation,
    Keybindings,
    Environments,
    Git,
    Advanced,
}

impl Page {
    const ALL: [Page; 9] = [
        Page::General,
        Page::Appearance,
        Page::Providers,
        Page::Models,
        Page::Dictation,
        Page::Keybindings,
        Page::Environments,
        Page::Git,
        Page::Advanced,
    ];

    fn label(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Appearance => "Appearance",
            Page::Providers => "Providers",
            Page::Models => "Models",
            Page::Dictation => "Dictation",
            Page::Keybindings => "Keybindings",
            Page::Environments => "Environments",
            Page::Git => "Git & worktrees",
            Page::Advanced => "Advanced",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Page::General => "settings",
            Page::Appearance => "palette",
            Page::Providers => "plug",
            Page::Models => "globe",
            Page::Dictation => "mic",
            Page::Keybindings => "keyboard",
            Page::Environments => "server",
            Page::Git => "git-branch",
            Page::Advanced => "sliders-horizontal",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Page::General => "Connection, panels and shortcuts.",
            Page::Appearance => "Theme, fonts and density for the Tern window.",
            Page::Providers => "Coding-agent harnesses in each environment.",
            Page::Models => "Which model each harness starts with.",
            Page::Dictation => {
                "Speech to text in the composer, and how the transcript is rewritten."
            }
            Page::Keybindings => "Keyboard shortcuts in Tern.",
            Page::Environments => "Machines running a Tern server.",
            Page::Git => "How Tern uses git for worktrees, commits and pull requests.",
            Page::Advanced => "Versions, files and resets.",
        }
    }
}

/// A key label in a small outlined box.
fn kbd(pal: &Palette, label: &str) -> Div {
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
const OPENS_LABELS: [&str; 2] = ["Default thread", "Fresh thread"];

/// Select entities of the settings screen.
pub struct PrefSelects {
    inbox: Entity<Choice>,
    group: Entity<Choice>,
    opens_project: Entity<Choice>,
    opens_mode: Entity<Choice>,
    code_font: Entity<Choice>,
    syntax_theme: Entity<Choice>,
    ui_font: Entity<Choice>,
    chat_font: Entity<Choice>,
    /// Default model per harness row of `HARNESSES` (None for harnesses not wired up).
    models: Vec<Option<Entity<Choice>>>,
    dict_mode: Entity<Choice>,
    dict_custom: Entity<gpui_kit::component::input::TextareaState>,
    dict_harness: Entity<Choice>,
    dict_model: Entity<Choice>,
    dict_effort: Entity<Choice>,
}

/// Effort choices; the first is the harness default.
const EFFORTS: [(&str, Option<Effort>); 6] = [
    ("Default", None),
    ("Low", Some(Effort::Low)),
    ("Medium", Some(Effort::Medium)),
    ("High", Some(Effort::High)),
    ("Extra high", Some(Effort::XHigh)),
    ("Max", Some(Effort::Max)),
];

/// The select value of an optional model.
fn model_value(m: &Option<String>) -> SharedString {
    SharedString::from(m.clone().unwrap_or_else(|| DEFAULT_MODEL.to_owned()))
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
    pub fn new(window: &mut Window, cx: &mut Context<TernApp>, app: &TernSettings) -> Self {
        let inbox = choice(opts(INBOX_LABELS), window, cx);
        inbox.update(cx, |s, cx| {
            let ix = (app.inbox_mode == InboxMode::Every) as usize;
            s.set_selected_value(&SharedString::from(INBOX_LABELS[ix]), window, cx)
        });
        cx.subscribe_in(&inbox, window, |this, _, ev: &SelectEvent<_>, _, cx| {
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
        cx.subscribe_in(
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

        let opens_project = choice(opts([]), window, cx);
        cx.subscribe_in(
            &opens_project,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev
                    && let Some(p) = this.projects.iter().find(|p| p.name == v.as_ref())
                {
                    this.opens_project = Some(p.id.clone());
                    this.sync_opens_mode(window, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        let opens_mode = choice(opts(OPENS_LABELS), window, cx);
        cx.subscribe_in(
            &opens_mode,
            window,
            |this, _, ev: &SelectEvent<_>, _, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev
                    && let Some(id) = this.opens_project.clone()
                {
                    let mode = if v.as_ref() == OPENS_LABELS[0] {
                        NewOpens::Default
                    } else {
                        NewOpens::Fresh
                    };
                    this.settings.new_opens.insert(id.0, mode);
                    this.save_settings();
                    cx.notify();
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
        cx.subscribe_in(&code_font, window, |this, _, ev: &SelectEvent<_>, _, cx| {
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
        cx.subscribe_in(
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
        cx.subscribe_in(&ui_font, window, |this, _, ev: &SelectEvent<_>, _, cx| {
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
        cx.subscribe_in(&chat_font, window, |this, _, ev: &SelectEvent<_>, _, cx| {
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

        let models = HARNESSES
            .iter()
            .map(|h| {
                let p = h.provider?;
                let sel = choice(opts(models_for(p).iter().copied()), window, cx);
                let cur = app
                    .default_models
                    .get(h.key)
                    .map_or(DEFAULT_MODEL.to_owned(), Clone::clone);
                sel.update(cx, |s, cx| {
                    s.set_selected_value(&SharedString::from(cur), window, cx)
                });
                let key = h.key;
                cx.subscribe_in(&sel, window, move |this, _, ev: &SelectEvent<_>, _, cx| {
                    if let SelectEvent::Confirm(Some(v)) = ev {
                        if v.as_ref() == DEFAULT_MODEL {
                            this.settings.default_models.remove(key);
                        } else {
                            this.settings
                                .default_models
                                .insert(key.to_owned(), v.to_string());
                        }
                        this.save_settings();
                        cx.notify();
                    }
                })
                .detach();
                Some(sel)
            })
            .collect();

        let d = &app.dictation;
        let dict_mode = choice(
            opts(DictationMode::ALL.map(DictationMode::label)),
            window,
            cx,
        );
        dict_mode.update(cx, |s, cx| {
            s.set_selected_value(&SharedString::from(d.mode.label()), window, cx)
        });
        cx.subscribe_in(&dict_mode, window, |this, _, ev, _, cx| {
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
        cx.subscribe_in(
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
        let dict_harness = choice(opts(PROVIDERS.map(|(l, _)| l)), window, cx);
        dict_harness.update(cx, |s, cx| {
            s.set_selected_value(&SharedString::from(provider_label(d.provider)), window, cx)
        });
        cx.subscribe_in(&dict_harness, window, |this, _, ev, window, cx| {
            if let Some(v) = confirmed(ev)
                && let Some((_, p)) = PROVIDERS.iter().find(|(l, _)| *l == v)
                && this.settings.dictation.provider != *p
            {
                let d = &mut this.settings.dictation;
                d.provider = *p;
                // Claude Code's fastest model is a sound default; others use their own.
                d.model = (*p == Provider::ClaudeCode).then(|| "haiku".to_owned());
                this.save_settings();
                this.sync_dict_models(window, cx);
                cx.notify();
            }
        })
        .detach();
        let dict_model = choice(opts(models_for(d.provider).iter().copied()), window, cx);
        dict_model.update(cx, |s, cx| {
            s.set_selected_value(&model_value(&d.model), window, cx)
        });
        cx.subscribe_in(&dict_model, window, |this, _, ev, _, cx| {
            if let Some(v) = confirmed(ev) {
                this.settings.dictation.model = (v != DEFAULT_MODEL).then_some(v);
                this.save_settings();
                cx.notify();
            }
        })
        .detach();
        let dict_effort = choice(opts(EFFORTS.map(|(l, _)| l)), window, cx);
        let label = EFFORTS
            .iter()
            .find(|(_, e)| *e == d.effort)
            .map_or("Default", |(l, _)| l);
        dict_effort.update(cx, |s, cx| {
            s.set_selected_value(&SharedString::from(label), window, cx)
        });
        cx.subscribe_in(&dict_effort, window, |this, _, ev, _, cx| {
            if let Some(v) = confirmed(ev)
                && let Some((_, e)) = EFFORTS.iter().find(|(l, _)| *l == v)
            {
                this.settings.dictation.effort = *e;
                this.save_settings();
                cx.notify();
            }
        })
        .detach();
        Self {
            inbox,
            group,
            opens_project,
            opens_mode,
            code_font,
            syntax_theme,
            ui_font,
            chat_font,
            models,
            dict_mode,
            dict_custom,
            dict_harness,
            dict_model,
            dict_effort,
        }
    }
}

type TernSettings = crate::settings::Settings;

fn card(pal: &Palette, rows: Vec<AnyElement>) -> Div {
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

fn heading(text: &str, pal: &Palette) -> Div {
    div()
        .mt(px(22.))
        .mb(px(8.))
        .text_size(px(crate::theme::text::MD))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.foreground)
        .child(text.to_owned())
}

fn row(pal: &Palette, title: &str, desc: Option<&str>, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_4()
        .min_h(px(46.))
        .px(px(16.))
        .py(px(8.))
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
        .child(div().flex_none().child(control))
        .into_any_element()
}

fn pick(sel: &Entity<Choice>, w: f32) -> Div {
    div()
        .w(px(w))
        .child(Select::new(sel).small().menu_width(px(w.max(220.))))
}

impl TernApp {
    pub(crate) fn open_settings(&mut self, page: Page, cx: &mut Context<Self>) {
        self.view = crate::View::Settings;
        self.page = page;
        cx.notify();
    }

    pub(crate) fn set_group(&mut self, g: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.group = g;
        self.save_settings();
        let label = SharedString::from(g.label());
        self.group_sel
            .update(cx, |s, cx| s.set_selected_value(&label, window, cx));
        self.prefs
            .group
            .update(cx, |s, cx| s.set_selected_value(&label, window, cx));
        cx.notify();
    }

    /// Fill the "New thread opens" project list and select its first project.
    pub(crate) fn sync_prefs_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names = opts(self.projects.iter().map(|p| p.name.as_str()));
        let cur = self
            .opens_project
            .clone()
            .filter(|id| self.projects.iter().any(|p| &p.id == id))
            .or_else(|| self.projects.first().map(|p| p.id.clone()));
        self.opens_project = cur.clone();
        let name = cur
            .and_then(|id| self.projects.iter().find(|p| p.id == id))
            .map(|p| SharedString::from(p.name.clone()));
        self.prefs.opens_project.update(cx, |s, cx| {
            s.set_items(
                gpui_kit::component::searchable_list::SearchableVec::new(names),
                window,
                cx,
            );
            if let Some(n) = &name {
                s.set_selected_value(n, window, cx);
            }
        });
        self.sync_opens_mode(window, cx);
    }

    fn sync_opens_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = &self.opens_project else {
            return;
        };
        let ix = (self.settings.new_opens(&id.0) == NewOpens::Fresh) as usize;
        let label = SharedString::from(OPENS_LABELS[ix]);
        self.prefs
            .opens_mode
            .update(cx, |s, cx| s.set_selected_value(&label, window, cx));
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

    pub(crate) fn render_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let nav_item = |p: Page, cx: &mut Context<Self>| {
            let active = self.page == p;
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
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.page = p;
                    cx.notify();
                }))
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
            .child(
                div()
                    .id("back")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(44.))
                    .px_3()
                    .cursor_pointer()
                    .text_color(pal.muted_fg)
                    .hover(|s| s.text_color(pal.foreground))
                    .child(icon("arrow-left").with_size(Size::Size(px(crate::theme::glyph::MD))))
                    .child("Back to threads")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.view = crate::View::Chat;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p_2()
                    .children(Page::ALL.map(|p| nav_item(p, cx))),
            )
            .child(div().flex_1())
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
                    .child(format!("Tern {}", env!("CARGO_PKG_VERSION"))),
            );
        let body = match self.page {
            Page::General => self.page_general(&pal, cx),
            Page::Appearance => self.page_appearance(&pal, cx),
            Page::Providers => self.page_providers(&pal, cx),
            Page::Models => self.page_models(&pal),
            Page::Dictation => self.page_dictation(&pal),
            Page::Keybindings => self.page_keys(&pal),
            Page::Environments => self.page_environments(&pal, cx),
            Page::Git => self.page_git(&pal),
            Page::Advanced => self.page_advanced(&pal, cx),
        };
        let head = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .when(self.page.blurb().is_empty(), |d| d.hidden())
            .child(
                div()
                    .text_size(px(crate::theme::text::XL))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.foreground)
                    .child(self.page.label()),
            )
            .child(
                div()
                    .text_size(px(crate::theme::text::MD))
                    .text_color(pal.muted_fg)
                    .child(self.page.blurb()),
            );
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
                    // A title strip to drag the window by (the caption buttons sit on its right).
                    .child(crate::chrome::drag_region(
                        div().flex_none().w_full().h(px(36.)),
                    ))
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
            .into_any_element()
    }

    fn switch(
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

    /// The keymap as rows: name and key label.
    fn shortcut_rows(&self, pal: &Palette) -> Vec<AnyElement> {
        KEYMAP
            .iter()
            .map(|(c, _, label)| {
                let name = match c {
                    crate::keymap::Cmd::NewThread => "New thread",
                    crate::keymap::Cmd::Palette => "Command palette",
                    crate::keymap::Cmd::Settings => "Open settings",
                    crate::keymap::Cmd::ToggleTheme => "Toggle theme",
                    crate::keymap::Cmd::ToggleSidebar => "Toggle sidebar",
                    crate::keymap::Cmd::ToggleDetails => "Toggle details panel",
                    crate::keymap::Cmd::ToggleDiff => "Toggle diff panel",
                    crate::keymap::Cmd::ToggleTerminal => "Toggle terminal",
                    crate::keymap::Cmd::Dictate => "Dictate into the composer",
                    crate::keymap::Cmd::ZoomIn => "Zoom in",
                    crate::keymap::Cmd::ZoomOut => "Zoom out",
                    crate::keymap::Cmd::ZoomReset => "Reset zoom",
                };
                row(pal, name, None, kbd(pal, label))
            })
            .collect()
    }

    fn page_keys(&self, pal: &Palette) -> AnyElement {
        let fixed = [
            ("Send the message", "Enter"),
            ("New line", "Shift+Enter"),
            ("Allow the pending approval (empty composer)", "Enter"),
            ("Deny the pending approval", "Esc"),
            ("Close the palette, settings or search", "Esc"),
            ("Rename the thread", "Double-click title"),
        ];
        div()
            .child(heading("App", pal))
            .child(card(pal, self.shortcut_rows(pal)))
            .child(heading("Thread", pal))
            .child(card(
                pal,
                fixed
                    .iter()
                    .map(|(n, k)| row(pal, n, None, kbd(pal, k)))
                    .collect(),
            ))
            .into_any_element()
    }

    /// Refill the dictation model select for the chosen harness.
    fn sync_dict_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let d = &self.settings.dictation;
        let items = opts(models_for(d.provider).iter().copied());
        let value = model_value(&d.model);
        self.prefs.dict_model.update(cx, |s, cx| {
            s.set_items(
                gpui_kit::component::searchable_list::SearchableVec::new(items),
                window,
                cx,
            );
            s.set_selected_value(&value, window, cx);
        });
    }

    fn page_dictation(&self, pal: &Palette) -> AnyElement {
        let d = &self.settings.dictation;
        let rewrites = d.mode.instruction(&d.custom).is_some();
        let key = crate::keymap::hint(crate::keymap::Cmd::Dictate).unwrap_or_default();
        let mut mode_rows = vec![row(
            pal,
            "Mode",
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
        let model_note = if crate::dictate::model_ready(&self.data_dir) {
            "Parakeet TDT 0.6B v3, on this computer".to_owned()
        } else {
            format!(
                "Parakeet TDT 0.6B v3, downloaded on first use ({} MB)",
                tern_dictate::MODEL_BYTES >> 20
            )
        };
        div()
            .child(heading("Speech", pal))
            .child(card(
                pal,
                vec![
                    row(
                        pal,
                        "Dictate",
                        Some(&format!(
                            "Microphone button in the composer, or {key}; press again to finish"
                        )),
                        div(),
                    ),
                    row(pal, "Speech model", Some(&model_note), div()),
                ],
            ))
            .child(heading("Mode", pal))
            .child(card(pal, mode_rows))
            .child(heading("Post-processing", pal))
            .child(card(
                pal,
                vec![
                    row(
                        pal,
                        "Harness",
                        Some(if rewrites {
                            "Rewrites the transcript in this computer's environment, with no tools"
                        } else {
                            "Not used by this mode"
                        }),
                        pick(&self.prefs.dict_harness, 200.),
                    ),
                    row(pal, "Model", None, pick(&self.prefs.dict_model, 240.)),
                    row(
                        pal,
                        "Effort",
                        Some("Lower is faster; each harness uses its nearest level"),
                        pick(&self.prefs.dict_effort, 200.),
                    ),
                ],
            ))
            .into_any_element()
    }

    fn page_models(&self, pal: &Palette) -> AnyElement {
        div()
            .child(heading("Defaults", pal))
            .child(card(
                pal,
                vec![
                    row(
                        pal,
                        "Default model per harness",
                        Some("Set on the Providers page; new threads start with it"),
                        div(),
                    ),
                    row(
                        pal,
                        "Model lists",
                        Some(
                            "The composer asks each harness for its own models (OpenCode, Codex, \
                             Grok); Claude Code uses aliases",
                        ),
                        div(),
                    ),
                ],
            ))
            .into_any_element()
    }

    fn page_environments(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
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
                    crate::net::Status::Connected => (
                        pal.success,
                        e.version
                            .as_ref()
                            .map_or("Connected".to_owned(), |v| format!("tern-server {v}")),
                    ),
                    crate::net::Status::Connecting => (pal.warning_fg, "Connecting…".to_owned()),
                    crate::net::Status::Disconnected(r) => (pal.error, r.clone()),
                };
                let detail = match &e.cfg.kind {
                    crate::env::Kind::Quic { cert_sha256, .. } => format!(
                        "{} · cert {}",
                        e.cfg.describe(),
                        crate::env::short_fingerprint(cert_sha256)
                    ),
                    _ => e.cfg.describe(),
                };
                let id = e.cfg.id.clone();
                let action = if e.cfg.id == crate::env::LOCAL {
                    div().into_any_element()
                } else {
                    Button::new(("env-rm", i))
                        .icon(icon("trash"))
                        .ghost()
                        .small()
                        .tooltip("Remove environment")
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.confirm_remove_environment(id.clone(), window, cx)
                        }))
                        .into_any_element()
                };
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
                            .child(mono(detail))
                            .child(
                                div()
                                    .text_size(px(crate::theme::text::SM))
                                    .text_color(pal.muted_fg)
                                    .truncate()
                                    .child(state),
                            ),
                    )
                    .child(action)
                    .into_any_element()
            })
            .collect();
        let pairing = tern_client::load_pairing(&self.data_dir).ok();
        let local = vec![
            row(
                pal,
                "Server address",
                Some("Where this machine's tern-server listens"),
                mono(
                    pairing
                        .as_ref()
                        .map_or("unknown".into(), |p| p.addr.to_string()),
                ),
            ),
            row(
                pal,
                "Certificate",
                Some("What other machines pin when they pair"),
                mono(pairing.as_ref().map_or("unknown".into(), |p| {
                    crate::env::short_fingerprint(&p.cert_sha256)
                })),
            ),
            row(
                pal,
                "Pair another machine",
                Some(
                    "Run \"tern-server pair\" here, and start the server with --addr 0.0.0.0:7878",
                ),
                div(),
            ),
            row(
                pal,
                "Data directory",
                None,
                mono(crate::palette::short_path(&self.data_dir.to_string_lossy())),
            ),
        ];
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(heading("Environments", pal))
                    .child(div().flex_1())
                    .child(
                        Button::new("env-add")
                            .icon(icon("plus"))
                            .label("Add environment")
                            .small()
                            .on_click(
                                cx.listener(|app, _, window, cx| app.open_add_env(window, cx)),
                            ),
                    ),
            )
            .child(card(pal, rows))
            .child(heading("This computer", pal))
            .child(card(pal, local))
            .into_any_element()
    }

    fn page_advanced(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let mono = |t: String| {
            div()
                .max_w(px(360.))
                .truncate()
                .font_family(theme::mono())
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t)
        };
        let mut about = vec![
            row(
                pal,
                "Tern desktop",
                None,
                mono(env!("CARGO_PKG_VERSION").to_owned()),
            ),
            row(
                pal,
                "Protocol",
                Some("Desktop and servers must speak the same version"),
                mono(format!("v{}", tern_protocol::PROTOCOL_VERSION)),
            ),
        ];
        for e in &self.envs {
            about.push(row(
                pal,
                &format!("{} server", e.cfg.name),
                None,
                mono(match (&e.version, e.connected()) {
                    (Some(v), true) => format!("tern-server {v}"),
                    (Some(v), false) => format!("tern-server {v} (offline)"),
                    (None, _) => "not connected yet".to_owned(),
                }),
            ));
        }
        let dir = self.data_dir.clone();
        let files = vec![
            row(
                pal,
                "Data directory",
                Some("desktop.json (settings and paired environments) lives here"),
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
                Some("TERN_SSH_BIN overrides it"),
                mono(
                    std::env::var("TERN_SSH_BIN").unwrap_or_else(|_| "ssh (from PATH)".to_owned()),
                ),
            ),
        ];
        let app = cx.entity();
        let reset = row(
            pal,
            "Reset desktop settings",
            Some("Theme, layout and harness choices go back to defaults; paired environments stay"),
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
                                "Paired environments are kept. Theme, layout and harness choices go back to their defaults.",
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
            .child(heading("About", pal))
            .child(card(pal, about))
            .child(heading("Files", pal))
            .child(card(pal, files))
            .child(heading("Reset", pal))
            .child(card(pal, vec![reset]))
            .into_any_element()
    }

    /// Defaults for everything but the paired environments.
    fn reset_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let envs = std::mem::take(&mut self.settings.environments);
        self.settings = crate::settings::Settings {
            environments: envs,
            ..Default::default()
        };
        self.save_settings();
        crate::theme::apply(self.settings.theme, cx);
        gpui_kit::component::Theme::global_mut(cx).font_size = px(self.settings.ui_font_size);
        crate::theme::set_reduce_motion(self.settings.reduce_motion);
        let g = self.settings.group;
        self.set_group(g, window, cx);
        self.prefs = PrefSelects::new(window, cx, &self.settings);
        self.sync_selects(window, cx);
        window.push_notification(
            gpui_kit::component::notification::Notification::success("Settings reset"),
            cx,
        );
        cx.notify();
    }

    fn page_git(&self, pal: &Palette) -> AnyElement {
        let mono = |t: String| {
            div()
                .font_family(theme::mono())
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t)
        };
        div()
            .child(heading("Worktrees", pal))
            .child(card(
                pal,
                vec![
                    row(
                        pal,
                        "Location",
                        Some("One per thread, made before its first message"),
                        mono("<data>/worktrees/<project>/<thread>".into()),
                    ),
                    row(pal, "Branch", Some("From HEAD or the base you pick"), mono("tern/<thread>".into())),
                    row(
                        pal,
                        "Removing",
                        Some("Returns the thread to the main checkout; optionally deletes the branch"),
                        div(),
                    ),
                ],
            ))
            .child(heading("Commits and pull requests", pal))
            .child(card(
                pal,
                vec![
                    row(pal, "Author", Some("Your own git identity"), div()),
                    row(
                        pal,
                        "Pull requests",
                        Some("gh if installed, else the GitHub API with your git credentials, else a compare link"),
                        div(),
                    ),
                    row(
                        pal,
                        "Checkpoints",
                        Some("Each turn is snapshotted in a private repo; your .git is never written"),
                        div(),
                    ),
                ],
            ))
            .into_any_element()
    }

    fn page_general(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let name = self.current_env().cfg.name.clone();
        let status = match (self.status(), &self.error) {
            (crate::net::Status::Connected, None) => format!("{name} · Connected"),
            (crate::net::Status::Connected, Some(e)) => format!("{name} · Connected: {e}"),
            (crate::net::Status::Connecting, _) => format!("{name} · Connecting…"),
            (crate::net::Status::Disconnected(r), _) => format!("{name} · Disconnected: {r}"),
        };
        let mono = |t: String| {
            div()
                .max_w(px(360.))
                .truncate()
                .font_family(theme::mono())
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t)
        };
        let details = self.switch(
            "set-details",
            self.settings.details_open,
            cx,
            |a, v, _, _| a.settings.details_open = v,
        );
        let sidebar = self.switch(
            "set-sidebar",
            self.settings.sidebar_open,
            cx,
            |a, v, _, _| a.settings.sidebar_open = v,
        );
        let data = crate::palette::short_path(&self.data_dir.to_string_lossy());
        let keys = self.shortcut_rows(pal);
        let mut rows = vec![
            row(pal, "Sidebar", Some("Ctrl+B"), sidebar),
            row(pal, "Details panel", Some("Ctrl+Shift+D"), details),
        ];
        if cfg!(windows) {
            let close = RadioGroup::horizontal("close-action")
                .child(Radio::new("close-tray").label("Hide to tray"))
                .child(Radio::new("close-quit").label("Quit Tern"))
                .selected_index(Some(usize::from(!self.settings.close_to_tray)))
                .on_click(cx.listener(|app, ix: &usize, _, cx| {
                    app.settings.close_to_tray = *ix == 0;
                    app.save_settings();
                    cx.notify();
                }));
            rows.push(row(
                pal,
                "Close button",
                Some("Hiding keeps the server and its agents running; Quit stops them"),
                close,
            ));
        }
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
        rows.push(row(
            pal,
            "Archive settled threads",
            Some("After a thread is settled (by you or an agent) and left alone"),
            auto,
        ));
        rows.push(row(pal, "Connection", None, mono(status)));
        rows.push(row(pal, "Data directory", None, mono(data)));
        div()
            .child(heading("Workspace", pal))
            .child(card(pal, rows))
            .child(heading("Shortcuts", pal))
            .child(card(pal, keys))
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
        let neutral = self.settings.palette == PaletteChoice::Neutral;
        let label = match (c, neutral) {
            (ThemeChoice::Latte, false) => "Catppuccin Latte",
            (ThemeChoice::Mocha, false) => "Catppuccin Mocha",
            (ThemeChoice::Latte, true) => "Light",
            (ThemeChoice::Mocha, true) => "Dark",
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
        let stamps = self.switch(
            "set-stamps",
            self.settings.show_timestamps,
            cx,
            |a, v, _, _| a.settings.show_timestamps = v,
        );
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
        let family = RadioGroup::horizontal("palette")
            .child(Radio::new("p-catppuccin").label("Catppuccin"))
            .child(Radio::new("p-neutral").label("Neutral"))
            .selected_index(Some(
                (self.settings.palette == PaletteChoice::Neutral) as usize,
            ))
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.palette = if *ix == 0 {
                    PaletteChoice::Catppuccin
                } else {
                    PaletteChoice::Neutral
                };
                app.apply_style(cx);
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
        let has_projects = !self.projects.is_empty();
        let mut sidebar_rows = vec![
            row(
                pal,
                "Global orchestrator thread",
                Some(
                    "Pin one thread with no project at the top of the sidebar; its agent manages threads in every project through the Tern tools",
                ),
                orchestrator,
            ),
            row(
                pal,
                "Inbox: show a thread in",
                Some("A thread whose child needs you appears once, under Needs you"),
                pick(&self.prefs.inbox, 270.),
            ),
            row(pal, "Default grouping", None, pick(&self.prefs.group, 270.)),
        ];
        if has_projects {
            sidebar_rows.push(
                div()
                    .px(px(16.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .bg(pal.muted)
                    .text_size(px(crate::theme::text::XS))
                    .text_color(pal.muted_fg)
                    .child("PROJECTS")
                    .into_any_element(),
            );
            sidebar_rows.push(row(
                pal,
                "New thread opens",
                Some("Ctrl+N in this project"),
                div()
                    .flex()
                    .gap(px(8.))
                    .child(pick(&self.prefs.opens_project, 150.))
                    .child(pick(&self.prefs.opens_mode, 150.)),
            ));
        }
        div()
            .child(heading("Theme", pal))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(self.theme_card(pal, "th-latte", ThemeChoice::Latte, cx))
                    .child(self.theme_card(pal, "th-mocha", ThemeChoice::Mocha, cx))
                    .child(self.theme_card(pal, "th-system", ThemeChoice::System, cx)),
            )
            .child(heading("Display", pal))
            .child(card(
                pal,
                vec![
                    row(
                        pal,
                        "Palette",
                        Some("Colours of the light and dark themes"),
                        family,
                    ),
                    row(
                        pal,
                        "Zoom",
                        Some("The whole window (Ctrl + and Ctrl −, Ctrl 0 resets)"),
                        zoom_ctl,
                    ),
                    row(
                        pal,
                        "UI font",
                        Some("Sidebar, menus, panels and controls"),
                        pick(&self.prefs.ui_font, 220.),
                    ),
                    row(pal, "UI font size", None, stepper),
                    row(
                        pal,
                        "Code font",
                        Some("Code, diffs and the terminal"),
                        pick(&self.prefs.code_font, 220.),
                    ),
                    row(
                        pal,
                        "Syntax theme",
                        Some("Code blocks in chat and the Files viewer; follows light or dark"),
                        pick(&self.prefs.syntax_theme, 220.),
                    ),
                    row(
                        pal,
                        "Diagram font",
                        Some("Mermaid and PlantUML diagrams in chat"),
                        diagram_font,
                    ),
                    row(
                        pal,
                        "Reduce motion",
                        Some("Stops the spinner and text fade-in"),
                        motion,
                    ),
                    row(
                        pal,
                        "Show timestamps",
                        Some("Relative times in the sidebar, clock times on hover in a thread"),
                        stamps,
                    ),
                    row(pal, "Density", Some("Sidebar row height"), density),
                    row(
                        pal,
                        "Chat width",
                        Some("Fixed 736px, wider 1040px, or the full window"),
                        chat_width,
                    ),
                ],
            ))
            .child(heading("Chat", pal))
            .child(card(
                pal,
                vec![
                    row(
                        pal,
                        "Chat font",
                        Some("Messages and tool cards in a thread"),
                        pick(&self.prefs.chat_font, 220.),
                    ),
                    row(pal, "Chat font size", None, chat_size),
                    row(
                        pal,
                        "Line height",
                        Some("Spacing between lines in messages"),
                        line_height,
                    ),
                    row(
                        pal,
                        "Code block size",
                        Some("Code blocks and inline code in messages"),
                        code_size,
                    ),
                ],
            ))
            .child(heading("Sidebar", pal))
            .child(card(pal, sidebar_rows))
            .into_any_element()
    }

    fn page_providers(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = Vec::new();
        for (i, h) in HARNESSES.iter().enumerate() {
            let wired = h.provider.is_some();
            // One entry per environment: where the harness would run.
            let many = self.envs.len() > 1;
            let status: AnyElement = match h.provider {
                None => div().child("Coming soon").into_any_element(),
                Some(p) => div()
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
                            (Some(None), _) => {
                                ("circle-alert", pal.warning_fg, "not found".to_owned())
                            }
                            (None, true) => ("loader-circle", pal.muted_fg, "checking…".to_owned()),
                            (None, false) => ("circle-off", pal.muted_fg, "offline".to_owned()),
                        };
                        let label = match (many, text.as_str()) {
                            (true, t) => format!("{} · {t}", e.cfg.name),
                            (false, t) if t.starts_with('v') => format!("Installed · {t}"),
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
                    }))
                    .into_any_element(),
            };
            let key = h.key;
            let on = wired && self.settings.harness_enabled(key);
            let switch = Switch::new(("harness", i))
                .checked(on)
                .disabled(!wired)
                .on_click(cx.listener(move |app, v: &bool, window, cx| {
                    app.settings.disabled_harnesses.retain(|k| k != key);
                    if !*v {
                        app.settings.disabled_harnesses.push(key.to_owned());
                    }
                    app.save_settings();
                    app.sync_selects(window, cx);
                    cx.notify();
                }));
            let model = self.prefs.models[i]
                .as_ref()
                .filter(|_| wired)
                .map(|m| pick(m, 220.).into_any_element())
                .unwrap_or_else(|| div().w(px(220.)).into_any_element());
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .min_h(px(56.))
                    .px(px(16.))
                    .py(px(8.))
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
                                icon(h.provider.map_or("sparkles", crate::providers::glyph))
                                    .with_size(Size::Size(px(crate::theme::glyph::MD)))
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
                    )
                    .when(wired, |d| {
                        d.child(div().flex().flex_col().items_end().child(model))
                    })
                    .child(switch)
                    .into_any_element(),
            );
        }
        div()
            .child(heading("Harnesses", pal))
            .child(card(pal, rows))
            .child(
                div()
                    .mt(px(10.))
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(
                        "Each environment's server reports what it has installed; harnesses \
                         run there. Disabled harnesses are hidden from the composer.",
                    ),
            )
            .into_any_element()
    }
}
