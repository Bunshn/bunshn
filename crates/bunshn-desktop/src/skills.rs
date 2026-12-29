//! Settings > Skills: the skills that the harnesses of a computer have for a project, to read and
//! search.

use bunshn_client::skills as page;
use bunshn_protocol::{ProjectId, Provider, Request, Response, SkillInfo, SkillList, SkillState};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::add_tool::sentence;
use crate::env::EnvId;
use crate::panel::tip;
use crate::prefs::{Page, card, heading};
use crate::providers::{glyph, label};
use crate::sidebar::{icon, spinner};
use crate::theme::{self, Palette};

/// Rows of a group before the user asks for more of them, and how many more they then get.
const ROWS: usize = 20;

/// What the page shows.
pub struct SkillsPage {
    env: EnvId,
    project: Option<ProjectId>,
    /// Asked since the page was opened.
    pub asked: bool,
    /// The next ask is for new lists.
    again: bool,
    /// Counts the asks: an answer to an earlier one is dropped.
    ask: u64,
    list: Option<SkillList>,
    error: Option<String>,
    find: Entity<InputState>,
    /// Rows on show of the groups that have more.
    more: Vec<(page::Part, usize)>,
}

impl SkillsPage {
    pub fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Search skills"));
        cx.subscribe(&find, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            env: crate::env::LOCAL.to_owned(),
            project: None,
            asked: false,
            again: false,
            ask: 0,
            list: None,
            error: None,
            find,
            more: Vec::new(),
        }
    }
}

impl BunshnApp {
    /// The page of `env`'s `project`, else of the open thread's one, else of the first.
    fn skills_for(&mut self, env: EnvId, project: Option<ProjectId>, cx: &mut Context<Self>) {
        let open = self.selected_thread().map(|t| t.project_id.clone());
        let all = self.memory_projects(&env);
        let find = |id: &Option<ProjectId>| all.iter().find(|p| Some(&p.id) == id.as_ref());
        let its = find(&project).or_else(|| find(&open)).or(all.first());
        let project = its.map(|p| p.id.clone());
        let page = &mut self.prefs.skills;
        if (&page.env, &page.project) != (&env, &project) {
            (page.list, page.more) = (None, Vec::new());
        }
        (page.env, page.project, page.asked, page.error) = (env, project, false, None);
        cx.notify();
    }

    fn skills_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = &mut self.prefs.skills;
        page.asked = true;
        page.ask += 1;
        let (ask, env) = (page.ask, page.env.clone());
        let Some(project_id) = page.project.clone() else {
            return;
        };
        let again = std::mem::take(&mut page.again);
        let req = Request::ListSkills { project_id, again };
        self.request_to(&env, req, window, cx, move |app, reply, window, cx| {
            let page = &mut app.prefs.skills;
            if page.ask != ask {
                return;
            }
            match reply {
                Some(Ok(Response::Skills(list))) => {
                    let more = !page::waiting(&list).is_empty();
                    page.list = Some(list);
                    // The server holds the next answer back a moment, so this is no busy loop. It
                    // ends with the page: no more is asked for one that is not on show.
                    let shown = app.page == Page::Skills
                        && crate::windows::find(crate::settings_window::SETTINGS, cx).is_some();
                    if more && shown {
                        app.skills_ask(window, cx);
                    }
                }
                Some(Err(e)) => page.error = Some(sentence(e)),
                // The connection went: ask again once it is back.
                None => page.asked = false,
                Some(Ok(_)) => {}
            }
            cx.notify();
        });
    }

    /// Ask for new lists, not those the server kept.
    fn skills_refresh(&mut self, cx: &mut Context<Self>) {
        let page = &mut self.prefs.skills;
        (page.again, page.asked, page.error) = (true, false, None);
        cx.notify();
    }

    pub(crate) fn page_skills(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = &self.prefs.skills;
        let there = |p: &ProjectId| {
            let all = self.memory_projects(&page.env);
            all.iter().any(|q| q.id == *p)
        };
        if self.env(&page.env).is_none() || !page.project.as_ref().is_some_and(there) {
            let env = self.current_env().cfg.id.clone();
            let any = !self.memory_projects(&env).is_empty();
            if page.project.is_some() || any {
                self.skills_for(env, None, cx);
            }
        }
        let live = self.env(&self.prefs.skills.env);
        let live = live.is_some_and(|e| e.connected());
        // An older server ends the connection on a request it does not know.
        let offers = self.skill_servers.contains(&self.prefs.skills.env);
        if !self.prefs.skills.asked && live && offers {
            self.skills_ask(window, cx);
        }
        let tools = self.skills_tools(pal, cx);
        let page = &self.prefs.skills;
        let note = |text: String| {
            div()
                .mt(px(16.))
                .text_size(px(theme::text::MD))
                .text_color(pal.muted_fg)
                .child(text)
        };
        let body = div().child(tools);
        if live && !offers {
            let why = "Update the server to see its skills".into();
            return body.child(note(why)).into_any_element();
        }
        if let Some(e) = &page.error {
            return body.child(note(e.clone())).into_any_element();
        }
        let Some(list) = &page.list else {
            return body
                .map(|d| match (live, &page.project) {
                    (false, _) => d.child(note("Not connected".into())),
                    (true, None) => d.child(note("No projects".into())),
                    (true, Some(_)) => {
                        d.child(div().mt(px(16.)).child(spinner(pal, theme::glyph::MD)))
                    }
                })
                .into_any_element();
        };
        let project = page.project.as_ref().and_then(|id| self.project(id));
        let project = project.map(|p| p.name.clone()).unwrap_or_default();
        let find = page.find.read(cx).value();
        let groups = page::groups(list, &find);
        let answered = page::answered(list);
        let waiting = page::waiting(list);
        let held = page::held(list);
        let none = groups.is_empty() && waiting.is_empty();
        let groups = groups.into_iter().map(|(part, skills)| {
            let most = page.more.iter().find(|m| m.0 == part).map_or(ROWS, |m| m.1);
            let rest = skills.len().saturating_sub(most);
            let rows = skills.into_iter().take(most).enumerate();
            let rows = rows.map(|(ix, s)| skill_row(pal, part, ix, s, &answered, &held));
            div()
                .child(heading(&part.title(&project), pal))
                .child(card(pal, rows.collect()))
                .when(rest > 0, |d| {
                    d.child(
                        div().flex().mt(px(8.)).child(
                            Button::new(("skills-more", part as usize))
                                .small()
                                .label(format!("{rest} more"))
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    let more = &mut app.prefs.skills.more;
                                    more.retain(|m| m.0 != part);
                                    more.push((part, most + ROWS));
                                    cx.notify();
                                })),
                        ),
                    )
                })
        });
        let groups: Vec<_> = groups.collect();
        let asking = (!waiting.is_empty()).then(|| {
            let names: Vec<_> = waiting.iter().map(|p| label(*p)).collect();
            div()
                .mt(px(16.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(spinner(pal, theme::glyph::SM))
                .child(
                    div()
                        .text_size(px(theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!("Asking {}", names.join(", "))),
                )
        });
        let nothing = none.then(|| note(page::nothing(list, &find, &project)));
        let trust = (!held.is_empty()).then(|| {
            let names: Vec<_> = held.iter().map(|p| label(*p)).collect();
            note(format!(
                "Project skills need your trust in {}",
                names.join(", ")
            ))
        });
        // Who is not installed matters only to a "no".
        let silent = page::silent(list, none);
        body.children(trust)
            .children(groups)
            .children(nothing)
            .children(silent.into_iter().map(note))
            .children(asking)
            .into_any_element()
    }

    /// The computer, the project and the search.
    fn skills_tools(&self, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let page = &self.prefs.skills;
        let machine = self.env(&page.env).filter(|_| self.envs.len() > 1);
        let machine = machine.map(|e| {
            let app = cx.entity().downgrade();
            crate::picker::machine_button(
                app.clone(),
                e.cfg.id.clone(),
                crate::picker::machine_name(&e.cfg),
                false,
                pal.muted_fg,
                move |env, _, cx| {
                    app.update(cx, |a, cx| a.skills_for(env, None, cx)).ok();
                },
            )
        });
        let all = self.memory_projects(&page.env);
        let mine = page.project.as_ref();
        let mine = mine.and_then(|id| all.iter().find(|p| p.id == *id));
        let project = mine.map(|p| {
            let all: Vec<_> = all.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
            let (app, on, env) = (cx.entity().downgrade(), p.id.clone(), page.env.clone());
            Button::new("skills-project")
                .icon(icon("folder"))
                .label(p.name.clone())
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    all.iter().fold(menu.scrollable(true), |menu, (id, name)| {
                        let (app, pick, env) = (app.clone(), id.clone(), env.clone());
                        menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(*id == on)
                                .on_click(move |_, _, cx| {
                                    let (env, pick) = (env.clone(), Some(pick.clone()));
                                    app.update(cx, |a, cx| a.skills_for(env, pick, cx)).ok();
                                }),
                        )
                    })
                })
        });
        let search = icon("search")
            .with_size(Size::Size(px(theme::glyph::MD)))
            .text_color(pal.muted_fg);
        let asks = self.env(&page.env).is_some_and(|e| e.connected())
            && self.skill_servers.contains(&page.env);
        let refresh = Button::new("skills-refresh")
            .ghost()
            .icon(icon("refresh-cw"))
            .tooltip("Refresh")
            .disabled(!asks || page.project.is_none())
            .on_click(cx.listener(|app, _, _, cx| app.skills_refresh(cx)));
        div()
            .children(machine.map(|m| div().flex().mt(px(12.)).child(m)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .mt(px(12.))
                    .children(project)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(140.))
                            .child(Input::new(&page.find).prefix(search)),
                    )
                    .child(refresh),
            )
    }
}

/// A skill's name and line, and an icon per harness: bright if it can use it, pale if not.
fn skill_row(
    pal: &Palette,
    part: page::Part,
    ix: usize,
    s: &SkillInfo,
    answered: &[Provider],
    held: &[Provider],
) -> AnyElement {
    let icons = answered.iter().map(|p| {
        let state = s.uses.iter().find(|u| u.provider == *p).map(|u| u.state);
        let (colour, says) = match state {
            Some(SkillState::On) => (pal.foreground, "can use it"),
            Some(SkillState::Off) => (pal.muted_fg.opacity(0.35), "has it switched off"),
            Some(SkillState::Waits) => (pal.warning_fg, "waits for your yes"),
            None if part == page::Part::Project && held.contains(p) => {
                (pal.warning_fg, "needs your trust in the project first")
            }
            None => (pal.muted_fg.opacity(0.35), "does not have it"),
        };
        div()
            .id((
                "skill-use",
                (part as usize) * 100_000 + ix * 10 + *p as usize,
            ))
            .flex_none()
            .tooltip(tip(format!("{} {says}", label(*p))))
            .child(
                icon(glyph(*p))
                    .with_size(Size::Size(px(theme::glyph::MD)))
                    .text_color(colour),
            )
    });
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .min_h(px(46.))
        .px(px(16.))
        .py(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(theme::text::MD))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(s.name.clone()),
                )
                .children(page::line(s).map(|line| {
                    div()
                        .text_size(px(theme::text::SM))
                        .text_color(pal.muted_fg)
                        .truncate()
                        .child(line)
                })),
        )
        .children(icons)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::page;
    use crate::prefs::Page;
    use bunshn_protocol::{
        Provider, Request, Response, SkillFrom, SkillInfo, SkillList, SkillState, SkillUse,
        SkillsAsked,
    };
    use gpui_kit::{TestAppContext, VisualTestContext};

    #[gpui_kit::test]
    fn asks_until_no_harness_is_waiting_and_only_while_on_show(cx: &mut TestAppContext) {
        let (app, main) = crate::drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        app.update(main, |app, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.projects = vec![crate::drawn::project("p", "t1")];
            let env = app.envs[0].cfg.id.clone();
            app.project_env.insert(app.projects[0].id.clone(), env);
            app.open_settings(Page::Skills, cx);
        });
        main.run_until_parked();
        // An older server ends the connection on a request it does not know.
        assert!(asked.try_recv().is_err());
        app.update(main, |app, cx| {
            app.skill_servers.insert(app.envs[0].cfg.id.clone());
            cx.notify();
        });
        let window =
            main.update(|_, cx| crate::windows::find(crate::settings_window::SETTINGS, cx));
        let cx = &mut VisualTestContext::from_window(window.unwrap(), main);
        let list = |waiting| SkillList {
            skills: vec![SkillInfo {
                name: "deploy".into(),
                about: Some("Ship it".into()),
                from: SkillFrom::Project,
                path: None,
                uses: vec![SkillUse {
                    provider: Provider::ClaudeCode,
                    state: SkillState::On,
                }],
            }],
            asked: vec![
                SkillsAsked {
                    provider: Provider::ClaudeCode,
                    failed: None,
                    waiting: false,
                    closed: false,
                },
                SkillsAsked {
                    provider: Provider::Grok,
                    failed: None,
                    waiting,
                    closed: false,
                },
            ],
        };
        // How often it asked, with these answers in turn.
        let agains = std::cell::RefCell::new(Vec::new());
        let answer = |waits: &[bool], cx: &mut VisualTestContext| {
            let mut asks = 0;
            cx.run_until_parked();
            while let Ok(cmd) = asked.try_recv() {
                let got = match cmd.req {
                    Request::ListSkills { again, .. } => {
                        agains.borrow_mut().push(again);
                        asks += 1;
                        Response::Skills(list(waits.get(asks - 1) == Some(&true)))
                    }
                    _ => Response::Ok,
                };
                let _ = cmd.reply.try_send(Ok(got));
                cx.run_until_parked();
            }
            asks
        };
        assert_eq!(answer(&[true, true], cx), 3);
        app.update(cx, |app, _| {
            let list = app.prefs.skills.list.as_ref().unwrap();
            assert!(page::waiting(list).is_empty());
        });
        // Refresh asks for new lists once; the asks for the rest do not.
        agains.borrow_mut().clear();
        app.update(cx, |app, cx| app.skills_refresh(cx));
        assert_eq!(answer(&[true], cx), 2);
        assert_eq!(*agains.borrow(), [true, false]);
        // Left while one is still waiting: the answer asks for no more.
        app.update(cx, |app, cx| app.show_page(Page::Skills, cx));
        cx.run_until_parked();
        let cmd = std::iter::from_fn(|| asked.try_recv().ok())
            .find(|c| matches!(c.req, Request::ListSkills { .. }))
            .expect("asked again when the page is opened");
        app.update(cx, |app, cx| app.show_page(Page::General, cx));
        let _ = cmd.reply.try_send(Ok(Response::Skills(list(true))));
        assert_eq!(answer(&[], cx), 0);
    }
}
