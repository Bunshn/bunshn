//! The one sheet for harness, model, effort and extra mode (D20).

use bunshn_protocol::{
    Effort, EffortLevel, ExtraMode, HarnessModel, ModelInfo, RunDefaults, RunsWith,
};

use super::*;

fn model(id: &str, efforts: &[Effort], extra: Option<bool>) -> HarnessModel {
    let level = |e: &Effort| EffortLevel {
        effort: *e,
        word: String::new(),
    };
    HarnessModel {
        id: id.into(),
        name: id.to_uppercase(),
        efforts: Some(efforts.iter().map(level).collect()),
        default_effort: efforts.first().copied(),
        extra: extra.map(|replaces_effort| ExtraMode {
            name: "Ultra".into(),
            note: "Hands work to sub-agents.".into(),
            replaces_effort,
        }),
    }
}

/// Claude's own choice is `opus`, which has the mode; `haiku` has no levels.
fn claude() -> Vec<HarnessModel> {
    use Effort::{High, Max};
    vec![
        model("opus", &[High, Max], Some(false)),
        model("haiku", &[], None),
        model("fable", &[High], Some(true)),
    ]
}

fn project_runs(runs: Option<RunsWith>) -> RunDefaults {
    RunDefaults {
        projects: runs
            .map(|r| (ProjectId("p".into()), r))
            .into_iter()
            .collect(),
        ..RunDefaults::default()
    }
}

fn says(phone: &Phone, runs: RunDefaults) {
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::RunDefaults(runs)));
}

/// Answer what was asked about harnesses: `opus` is Claude's own, and `list` its models.
fn answer(phone: &Phone, list: &[HarnessModel]) -> Vec<Request> {
    let mut all = Vec::new();
    while let Ok((id, req)) = phone.requests.try_recv() {
        let r = match &req {
            Request::HarnessDefault { .. } => Response::DefaultModel {
                model: Some(ModelInfo {
                    id: "opus".into(),
                    name: "OPUS".into(),
                }),
                effort: Some("high".into()),
            },
            Request::HarnessModels { .. } => Response::HarnessModels(list.to_vec()),
            Request::ListHarnesses => Response::Harnesses(vec![]),
            _ => {
                all.push(req);
                continue;
            }
        };
        all.push(req);
        // An empty list of harnesses would make every one missing.
        if !matches!(r, Response::Harnesses(_)) {
            phone.hear(NetMsg::Response(id, Ok(r)));
        }
    }
    all
}

/// The new thread of "p" open, the server's lists known.
fn draft(runs: Option<RunsWith>) -> Phone {
    let phone = Phone::new(vec![]);
    says(&phone, project_runs(runs));
    phone.core.new_thread(Some("p".into()));
    answer(&phone, &claude());
    phone
}

fn names(phone: &Phone, part: Part) -> Vec<String> {
    let picks = phone.core.picks(part, String::new());
    picks.into_iter().map(|p| p.name).collect()
}

fn choose(phone: &Phone, part: Part, name: &str) {
    let picks = phone.core.picks(part, String::new());
    let its = picks.iter().find(|p| p.name == name);
    let id = its
        .unwrap_or_else(|| panic!("{name} in {picks:?}"))
        .id
        .clone();
    phone.core.pick(part, id);
}

fn on(phone: &Phone, part: Part) -> String {
    let picks = phone.core.picks(part, String::new()).into_iter();
    let on: Vec<_> = picks.filter(|p| p.on).map(|p| p.name).collect();
    on.join(" ")
}

fn agent(phone: &Phone) -> String {
    phone.chat().setup.unwrap().agent
}

#[test]
fn the_effort_row_and_the_switch_are_of_the_model() {
    let phone = draft(None);
    let core = &phone.core;
    assert_eq!(names(&phone, Part::Model)[1..], ["OPUS", "HAIKU", "FABLE"]);
    assert_eq!(
        names(&phone, Part::Effort),
        ["Default (High)", "High", "Max"]
    );
    assert_eq!(agent(&phone), "Claude Code · OPUS · Default (High)");
    let extra = core.thinks().extra.unwrap();
    assert_eq!((&*extra.name, extra.on), ("Ultra", false));
    core.pick(Part::Extra, "true".into());
    choose(&phone, Part::Effort, "Max");
    assert!(core.thinks().extra.unwrap().on);
    assert_eq!(agent(&phone), "Claude Code · OPUS · Max · Ultra");

    // A level it lacks runs the next lower one; a mode that replaces the effort greys them.
    choose(&phone, Part::Model, "FABLE");
    assert_eq!(on(&phone, Part::Effort), "High");
    assert!(core.picks(Part::Effort, "".into()).iter().all(|p| !p.free));
    assert_eq!(agent(&phone), "Claude Code · FABLE · Ultra");

    choose(&phone, Part::Model, "HAIKU");
    let thinks = core.thinks();
    assert!(!thinks.row && thinks.extra.is_none());
    assert_eq!(agent(&phone), "Claude Code · HAIKU");

    // Another harness starts without effort and switch.
    choose(&phone, Part::Model, "OPUS");
    choose(&phone, Part::Harness, "Codex");
    choose(&phone, Part::Harness, "Claude Code");
    assert_eq!(on(&phone, Part::Effort), "Default (High)");
    assert!(!core.thinks().extra.unwrap().on);
    core.quick_open();
    assert!(
        core.thinks().extra.is_none(),
        "quick dictation has no switch"
    );
}

/// It never says `RunDefaults`, and ends the connection on the new requests.
#[test]
fn an_older_server_is_asked_nothing_new() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    core.new_thread(None);
    let mut asked = answer(&phone, &claude());
    core.ask_picks(Part::Harness);
    asked.extend(answer(&phone, &claude()));
    let new = |r: &Request| {
        matches!(
            r,
            Request::HarnessModels { .. } | Request::SetThreadExtra { .. }
        )
    };
    assert!(!asked.iter().any(new), "{asked:?}");
    let all = ["Default", "Low", "Medium", "High", "Extra high", "Max"];
    assert_eq!(names(&phone, Part::Effort), all);
    let thinks = core.thinks();
    assert!(thinks.row && thinks.extra.is_none());
    core.pick(Part::Extra, "true".into());
    core.typed("Fix it".into());
    core.send();
    let mut asked = answer(&phone, &[]);
    asked.retain(|r| !matches!(r, Request::SetUnsent(_)));
    assert!(matches!(&asked[..], [Request::StartThread(_)]), "{asked:?}");
}

#[test]
fn a_new_thread_starts_with_the_projects_default() {
    let runs = RunsWith {
        provider: Provider::Codex,
        model: Some("gpt".into()),
        effort: Some(Effort::Low),
        extra: false,
    };
    let setup = |p: &Phone| {
        let me = lock(&p.core.inner);
        let s = me.state.setup(&MessageTo::New(ProjectId("p".into())));
        let s = s.unwrap();
        (s.provider, s.model, s.effort)
    };
    let with = draft(Some(runs));
    let low = Some(Effort::Low);
    assert_eq!(setup(&with), (Provider::Codex, Some("gpt".into()), low));
    // Without one, as the project's newest thread.
    assert_eq!(setup(&draft(None)), (Provider::ClaudeCode, None, None));
}

#[test]
fn the_switch_is_set_before_the_first_prompt() {
    let runs = RunsWith {
        provider: Provider::ClaudeCode,
        model: Some("opus".into()),
        effort: Some(Effort::Max),
        extra: true,
    };
    let phone = draft(Some(runs));
    let core = &phone.core;
    let mut made = thread("new", "p", 9);
    let ok = |id, r| phone.hear(NetMsg::Response(id, Ok(r)));
    let next = || {
        let (mut asked, id) = phone.asked();
        asked.retain(|r| !matches!(r, Request::SetUnsent(_)));
        assert_eq!(asked.len(), 1, "{asked:?}");
        (asked.remove(0), id)
    };
    core.typed("Fix it".into());
    core.send();
    let (first, id) = next();
    assert!(matches!(first, Request::CreateThread { .. }), "{first:?}");
    made.model = Some("opus".into());
    ok(id, Response::Thread(made.clone()));
    let thread_id = tid("new");
    let (effort, id) = next();
    let max = Request::SetThreadEffort {
        thread_id: thread_id.clone(),
        effort: Some(Effort::Max),
    };
    assert_eq!(effort, max);
    ok(id, Response::Ok);
    let (switch, id) = next();
    let on = Request::SetThreadExtra {
        thread_id: thread_id.clone(),
        on: true,
    };
    assert_eq!(switch, on);
    ok(id, Response::Ok);
    let (prompt, id) = next();
    let text = Request::SendPrompt {
        thread_id: thread_id.clone(),
        text: "Fix it".into(),
    };
    assert_eq!(prompt, text);
    ok(id, Response::Ok);
    assert_eq!(lock(&core.inner).state.open, Some(to("new")));

    // A step that fails leaves no half-made thread, and the text in its box.
    core.new_thread(Some("p".into()));
    answer(&phone, &claude());
    core.typed("Again".into());
    core.send();
    let (_, id) = next();
    ok(id, Response::Thread(made));
    let (_, id) = next();
    let (code, message) = (ErrorCode::Internal, "no".to_owned());
    phone.hear(NetMsg::Response(id, Err(ProtoError { code, message })));
    let asked = answer(&phone, &[]);
    assert!(
        asked.contains(&Request::DeleteThread { thread_id }),
        "{asked:?}"
    );
    assert_eq!(core.text(), "Again");
}

#[test]
fn an_open_thread_is_switched_on_the_server() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    says(&phone, RunDefaults::default());
    core.open("a".into());
    answer(&phone, &claude());
    core.pick(Part::Extra, "true".into());
    let on = Request::SetThreadExtra {
        thread_id: tid("a"),
        on: true,
    };
    assert!(answer(&phone, &[]).contains(&on));
    // It counts once the server says so.
    assert!(!core.thinks().extra.unwrap().on);
    says(
        &phone,
        RunDefaults {
            extra: vec![tid("a")],
            ..RunDefaults::default()
        },
    );
    assert!(core.thinks().extra.unwrap().on);
    // Another harness's row is empty until a model of it is picked.
    choose(&phone, Part::Harness, "Codex");
    assert!(names(&phone, Part::Effort).is_empty());
    assert!(core.thinks().row && core.thinks().extra.is_none());
}

#[test]
fn another_connection_has_its_own_lists() {
    let phone = draft(None);
    let core = &phone.core;
    phone.hear(gone());
    phone.hear(NetMsg::Online(None, vec![]));
    says(&phone, project_runs(None));
    let asked = answer(&phone, &[model("opus", &[Effort::Low], None)]);
    let provider = Provider::ClaudeCode;
    let list = Request::HarnessModels { provider };
    assert!(asked.contains(&list), "{asked:?}");
    assert_eq!(names(&phone, Part::Effort), ["Default (Low)", "Low"]);

    // A list that did not come is asked for again when the sheet is opened again.
    choose(&phone, Part::Harness, "Codex");
    let failed = |phone: &Phone| {
        let mut asked = false;
        while let Ok((id, req)) = phone.requests.try_recv() {
            if matches!(req, Request::HarnessModels { .. }) {
                asked = true;
                let (code, message) = (ErrorCode::Internal, "no".to_owned());
                phone.hear(NetMsg::Response(id, Err(ProtoError { code, message })));
            }
        }
        asked
    };
    assert!(failed(&phone));
    lock(&core.inner).load(false);
    assert!(!failed(&phone));
    core.ask_picks(Part::Harness);
    assert!(failed(&phone));
}
