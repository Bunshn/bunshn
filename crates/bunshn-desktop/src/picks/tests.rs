use bunshn_protocol::{
    Effort, EffortLevel, EphemeralEvent, ExtraMode, HarnessInfo, HarnessModel, MessageTo,
    ProjectId, Provider, Request, Response, RunDefaults, RunsWith, Thread, ThreadId, ThreadStatus,
};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};

use super::{MAX_PASTED, pasted_bounded};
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
        }];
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
        app.set_extra(true, cx);
        app.remember_paste(&MessageTo::Thread(ThreadId("t1".into())), "Opus".into());
        assert!(app.extra_switch().is_none());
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
        app.set_options(Some(Some("high".into())), None, cx)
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
            app.pick_label(&app.cview().unwrap())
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
            app.extra_switch().is_some()
        })
    };
    assert!(shown("big", cx));
    assert!(!shown("none", cx) && !shown("unlisted", cx));
    app.update(cx, |app, cx| app.set_extra(true, cx));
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

#[test]
fn what_is_told_as_pasted_is_never_refused() {
    let within = |texts: &[String]| {
        texts.len() <= MAX_PASTED.0 && texts.iter().map(String::len).sum::<usize>() <= MAX_PASTED.1
    };
    let many: Vec<String> = (0..200).map(|i| format!("text {i}.")).collect();
    let got = pasted_bounded(many);
    assert!(within(&got));
    assert!(got.concat().contains("text 199."), "merged, not dropped");
    let long = "A sentence. ".repeat(200_000);
    let got = pasted_bounded(vec![long, "kept?".into()]);
    assert!(
        within(&got) && got[0].ends_with('.'),
        "cut after a sentence"
    );
    assert!(within(&pasted_bounded(vec!["\u{e9}".repeat(1 << 20)])));
}

#[gpui_kit::test]
fn a_new_thread_has_its_switch_before_the_first_prompt(cx: &mut TestAppContext) {
    let (app, cx, asked) = setup(cx);
    hear(&app, 0, RunDefaults::default(), cx);
    app.update_in(cx, |app, window, cx| {
        app.start_draft(ProjectId("p".into()), window, cx);
        app.set_effort(Some(Effort::High), cx);
        app.set_extra(true, cx);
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
        app.set_harness(Provider::Codex, window, cx);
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
