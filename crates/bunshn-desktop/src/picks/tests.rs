use crate::msgbox::Seat;
use bunshn_protocol::{
    ChildOf, Effort, EffortLevel, EphemeralEvent, ExtraMode, HarnessInfo, HarnessModel, MessageTo,
    PermissionMode, ProjectId, Provider, QueuedPrompt, Request, Response, RunDefaults, RunsWith,
    Thread, ThreadId, ThreadSetup, ThreadStatus, Unsent,
};
use gpui_kit::{ClipboardItem, Entity, TestAppContext, VisualTestContext};

use super::MAX_PASTED;
use crate::drawn::{app, project, working};
use crate::net::{Cmd, NetEvent, Status};
use crate::{BunshnApp, settings::Settings};

type Asked = async_channel::Receiver<Cmd>;

fn model(
    id: &str,
    efforts: &[Effort],
    default: Option<Effort>,
    extra: Option<bool>,
) -> HarnessModel {
    let level = |e: &Effort| EffortLevel {
        effort: *e,
        word: String::new(),
    };
    HarnessModel {
        id: id.into(),
        name: id.into(),
        efforts: Some(efforts.iter().map(level).collect()),
        default_effort: default,
        extra: extra.map(|replaces_effort| ExtraMode {
            name: "Ultra".into(),
            note: "Does more.".into(),
            replaces_effort,
        }),
    }
}

fn models() -> Vec<HarnessModel> {
    use Effort::{High, Max, Medium};
    vec![
        model("big", &[Medium, High, Max], Some(Medium), Some(false)),
        model("none", &[], None, None),
        model("high", &[Medium, High], Some(High), Some(true)),
    ]
}

fn ready(app: &mut BunshnApp, ix: usize) -> Asked {
    let (cmds, asked) = async_channel::unbounded();
    let env = &mut app.envs[ix];
    env.cmds = cmds;
    env.status = Status::Connected;
    let installed = |provider| HarnessInfo {
        provider,
        path: String::new(),
        version: Some("1".into()),
    };
    env.harnesses = Some(vec![
        installed(Provider::ClaudeCode),
        installed(Provider::Codex),
    ]);
    asked
}

/// One computer with a project "p" whose idle thread "t1" is open.
fn setup(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext, Asked) {
    let (app, cx) = app(cx);
    cx.executor().allow_parking();
    let asked = app.update_in(cx, |app, window, cx| {
        let asked = ready(app, 0);
        let env = app.envs[0].cfg.id.clone();
        app.put_project(env, project("p", "t1"));
        app.threads = vec![Thread {
            status: ThreadStatus::Idle,
            ..working(1)
        }]
        .into();
        app.select(ThreadId("t1".into()), window, cx);
        app.loading = false;
        asked
    });
    cx.run_until_parked();
    while asked.try_recv().is_ok() {}
    (app, cx, asked)
}

fn hear(app: &Entity<BunshnApp>, ix: usize, runs: RunDefaults, cx: &mut VisualTestContext) {
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[ix].cfg.id.clone();
        let event = EphemeralEvent::RunDefaults(runs);
        app.apply(env, NetEvent::Ephemeral(event), window, cx);
    });
}

fn listed(
    app: &Entity<BunshnApp>,
    p: Provider,
    list: Vec<HarnessModel>,
    cx: &mut VisualTestContext,
) {
    app.update(cx, |app, _| app.envs[0].lists = vec![(p, Some(list))]);
}

/// The requests so far, those that change something or send something. `answer` answers each.
fn sent(
    asked: &Asked,
    cx: &mut VisualTestContext,
    answer: impl Fn(&Request) -> Option<Response>,
) -> Vec<Request> {
    let mut all = Vec::new();
    let mut quiet = 0;
    while quiet < 20 {
        cx.run_until_parked();
        match asked.try_recv() {
            Ok(cmd) => {
                quiet = 0;
                if let Some(a) = answer(&cmd.req) {
                    let _ = cmd.reply.try_send(Ok(a));
                } else {
                    std::mem::forget(cmd.reply);
                }
                let noise = matches!(
                    cmd.req,
                    Request::SetUnsent(_)
                        | Request::HarnessDefault { .. }
                        | Request::ListModels { .. }
                        | Request::GetTimeline { .. }
                        | Request::MarkRead { .. }
                        | Request::ListAgents { .. }
                );
                if !noise {
                    all.push(cmd.req);
                }
            }
            Err(_) => {
                quiet += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
    all
}

fn draft(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> RunsWith {
    app.update(cx, |app, _| {
        let d = app.draft.as_ref().unwrap();
        RunsWith {
            provider: d.provider,
            model: d.model.clone(),
            effort: d.effort,
            extra: d.extra,
        }
    })
}

fn runs(model: &str, effort: Option<Effort>, extra: bool) -> RunsWith {
    RunsWith {
        provider: Provider::ClaudeCode,
        model: Some(model.into()),
        effort,
        extra,
    }
}

fn type_in(app: &Entity<BunshnApp>, text: &str, cx: &mut VisualTestContext) {
    let text = text.to_owned();
    app.update_in(cx, |app, window, cx| {
        app.input.update(cx, |i, cx| i.set_value(text, window, cx));
    });
}

#[gpui_kit::test]
fn each_computer_has_its_own_lists(cx: &mut TestAppContext) {
    let (app, cx, here) = setup(cx);
    let there = app.update(cx, |app, cx| {
        let mut far = crate::start_env(
            crate::env::EnvConfig {
                id: "far".into(),
                name: "far".into(),
                kind: crate::env::Kind::Local,
            },
            &std::env::temp_dir(),
            &app.net_tx.clone(),
            cx,
        );
        far.status = Status::Connected;
        app.envs.push(far);
        ready(app, 1)
    });
    hear(&app, 0, RunDefaults::default(), cx);
    hear(&app, 1, RunDefaults::default(), cx);
    for (ix, asked, id) in [(0, &here, "mine"), (1, &there, "theirs")] {
        app.update(cx, |app, cx| {
            let env = app.envs[ix].cfg.id.clone();
            app.fetch_list(&env, Provider::ClaudeCode, cx);
            app.fetch_list(&env, Provider::ClaudeCode, cx);
        });
        let list = vec![model(id, &[], None, None)];
        let got = sent(asked, cx, |_| Some(Response::HarnessModels(list.clone())));
        let want = Request::HarnessModels {
            provider: Provider::ClaudeCode,
        };
        assert_eq!(got, [want], "asked once");
    }
    app.update(cx, |app, _| {
        let has = |ix: usize, id| app.envs[ix].model(Provider::ClaudeCode, Some(id)).is_some();
        assert!(has(0, "mine") && !has(0, "theirs"));
        assert!(has(1, "theirs") && !has(1, "mine"));
    });
}

#[gpui_kit::test]
fn an_older_server_is_sent_nothing_new(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    app.update(cx, |app, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.fetch_list(&env, Provider::ClaudeCode, cx);
        app.set_extra(&Seat::Main, true, cx);
        app.remember_paste(&MessageTo::Thread(ThreadId("t1".into())), "Opus".into());
        assert!(app.extra_switch(&Seat::Main).is_none());
    });
    type_in(&app, "Opus", cx);
    app.update_in(cx, |app, window, cx| app.send(window, cx));
    let got = sent(&asked, cx, |_| None);
    assert!(matches!(got[..], [Request::SendPrompt { .. }]), "{got:?}");
}

#[test]
fn older_settings_files_still_load() {
    let old = r#"{"default_models":{"claude":"opus"},"last_model":"haiku","version":1}"#;
    let s: Settings = serde_json::from_str(old).unwrap();
    assert!(s.default_efforts.is_empty() && s.default_extras.is_empty());
    assert_eq!(s.default_models["claude"], "opus");
}

#[gpui_kit::test]
fn a_new_thread_starts_with_the_projects_default_else_yours(cx: &mut TestAppContext) {
    let (app, cx, _asked) = setup(cx);
    app.update(cx, |app, _| {
        let s = &mut app.settings;
        s.default_models.insert("claude".into(), "big".into());
        s.default_efforts.insert("claude".into(), Effort::High);
        s.default_extras.insert("claude".into());
    });
    hear(&app, 0, RunDefaults::default(), cx);
    let start = |cx: &mut VisualTestContext| {
        app.update_in(cx, |app, window, cx| {
            app.start_draft(ProjectId("p".into()), window, cx)
        });
    };
    start(cx);
    assert_eq!(draft(&app, cx), runs("big", Some(Effort::High), true));
    // The model picked last is not remembered.
    app.update(cx, |app, cx| {
        app.set_options(&Seat::Main, Some(Some("high".into())), None, cx)
    });
    start(cx);
    assert_eq!(draft(&app, cx).model.as_deref(), Some("big"));

    let theirs = runs("none", Some(Effort::Low), false);
    let told = RunDefaults {
        projects: vec![(ProjectId("p".into()), theirs.clone())],
        ..RunDefaults::default()
    };
    hear(&app, 0, told, cx);
    start(cx);
    assert_eq!(draft(&app, cx), theirs);
}

#[gpui_kit::test]
fn the_button_says_what_will_run(cx: &mut TestAppContext) {
    let (app, cx, _asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    listed(&app, Provider::ClaudeCode, models(), cx);
    let label = |model: &str, effort, extra, cx: &mut VisualTestContext| {
        let model = model.to_owned();
        let runs = RunDefaults {
            extra: if extra {
                vec![ThreadId("t1".into())]
            } else {
                Vec::new()
            },
            ..RunDefaults::default()
        };
        hear(&app, 0, runs, cx);
        app.update(cx, |app, _| {
            app.threads[0].model = Some(model);
            app.threads[0].effort = effort;
            app.pick_label(&app.cview().unwrap(), &Seat::Main)
        })
    };
    let l = |rest: &str| format!("Claude Code \u{b7} {rest}");
    assert_eq!(
        label("big", None, false, cx),
        l("big \u{b7} Default (Medium)")
    );
    assert_eq!(label("none", Some(Effort::Max), false, cx), l("none"));
    assert_eq!(
        label("high", Some(Effort::Max), false, cx),
        l("high \u{b7} High")
    );
    assert_eq!(
        label("big", Some(Effort::High), true, cx),
        l("big \u{b7} High \u{b7} Ultra")
    );
    assert_eq!(
        label("high", Some(Effort::Medium), true, cx),
        l("high \u{b7} Ultra")
    );
}

#[gpui_kit::test]
fn the_switch_shows_only_for_a_model_that_has_the_mode(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    listed(&app, Provider::ClaudeCode, models(), cx);
    let shown = |model: &str, cx: &mut VisualTestContext| {
        let model = model.to_owned();
        app.update(cx, |app, _| {
            app.threads[0].model = Some(model);
            app.extra_switch(&Seat::Main).is_some()
        })
    };
    assert!(shown("big", cx));
    assert!(!shown("none", cx) && !shown("unlisted", cx));
    app.update(cx, |app, cx| app.set_extra(&Seat::Main, true, cx));
    let want = Request::SetThreadExtra {
        thread_id: ThreadId("t1".into()),
        on: true,
    };
    assert_eq!(sent(&asked, cx, |_| None), [want]);
}

#[gpui_kit::test]
fn what_was_pasted_is_told_before_the_prompt(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    let to = MessageTo::Thread(ThreadId("t1".into()));
    app.update(cx, |app, _| app.remember_paste(&to, "use Opus".into()));
    type_in(&app, "they said: use Opus", cx);
    app.update_in(cx, |app, window, cx| app.send(window, cx));
    let got = sent(&asked, cx, |_| Some(Response::Ok));
    let [Request::NotTyped { texts }, Request::SendPrompt { .. }] = &got[..] else {
        panic!("{got:?}");
    };
    assert_eq!(texts, &["use Opus"]);
    // Once.
    type_in(&app, "again", cx);
    app.update_in(cx, |app, window, cx| app.send(window, cx));
    let got = sent(&asked, cx, |_| Some(Response::Ok));
    assert!(matches!(got[..], [Request::SendPrompt { .. }]), "{got:?}");
}

#[gpui_kit::test]
fn a_paste_over_the_limit_goes_uncut_and_the_prompt_still_goes(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    let to = MessageTo::Thread(ThreadId("t1".into()));
    let long = "A sentence. ".repeat(100_000);
    app.update(cx, |app, _| app.remember_paste(&to, long.clone()));
    type_in(&app, "go", cx);
    app.update_in(cx, |app, window, cx| app.send(window, cx));
    let mut got = Vec::new();
    cx.run_until_parked();
    while let Ok(cmd) = asked.try_recv() {
        let answer = match cmd.req {
            Request::NotTyped { .. } => Err("too much".into()),
            _ => Ok(Response::Ok),
        };
        let _ = cmd.reply.try_send(answer);
        got.push(cmd.req);
        cx.run_until_parked();
    }
    let told = got.iter().position(
        |r| matches!(r, Request::NotTyped { texts } if texts == std::slice::from_ref(&long)),
    );
    let went = got
        .iter()
        .position(|r| matches!(r, Request::SendPrompt { .. }));
    assert!(told.is_some() && told < went, "told uncut, then sent");
    app.update(cx, |app, _| {
        assert!(app.error.is_none());
        // Refused once is enough: the next message is not held against it.
        assert!(app.pasted.is_empty());
    });
}

#[gpui_kit::test]
fn many_pastes_are_each_told_as_they_are(cx: &mut TestAppContext) {
    let (app, cx, _asked) = setup(cx);
    let to = MessageTo::Thread(ThreadId("t1".into()));
    app.update(cx, |app, _| {
        for i in 0..200 {
            app.remember_paste(&to, format!("text {i}."));
        }
        let kept = &app.pasted[&to];
        // One more than the server takes, so that it refuses; none put together.
        assert_eq!(kept.len(), MAX_PASTED.0 + 1);
        assert_eq!(kept.last().unwrap(), "text 199.");
    });
}

#[gpui_kit::test]
fn a_new_thread_has_its_switch_before_the_first_prompt(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    app.update_in(cx, |app, window, cx| {
        app.start_draft(ProjectId("p".into()), window, cx);
        app.set_effort(&Seat::Main, Some(Effort::High), cx);
        app.set_extra(&Seat::Main, true, cx);
    });
    type_in(&app, "build it", cx);
    app.update_in(cx, |app, window, cx| app.send(window, cx));
    let made = Thread {
        status: ThreadStatus::Idle,
        ..working(2)
    };
    let got = sent(&asked, cx, |r| match r {
        Request::CreateThread { .. } => Some(Response::Thread(made.clone())),
        _ => Some(Response::Ok),
    });
    let t2 = ThreadId("t2".into());
    let got: Vec<_> = got
        .iter()
        .filter(|r| {
            matches!(
                r,
                Request::CreateThread { .. }
                    | Request::SetThreadEffort { .. }
                    | Request::SetThreadExtra { .. }
                    | Request::SendPrompt { .. }
            )
        })
        .collect();
    let [
        Request::CreateThread { title, .. },
        Request::SetThreadEffort { effort, .. },
        Request::SetThreadExtra {
            thread_id,
            on: true,
        },
        Request::SendPrompt { .. },
    ] = &got[..]
    else {
        panic!("{got:?}");
    };
    assert_eq!(
        (title.as_str(), *effort, thread_id),
        ("build it", Some(Effort::High), &t2)
    );
}

#[gpui_kit::test]
fn a_new_harness_gets_your_defaults(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    app.update_in(cx, |app, window, cx| {
        app.settings
            .default_efforts
            .insert("codex".into(), Effort::Low);
        app.settings.default_extras.insert("codex".into());
        app.set_harness(&Seat::Main, Provider::Codex, window, cx);
    });
    let got = sent(&asked, cx, |_| Some(Response::Ok));
    assert!(
        matches!(
            got[..],
            [
                Request::SetThreadProvider { .. },
                Request::SetThreadEffort {
                    effort: Some(Effort::Low),
                    ..
                },
                Request::SetThreadExtra { on: true, .. },
            ]
        ),
        "{got:?}"
    );
}

#[gpui_kit::test]
fn a_project_default_is_kept_and_cleared_on_its_server(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    app.update(cx, |app, cx| {
        app.open_project = Some(ProjectId("p".into()));
        app.set_project_runs(Some(runs("big", Some(Effort::High), false)), cx);
        let kept = app.project_runs(&ProjectId("p".into()));
        assert_eq!(kept.unwrap().model.as_deref(), Some("big"));
        app.set_project_runs(None, cx);
    });
    let got = sent(&asked, cx, |_| Some(Response::Ok));
    assert!(
        matches!(
            got[..],
            [
                Request::SetProjectRuns { runs: Some(_), .. },
                Request::SetProjectRuns { runs: None, .. },
            ]
        ),
        "{got:?}"
    );
}

/// What a message box holds when it comes from storage or another device.
fn from_elsewhere(app: &Entity<BunshnApp>, to: MessageTo, text: &str, cx: &mut VisualTestContext) {
    let u = Unsent {
        text: text.into(),
        ..Unsent::nothing(to)
    };
    app.update_in(cx, |app, window, cx| {
        app.unsent_changed(u, true, window, cx)
    });
}

fn send_and_see(app: &Entity<BunshnApp>, asked: &Asked, cx: &mut VisualTestContext) -> Vec<String> {
    app.update_in(cx, |app, window, cx| app.send(window, cx));
    let got = sent(asked, cx, |_| Some(Response::Ok));
    match &got[..] {
        [Request::NotTyped { texts }, Request::SendPrompt { .. }] => texts.clone(),
        [Request::SendPrompt { .. }] => Vec::new(),
        _ => panic!("{got:?}"),
    }
}

#[gpui_kit::test]
fn a_switch_that_is_not_known_is_off(cx: &mut TestAppContext) {
    let (app, cx, _asked) = setup(cx);
    app.update(cx, |app, _| {
        app.settings
            .default_models
            .insert("claude".into(), "big".into());
        app.settings.default_extras.insert("claude".into());
    });
    hear(&app, 0, RunDefaults::default(), cx);
    let to = MessageTo::New(ProjectId("p".into()));
    let kept = |cx: &mut VisualTestContext| {
        app.update(cx, |app, _| {
            serde_json::to_value(&app.settings).unwrap()["draft_extras"].to_string()
        })
    };
    let start = |cx: &mut VisualTestContext| {
        app.update_in(cx, |app, window, cx| {
            app.start_draft(ProjectId("p".into()), window, cx)
        });
    };
    // As after a restart: the text is there, what was set for it is not known.
    let u = Unsent {
        text: "hi".into(),
        setup: Some(ThreadSetup {
            provider: Provider::ClaudeCode,
            model: Some("big".into()),
            permission_mode: PermissionMode::Default,
            effort: None,
            worktree: false,
            base: None,
        }),
        ..Unsent::nothing(to.clone())
    };
    app.update(cx, |app, _| app.unsent.texts.insert(to.clone(), u));
    start(cx);
    assert!(!draft(&app, cx).extra);
    // What is set is kept on this computer.
    app.update(cx, |app, cx| app.set_extra(&Seat::Main, true, cx));
    assert!(kept(cx).contains("\"p\""), "{}", kept(cx));
    app.update(cx, |app, cx| app.set_extra(&Seat::Main, false, cx));
    assert!(!kept(cx).contains("\"p\""), "{}", kept(cx));
}

#[gpui_kit::test]
fn what_comes_back_is_not_typed_until_replaced(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    let to = MessageTo::Thread(ThreadId("t1".into()));
    // As it is typed on another device.
    from_elsewhere(&app, to.clone(), "use", cx);
    from_elsewhere(&app, to.clone(), "use Opus", cx);
    type_in(&app, "use Opus, and test", cx);
    assert_eq!(send_and_see(&app, &asked, cx), ["use Opus"]);
    // Emptied: what follows is the user's.
    from_elsewhere(&app, to.clone(), "use Fable", cx);
    type_in(&app, "", cx);
    app.update(cx, |app, cx| app.save_unsent(cx));
    type_in(&app, "use Fable", cx);
    assert!(send_and_see(&app, &asked, cx).is_empty());
}

#[gpui_kit::test]
fn what_was_stored_is_not_typed(cx: &mut TestAppContext) {
    use bunshn_client::here::{Here, Store, Text};
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    let dir = std::env::temp_dir().join(format!("bunshn-d20-{}", std::process::id()));
    let to = MessageTo::Child(ChildOf::Side(ThreadId("t1".into())));
    let now = Unsent {
        text: "use Opus".into(),
        ..Unsent::nothing(to.clone())
    };
    let here = Here {
        texts: vec![Text {
            env: "local".into(),
            had: Unsent::nothing(to.clone()),
            now,
        }],
        files: Vec::new(),
    };
    let store = Store::open(&dir).store.unwrap();
    store.write(1, &here, &[]);
    drop(store);
    app.update(cx, |app, _| {
        app.load_unsent(&dir);
        assert_eq!(app.came[&to], ["use Opus"]);
    });
    drop(asked);
}

#[gpui_kit::test]
fn a_paste_into_a_waiting_prompt_is_told(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    let id = ThreadId("t1".into());
    app.update_in(cx, |app, window, cx| {
        app.threads[0].status = ThreadStatus::Working;
        let p = |n: i64| QueuedPrompt {
            thread_id: id.clone(),
            id: n,
            text: "old".into(),
            user: true,
        };
        app.queue_changed(id.clone(), vec![p(1), p(2)], window, cx);
        app.edit_queued(p(2), window, cx);
    });
    cx.run_until_parked();
    cx.write_to_clipboard(ClipboardItem::new_string("use Opus".into()));
    #[cfg(target_os = "macos")]
    cx.simulate_keystrokes("cmd-v");
    #[cfg(not(target_os = "macos"))]
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    app.update_in(cx, |app, window, cx| app.save_queued(window, cx));
    let got = sent(&asked, cx, |_| Some(Response::Ok));
    let [
        Request::NotTyped { texts },
        Request::EditQueuedPrompt { text, .. },
    ] = &got[..]
    else {
        panic!("{got:?}");
    };
    assert_eq!(texts, &["use Opus"]);
    assert!(text.contains("use Opus"), "{text}");
}

#[gpui_kit::test]
fn a_failed_list_is_asked_again_when_the_picker_opens(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    let lists = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let mut n = 0;
        while let Ok(cmd) = asked.try_recv() {
            if let Request::HarnessModels {
                provider: Provider::ClaudeCode,
            } = cmd.req
            {
                n += 1;
                let _ = cmd.reply.try_send(Err("no".into()));
            } else {
                std::mem::forget(cmd.reply);
            }
        }
        cx.run_until_parked();
        n
    };
    let open = |cx: &mut VisualTestContext| {
        app.update_in(cx, |app, window, cx| app.open_model_pick(window, cx));
    };
    open(cx);
    assert_eq!(lists(cx), 1);
    open(cx);
    assert_eq!(lists(cx), 0, "not within 30 s");
    app.update(cx, |app, _| {
        let long_ago = std::time::Instant::now() - std::time::Duration::from_secs(31);
        app.envs[0].failed.iter_mut().for_each(|f| f.1 = long_ago);
    });
    cx.run_until_parked();
    assert_eq!(lists(cx), 0, "not by itself");
    open(cx);
    assert_eq!(lists(cx), 1);
}
