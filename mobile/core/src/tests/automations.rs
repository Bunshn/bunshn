//! What the list and the form of the automations say, and what they save.

use bunshn_protocol::{Automation, AutomationTarget, PermissionMode, Project, Trigger};

use super::*;
use crate::automations::{AutoForm, AutoWhen, AutoWhere};

const MIN: i64 = 60_000;
const DAY: i64 = 24 * 60 * MIN;

fn auto(id: &str, trigger: Trigger, next_run: Option<i64>) -> Automation {
    Automation {
        id: id.into(),
        project_id: ProjectId("p".into()),
        name: id.into(),
        prompt: "Look at the issues".into(),
        trigger,
        target: AutomationTarget::NewThread,
        enabled: true,
        created_by: None,
        last_run: None,
        next_run,
        last_error: None,
    }
}

fn daily(hour: u16, days: u8) -> Trigger {
    Trigger::Daily {
        minute: hour * 60,
        days,
    }
}

/// Connected to a computer with these.
fn with(automations: Vec<Automation>) -> Phone {
    let phone = Phone::new(vec![]);
    let main = |id: &str, name: &str, main: &str| Project {
        default_thread_id: tid(main),
        ..project(id, name)
    };
    let snapshot = Snapshot {
        projects: vec![
            main("p", "Shop", "m"),
            main("q", "Ledger", "n"),
            main("", "None", ""),
        ],
        threads: vec![
            thread("m", "p", 2),
            Thread {
                permission_mode: PermissionMode::BypassPermissions,
                provider: Provider::Codex,
                ..thread("n", "q", 1)
            },
        ],
        automations,
        ..Default::default()
    };
    phone.hear(NetMsg::Online(Some(snapshot), vec![]));
    phone
}

fn whens(phone: &Phone) -> Vec<String> {
    let rows = phone.core.automations();
    rows.into_iter().map(|r| r.when).collect()
}

/// The start of today by a clock that is two hours ahead: that of the phone (`Told`).
fn today() -> i64 {
    let ahead = 120 * MIN;
    (now_ms() + ahead).div_euclid(DAY) * DAY - ahead
}

#[test]
fn a_row_says_when_it_runs_by_the_clock_of_the_computer() {
    // The computer agrees with the phone.
    let at = |days: i64, hour: i64| Some(today() + days * DAY + hour * 60 * MIN);
    let phone = with(vec![
        auto("a", daily(8, 0x1f), at(3, 8)),
        auto("b", daily(8, 0), at(1, 8)),
        auto("c", daily(16, 0x10), at(5, 16)),
        auto("d", daily(16, 0b101), at(4, 16)),
        auto(
            "e",
            Trigger::Every { minutes: 7 * 1440 },
            Some(now_ms() + 3 * DAY),
        ),
        auto(
            "f",
            Trigger::Every { minutes: 60 },
            // The clock of the computer is a little ahead.
            Some(now_ms() + 20 * MIN + 5000),
        ),
    ]);
    let whens = whens(&phone);
    let name = |days: i64| {
        let day = (today() + 120 * MIN).div_euclid(DAY) + days;
        [
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
        ][day.rem_euclid(7) as usize]
    };
    assert_eq!(whens[0], format!("Weekdays at 08:00 · next {}", name(3)));
    assert_eq!(whens[1], "Daily at 08:00 · next tomorrow");
    assert_eq!(whens[2], format!("Fridays at 16:00 · next {}", name(5)));
    assert_eq!(whens[3], format!("Mon, Wed at 16:00 · next {}", name(4)));
    assert_eq!(whens[4], "Every 7 days · next in 3 days");
    assert_eq!(whens[5], "Every hour · next in 20 minutes");
}

#[test]
fn a_clock_that_differs_shows_both_times() {
    // Eight in the morning there is ten here: the computer is at UTC.
    let next = (now_ms().div_euclid(DAY) + 2) * DAY + 8 * 60 * MIN;
    let phone = with(vec![auto("a", daily(8, 0), Some(next))]);
    assert!(whens(&phone)[0].starts_with("Daily at 08:00 (10:00 here) · next "));
    // The one that is written now has no next time of its own, but the clock is known.
    let core = &phone.core;
    let form = core
        .automation_form(String::new(), "Say hello".into())
        .unwrap();
    assert_eq!(core.automation_says(form.clone()).here, "10:00");
    // With nothing to tell it by, it is not made up.
    let core = &with(vec![]).core;
    assert_eq!(core.automation_says(form).here, "");
}

#[test]
fn what_the_form_says_is_saved_and_the_rest_stays() {
    let old = Automation {
        name: "My name".into(),
        enabled: false,
        created_by: Some(tid("m")),
        target: AutomationTarget::NewChild(tid("m")),
        ..auto("a", daily(8, 0), None)
    };
    let phone = with(vec![old.clone()]);
    let core = &phone.core;
    phone.asked();
    let save = |form: AutoForm, run| {
        std::thread::scope(|s| {
            let saving = s.spawn(move || smol::block_on(core.save_automation(form, run)));
            let sent = loop {
                let (id, req) = phone.requests.recv_blocking().unwrap();
                if let Request::SaveAutomation(a) = req {
                    let saved = Response::Automation((*a).clone());
                    phone.hear(NetMsg::Response(id, Ok(saved)));
                    break *a;
                }
            };
            saving.join().unwrap().unwrap();
            sent
        })
    };
    let mut form = core.automation_form("a".into(), String::new()).unwrap();
    // No day is every day: so it shows.
    assert_eq!(
        form.when,
        AutoWhen::Daily {
            minute: 480,
            days: 0x7f
        }
    );
    form.when = AutoWhen::Every { minutes: 30 };
    form.text = " Other words ".into();
    let sent = save(form, false);
    let want = Automation {
        prompt: "Other words".into(),
        trigger: Trigger::Every { minutes: 30 },
        ..old
    };
    assert_eq!(sent, want);

    // A new one is named by its words, and runs once it has its id.
    let text = "Look at v1.2 of the shop. Sort what is new\nand tell me";
    let mut form = core.automation_form(String::new(), text.into()).unwrap();
    form.target = AutoWhere::Same { thread: "n".into() };
    let sent = save(form, true);
    assert_eq!(
        (&*sent.name, &*sent.project_id.0),
        ("Look at v1.2 of the shop", "q")
    );
    assert_eq!(sent.target, AutomationTarget::Thread(tid("n")));
    let run = Request::RunAutomation { id: sent.id };
    assert_eq!(phone.asked().0, [run]);
    assert_eq!(core.automations().len(), 2);

    // Gone meanwhile: it is not made again.
    let form = core.automation_form("a".into(), String::new()).unwrap();
    phone.hear(NetMsg::Event(Event::AutomationDeleted { id: "a".into() }));
    assert!(smol::block_on(core.save_automation(form, false)).is_err());
    assert!(phone.asked().0.is_empty());
}

#[test]
fn a_new_one_that_is_saved_again_after_a_lost_answer_is_still_one() {
    let phone = with(vec![]);
    let core = &phone.core;
    let mut form = core.automation_form(String::new(), "Go".into()).unwrap();
    let next = core.automation_form(String::new(), "Go".into()).unwrap();
    assert!(!form.id.is_empty() && form.id != next.id);
    // What the computer is asked to save; its answer is lost.
    let lost = |form: AutoForm| {
        std::thread::scope(|s| {
            let saving = s.spawn(move || smol::block_on(core.save_automation(form, true)));
            let sent = loop {
                if let Request::SaveAutomation(a) = phone.requests.recv_blocking().unwrap().1 {
                    break *a;
                }
            };
            phone.hear(gone());
            assert!(saving.join().unwrap().is_err());
            sent
        })
    };
    let first = lost(form.clone());
    phone.hear(NetMsg::Online(None, vec![]));
    // Again before the phone has heard of it, and after.
    assert_eq!(lost(form.clone()), first);
    phone.hear(NetMsg::Online(None, vec![]));
    let saved = Automation {
        last_run: Some(5),
        ..first.clone()
    };
    phone.hear(NetMsg::Event(Event::AutomationSaved(saved.clone())));
    form.text = "Go on".into();
    let again = Automation {
        prompt: "Go on".into(),
        name: "Go on".into(),
        ..saved
    };
    assert_eq!(lost(form), again);
    assert_eq!(core.automations().len(), 1);
}

#[test]
fn a_form_says_what_is_wrong_and_what_the_agent_may_do() {
    let phone = with(vec![]);
    let core = &phone.core;
    let form = core.automation_form(String::new(), "Go".into()).unwrap();
    let says = core.automation_says(form.clone());
    assert_eq!(
        (&*says.place, &*says.wrong, says.alone),
        ("Shop", "", false)
    );
    assert_eq!(says.like, "Same agent and permissions as Shop");
    assert_eq!(says.agent, "Claude Code · Default");
    let to = |project: &str| AutoForm {
        target: AutoWhere::New {
            project: project.into(),
        },
        ..form.clone()
    };
    let says = core.automation_says(to("q"));
    assert!(says.alone && says.agent.starts_with("Codex · "));
    // Without a project there is no thread that it is like.
    let says = core.automation_says(to(""));
    assert_eq!(
        (&*says.like, &*says.agent, &*says.wrong),
        ("", "Claude Code · Default", "")
    );
    assert!(!core.automation_says(to("gone")).wrong.is_empty());
    let when = |when| AutoForm {
        when,
        ..form.clone()
    };
    for bad in [
        AutoWhen::Every { minutes: 4 },
        AutoWhen::Daily { minute: 0, days: 0 },
    ] {
        assert!(!core.automation_says(when(bad.clone())).wrong.is_empty());
        assert!(smol::block_on(core.save_automation(when(bad), false)).is_err());
    }
    assert!(
        phone
            .asked()
            .0
            .iter()
            .all(|r| !matches!(r, Request::SaveAutomation(_)))
    );
}

#[test]
fn one_that_something_sets_off_is_switched_and_not_edited() {
    let review = Trigger::TurnEnded {
        source: tid("n"),
        children: false,
        ok: None,
    };
    let on = auto("a", review, None);
    let failed = Automation {
        project_id: ProjectId("q".into()),
        last_error: Some("the thread is archived".into()),
        ..auto("z", daily(3, 0), None)
    };
    let phone = with(vec![failed, on.clone()]);
    let core = &phone.core;
    let rows = core.automations();
    let title = &thread("n", "q", 1).title;
    assert_eq!((&*rows[0].project, &*rows[1].project), ("Shop", "Ledger"));
    assert_eq!(rows[0].when, format!("When a turn of “{title}” ends"));
    assert_eq!(rows[1].error, "Last run failed: the thread is archived");
    assert!(core.automation_form("a".into(), String::new()).is_none());
    assert!(!core.automation("a".into()).unwrap().editable);
    phone.asked();
    core.switch_automation("a".into(), false);
    let off = Automation {
        enabled: false,
        ..on
    };
    assert_eq!(phone.asked().0, [Request::SaveAutomation(Box::new(off))]);
}

#[test]
fn a_computer_that_is_not_in_use_keeps_no_automations() {
    let (phone, [_, b]) = two();
    let core = &phone.core;
    let (net, _requests, _) = Net::queue();
    lock(&core.inner)
        .watches
        .insert(b.clone(), Watch::new(net, 7));
    let hear = |msg| watch::on_watch(&core.inner, &core.listener, &core.dir, 7, &b, msg);
    let snapshot = Snapshot {
        automations: vec![auto("a", daily(8, 0), None)],
        ..Default::default()
    };
    hear(NetMsg::Online(Some(snapshot), vec![]));
    hear(NetMsg::Event(Event::AutomationSaved(auto(
        "b",
        daily(8, 0),
        None,
    ))));
    assert!(lock(&core.inner).watches[&b].state.automations.is_empty());
}

#[test]
fn runs_show_once_the_computer_keeps_them_and_settling_says_what_it_deleted() {
    use crate::automations::AutoResult;
    use bunshn_protocol::{AutomationLog, AutomationOptions, AutomationRun, RunState};

    let inside = Automation {
        target: AutomationTarget::Thread(tid("m")),
        ..auto("in", daily(8, 0), None)
    };
    let phone = with(vec![auto("a", daily(8, 0), None), inside.clone()]);
    let core = &phone.core;
    phone.asked();
    // An older computer is asked nothing.
    smol::block_on(core.load_automations());
    assert!(phone.asked().0.is_empty());
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::TracksAutomations));

    let run = |state, said: &str| AutomationRun {
        at: now_ms(),
        thread_id: Some(tid("m")),
        state,
        said: said.into(),
    };
    let log = AutomationLog {
        automation_id: "a".into(),
        options: AutomationOptions::default(),
        runs: vec![run(RunState::Well, "2 packages updated")],
    };
    std::thread::scope(|s| {
        let loading = s.spawn(|| smol::block_on(core.load_automations()));
        let (id, req) = phone.requests.recv_blocking().unwrap();
        assert_eq!(req, Request::GetAutomationLogs);
        let logs = Response::AutomationLogs(vec![log.clone()]);
        phone.hear(NetMsg::Response(id, Ok(logs)));
        loading.join().unwrap();
    });
    let row = &core.automations()[0];
    assert!(row.last.ends_with("2 packages updated"), "{}", row.last);
    let info = core.automation("a".into()).unwrap();
    assert_eq!(info.settles, Some(false));
    assert_eq!(
        (info.runs[0].result, &*info.runs[0].thread),
        (AutoResult::Well, "m")
    );

    core.set_automation_settles("a".into(), true);
    let options = AutomationOptions {
        settles: true,
        ..Default::default()
    };
    let set = Request::SetAutomationOptions {
        id: "a".into(),
        options,
    };
    assert_eq!(phone.asked().0, [set]);

    assert_eq!(core.automations_gone(), "");
    core.settle("m".into(), true);
    assert!(core.automations_gone().contains("“in”"));
    phone.asked();
    core.undo_settle();
    let reopen = Request::SettleThread {
        thread_id: tid("m"),
        settled: false,
    };
    assert_eq!(
        phone.asked().0,
        [reopen, Request::SaveAutomation(Box::new(inside))]
    );
    assert_eq!(core.automations_gone(), "");
}
