//! The scratchpad (`pads`), and the places that agents show (`places`).

use bunshn_protocol::{ScratchPage, ShownPlace, ThreadOrigin, ToolCall};

use super::*;
use crate::log::tests::turn;
use crate::pads::{PadBlock, PadIs, follow_cursor};
use crate::places::Spot;
use crate::runs::CommandIs;

const PLAN: &str = "# Plan\n\nFour tries.\n\n- [x] one\n- [ ] two\n";

fn page(id: i64, version: u64, text: &str) -> ScratchPage {
    ScratchPage {
        id,
        text: text.into(),
        version,
        by: None,
        mark: 0,
        web: false,
    }
}

fn by_agent(id: i64, version: u64, text: &str) -> ScratchPage {
    ScratchPage {
        by: Some(tid("a")),
        ..page(id, version, text)
    }
}

impl Phone {
    /// The chat of "a" is open, and its scratchpad has these.
    fn with_pages(pages: Vec<ScratchPage>) -> Self {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.asked();
        phone.core.read_scratchpad("a".into());
        let (asked, id) = phone.asked();
        let thread_id = tid("a");
        assert_eq!(asked, [Request::GetScratch { thread_id }]);
        phone.pages(id, pages);
        phone
    }

    pub fn pages(&self, id: u64, pages: Vec<ScratchPage>) {
        self.hear(NetMsg::Response(id, Ok(Response::Scratch(pages))));
    }

    fn changed(&self, page: ScratchPage) {
        let thread_id = tid("a");
        self.hear(NetMsg::Ephemeral(EphemeralEvent::ScratchChanged {
            thread_id,
            page,
        }));
    }

    fn shown(&self, thread: &str, place: ShownPlace) {
        let thread_id = tid(thread);
        self.hear(NetMsg::Ephemeral(EphemeralEvent::Shown {
            thread_id,
            place,
        }));
    }

    pub fn words(&self, page: i64) -> String {
        self.core.scratch_text("a".into(), page)
    }

    fn drawn(&self, page: i64) -> Vec<PadBlock> {
        self.core.scratch_page("a".into(), page)
    }

    fn tick(&self, page: i64, nth: usize) {
        let tasks = self.drawn(page).into_iter().filter_map(|b| match b.is {
            PadIs::Task { at, line, .. } => Some((at, line)),
            _ => None,
        });
        let (at, line) = tasks.collect::<Vec<_>>().swap_remove(nth);
        self.core.tick("a".into(), page, at, line);
    }

    /// The text it wants saved, with the number of its request and its mark.
    pub fn saves(&self) -> Option<(String, u64, u64)> {
        let (asked, id) = self.asked();
        let save = asked.into_iter().find_map(|r| match r {
            Request::SetScratch { text, mark, .. } => Some((text, mark)),
            _ => None,
        });
        save.map(|(text, mark)| (text, id, mark))
    }

    /// The number of the request for the pages that waits for its answer.
    pub fn asks_pages(&self) -> u64 {
        let me = lock(&self.core.inner);
        let its = |p: &Pending| matches!(p, Pending::Pages(..));
        *me.pending.iter().find(|(_, p)| its(p)).unwrap().0
    }

    /// The chat has these steps in its one turn: name, input, what came back.
    fn did(&self, steps: &[(&str, &str, &str)]) {
        let calls = steps
            .iter()
            .enumerate()
            .map(|(i, (name, input, output))| ToolCall {
                thread_id: tid("a"),
                call_id: i.to_string(),
                name: format!("mcp__bunshn__{name}"),
                input_summary: String::new(),
                input_json: (*input).into(),
                ok: Some(true),
                output_excerpt: Some((*output).into()),
                started_at: 2,
                finished_at: Some(3),
                after_message_id: 1,
            });
        let timeline = Timeline {
            messages: vec![msg(1, Role::User, "go")],
            tool_calls: calls.collect(),
            ..Default::default()
        };
        let mut me = lock(&self.core.inner);
        me.state.on_log(&tid("a"), |log, at| {
            log.load(timeline, false, 0, at);
            log.turns(&[turn(Some(true), false)]);
        });
        me.see_places();
    }

    /// The cards of places, as "title | line".
    fn cards(&self) -> Vec<String> {
        let card = |i: Item| match i {
            Item::Place { title, line, .. } => Some(format!("{title} | {line}")),
            _ => None,
        };
        let chat = self.core.chat(Detail::Minimal).unwrap();
        chat.items
            .into_iter()
            .filter_map(|i| card(i.item))
            .collect()
    }
}

#[test]
fn a_page_is_drawn_in_parts() {
    let text = "# Plan\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- [ ] do\n  it all\n    - because\n\
                1. [X] done\n- plain\n\n```mermaid\ngraph TD\n- [ ] no task\n```\n```rs\n\n- [ ] nor this\n```\n";
    let phone = Phone::with_pages(vec![page(1, 1, text)]);
    let part = |b: PadBlock| match b.is {
        PadIs::Text { text, .. } => format!("{} {text}", b.depth),
        PadIs::Task { text, done, .. } => format!("{} [{done}] {text}", b.depth),
        PadIs::Diagram { src } => format!("diagram {src}"),
        PadIs::Html { src } => format!("html {src}"),
    };
    let parts: Vec<_> = phone.drawn(1).into_iter().map(part).collect();
    let expected = [
        "0 # Plan",
        "0 - **1**: b: 2",
        "0 [false] do it all",
        "2 - because",
        "0 [true] done",
        "0 - plain",
        "diagram graph TD\n- [ ] no task\n",
        "0 ```rs\n\n- [ ] nor this\n```",
    ];
    assert_eq!(parts, expected);
}

#[test]
fn a_tick_goes_to_the_computer_at_once_and_to_the_task_that_was_tapped() {
    let phone = Phone::with_pages(vec![page(1, 1, PLAN)]);
    // The agent adds a line above before the tap arrives.
    let tasks = phone.drawn(1);
    let task = tasks.iter().find_map(|b| match &b.is {
        PadIs::Task { at, line, done, .. } if !done => Some((*at, line.clone())),
        _ => None,
    });
    let (at, line) = task.unwrap();
    phone.changed(by_agent(1, 2, &PLAN.replace("- [x]", "- [ ] zero\n- [x]")));
    phone.core.tick("a".into(), 1, at, line.clone());
    let (text, ..) = phone.saves().unwrap();
    assert!(text.ends_with("- [ ] zero\n- [x] one\n- [x] two\n"));
    // Which of two that read the same was meant is not guessed.
    phone.core.tick("a".into(), 1, 3, "- [ ] gone".into());
    assert_eq!(phone.words(1), text);

    // Without the computer nothing can be ticked.
    phone.hear(gone());
    phone.tick(1, 0);
    assert_eq!(phone.words(1), text);
}

#[test]
fn what_both_write_stays_and_the_agents_part_is_pointed_out() {
    let phone = Phone::with_pages(vec![page(1, 1, PLAN)]);
    let core = &phone.core;
    core.scratch_typed("a".into(), 1, PLAN.replace("Four", "Five"));
    phone.changed(by_agent(1, 2, &format!("{PLAN}- [ ] three\n")));
    let both = format!("{PLAN}- [ ] three\n").replace("Four", "Five");
    let tab = || core.scratchpad("a".into()).pages.remove(0);
    assert!(tab().news);
    let fresh: Vec<bool> = phone.drawn(1).iter().map(|b| b.fresh).collect();
    assert_eq!(fresh, [false, false, false, false, true]);

    // A key that was pressed before the field had the agent's line does not take that out.
    let refilled = tab().refilled;
    core.scratch_typed("a".into(), 1, PLAN.replace("Four", "Five!"));
    assert_eq!(phone.words(1), both.replace("Five", "Five!"));
    assert!(tab().refilled > refilled && !tab().news);

    core.save();
    let (text, id, mark) = phone.saves().unwrap();
    assert_eq!(text, both.replace("Five", "Five!"));
    // The agent was faster: the page comes back as it is, and what is missing goes again.
    phone.pages(
        id,
        vec![by_agent(1, 3, &format!("{PLAN}- [ ] three\n- [ ] four\n"))],
    );
    let (again, id, mark2) = phone.saves().unwrap();
    assert_eq!(again, format!("{text}- [ ] four\n"));
    assert_ne!(mark, mark2);
    let taken = ScratchPage {
        mark: mark2,
        ..page(1, 4, &again)
    };
    phone.pages(id, vec![taken]);
    assert_eq!(phone.saves(), None);
}

#[test]
fn a_save_that_fails_is_not_tried_for_ever() {
    let phone = Phone::with_pages(vec![page(1, 1, "a")]);
    phone.core.scratch_typed("a".into(), 1, "ab".into());
    phone.core.save();
    let (_, id, _) = phone.saves().unwrap();
    let no = ProtoError {
        code: ErrorCode::Internal,
        message: "disk full".into(),
    };
    phone.hear(NetMsg::Response(id, Err(no)));
    let (asked, id) = phone.asked();
    assert!(matches!(asked[..], [Request::GetScratch { .. }]));
    phone.pages(id, vec![page(1, 1, "a")]);
    assert_eq!(phone.core.scratchpad("a".into()).error, "disk full");
    assert_eq!((phone.saves(), phone.words(1)), (None, "ab".into()));
    // With the next key it is.
    phone.core.scratch_typed("a".into(), 1, "abc".into());
    phone.core.save();
    assert_eq!(phone.saves().unwrap().0, "abc");
}

#[test]
fn what_was_typed_when_the_connection_went_is_saved_after() {
    let phone = Phone::with_pages(vec![page(1, 1, "a")]);
    phone.core.scratch_typed("a".into(), 1, "ab".into());
    phone.hear(gone());
    phone.core.save();
    assert_eq!(phone.words(1), "ab");
    phone.hear(NetMsg::Online(None, vec![]));
    let (asked, _) = phone.asked();
    assert!(
        !asked
            .iter()
            .any(|r| matches!(r, Request::SetScratch { .. }))
    );
    let its = |r: &Request| matches!(r, Request::GetScratch { .. });
    assert!(asked.iter().any(its));
    phone.pages(phone.asks_pages(), vec![page(1, 2, "a\nmore")]);
    assert_eq!(phone.saves().unwrap().0, "ab\nmore");
}

#[test]
fn a_page_keeps_its_marks_when_it_is_renamed() {
    let named = |text: &str| {
        let phone = Phone::with_pages(vec![page(1, 1, text)]);
        phone.core.rename_scratch("a".into(), 1, " New ".into());
        phone.words(1)
    };
    assert_eq!(named("\n# **Old** \n\nx"), "\n# **New** \n\nx");
    assert_eq!(named("Old\nx"), "New\nx");
    assert_eq!(named(""), "# New\n\n");
    assert_eq!(named("- [ ] a"), "# New\n\n- [ ] a");
    assert_eq!(named("```mermaid\nx\n```"), "# New\n\n```mermaid\nx\n```");
}

#[test]
fn the_cursor_stays_at_its_word() {
    let at = |old: &str, new: &str, at| follow_cursor(old.into(), new.into(), at);
    assert_eq!(at("a\n😀b", "x\na\n😀b", 4), 6);
    assert_eq!(at("ab", "ab", 2), 2);
    assert_eq!(at("ab", "", 2), 0);
}

#[test]
fn a_page_is_spoken_of_in_its_chat() {
    let phone = Phone::with_pages(vec![page(3, 1, PLAN)]);
    let core = &phone.core;
    core.say_about_page("a".into(), 3, " add a step ".into(), true);
    let (asked, _) = phone.asked();
    let text = "About scratchpad page 3 (“Plan”): add a step".to_owned();
    let thread_id = tid("a");
    assert_eq!(
        asked,
        [Request::SendPrompt {
            thread_id,
            text: text.clone()
        }]
    );
    // Not to be sent, it waits in the message box, behind what is there.
    core.typed("first".into());
    core.say_about_page("a".into(), 3, "add a step".into(), false);
    let typed = core.text();
    assert!(typed.starts_with("first") && typed.ends_with(&text));
}

#[test]
fn a_side_chat_shares_the_pages_and_its_agent_does_not_write() {
    let phone = Phone::with_pages(vec![page(1, 1, PLAN)]);
    let side = Thread {
        parent_id: Some(tid("a")),
        origin: Some(ThreadOrigin::Side),
        ..thread("s", "p", 1)
    };
    let below = Thread {
        parent_id: Some(tid("s")),
        ..thread("below", "p", 1)
    };
    phone.hear(NetMsg::Event(Event::ThreadCreated(side)));
    phone.hear(NetMsg::Event(Event::ThreadCreated(below)));
    let pad = |id: &str| phone.core.scratchpad(id.into());
    assert!(pad("a").writes && !pad("s").writes && !pad("below").writes);
    assert_eq!(pad("below").pages, pad("a").pages);
}

#[test]
fn pages_are_read_without_the_computer() {
    let phone = Phone::start(folder());
    phone.keeps();
    let snapshot = || Snapshot {
        projects: vec![project("p", "Shop")],
        threads: vec![thread("a", "p", 2)],
        ..Default::default()
    };
    phone.hear(NetMsg::Online(Some(snapshot()), vec![]));
    phone.core.open("a".into());
    phone.asked();
    phone.core.read_scratchpad("a".into());
    let (_, id) = phone.asked();
    phone.pages(id, vec![page(1, 1, PLAN)]);
    let dir = phone.stop();
    let file = dir.join("chats").join("aa".repeat(32)).join("s-a.json");
    assert!(file.exists());

    let phone = Phone::start(dir);
    phone.keeps();
    phone.hear(gone());
    let pad = || {
        phone.core.read_scratchpad("a".into());
        kept::settled(&phone.core);
        phone.core.scratchpad("a".into())
    };
    let its = pad();
    assert!(its.known && its.saved_at.is_some() && !its.missing);
    assert_eq!((&*its.pages[0].title, &*phone.words(1)), ("Plan", PLAN));

    // They go with all else that is kept, and when their time is over.
    lock(&phone.core.inner).kept.age(15 * 24 * 3600 * 1000);
    lock(&phone.core.inner).state.pads = Default::default();
    phone.core.wake();
    let its = pad();
    assert!(its.missing && !its.known);
}

#[test]
fn chats_have_a_card_for_each_place() {
    let phone = Phone::with_pages(vec![page(2, 1, PLAN)]);
    phone.did(&[
        (
            "run_command",
            r#"{"command":"npm run dev"}"#,
            "Command 7 runs, since 1 s: npm run dev",
        ),
        ("show", r#"{"file":"src/retry.rs","line":12}"#, "ok"),
        (
            "scratchpad_edit",
            r#"{"page":2,"new_text":"x"}"#,
            r#"{"page":2}"#,
        ),
        ("show", r#"{"page":2}"#, "ok"),
        ("show", r#"{"page":9}"#, "ok"),
        ("show", r#"{"command":7}"#, "ok"),
        ("read_command", r#"{"id":7}"#, "Command 7 runs"),
    ]);
    assert_eq!(phone.asked().0, []);
    let file = "src/retry.rs | Line 12";
    let plan = "Plan | Scratchpad \u{b7} 1 of 2 tasks done";
    // A page that is gone has none.
    assert_eq!(phone.cards(), [file, plan]);
    let run = bunshn_protocol::Run {
        id: 7,
        command: "npm run dev".into(),
        started_at: now_ms() - 12 * 60_000,
        ended_at: None,
        code: None,
        last_line: "reload".into(),
        action: None,
        setup: false,
    };
    let runs = |runs| {
        let mut me = lock(&phone.core.inner);
        let reply = Ok(Response::Runs(runs));
        me.state.commands.listed(&tid("a"), reply);
    };
    // One that was started here has its row, and no card as well.
    runs(vec![run.clone()]);
    assert_eq!(phone.workers()[0].title, "npm run dev");
    assert_eq!(phone.cards(), [file, plan]);
    phone.did(&[("show", r#"{"command":8}"#, "ok")]);
    runs(vec![bunshn_protocol::Run { id: 8, ..run }]);
    let other = "npm run dev | Running \u{b7} 12 min \u{b7} reload";
    assert_eq!(phone.cards(), [other]);
    phone.hear(gone());
    assert_eq!(phone.cards()[0], "npm run dev | Was running");
    let chat = phone.core.chat(Detail::Minimal).unwrap();
    let mut keys: Vec<_> = chat.items.iter().map(|i| &i.key).collect();
    keys.dedup();
    assert_eq!(keys.len(), chat.items.len());
    let run = |i: &Item| {
        matches!(
            i,
            Item::Place {
                is: CommandIs::Running,
                ..
            }
        )
    };
    assert!(!chat.items.iter().any(|i| run(&i.item)));
}

#[test]
fn only_what_the_open_chat_shows_has_a_strip() {
    let phone = Phone::with_pages(vec![page(2, 1, PLAN)]);
    let core = &phone.core;
    let file = |path: &str| ShownPlace::File {
        path: path.into(),
        line: None,
    };
    phone.shown("b", file("other.rs"));
    assert_eq!(core.pointed(), None);
    core.reading(true);
    phone.shown("a", file("one.rs"));
    phone.shown("a", ShownPlace::Page(2));
    let p = core.pointed().unwrap();
    assert_eq!(
        (&*p.says, &*p.what, p.live),
        ("Claude shows you a page", "Plan", true)
    );
    assert_eq!(p.spot, Spot::Page { id: 2 });
    // An older one that is put away takes nothing with it.
    core.point_away(p.nth - 1);
    assert_eq!(core.pointed(), Some(p.clone()));
    core.point_away(p.nth);
    assert_eq!(core.pointed(), None);

    // A change is there once its turn has ended, and does not count as seen if the phone was away
    // by then.
    let running = bunshn_protocol::TurnInfo {
        finished_at: None,
        ..turn(Some(true), false)
    };
    let turns = |t| {
        let mut me = lock(&core.inner);
        me.state.on_log(&tid("a"), |log, _| log.turns(&[t]));
        me.see_places();
    };
    turns(running.clone());
    phone.shown(
        "a",
        ShownPlace::Diff {
            turn_id: running.turn_id.clone(),
            path: Some("src/cart.rs".into()),
        },
    );
    assert_eq!(core.pointed(), None);
    core.reading(false);
    turns(bunshn_protocol::TurnInfo {
        finished_at: Some(5),
        has_checkpoint: true,
        files_changed: 1,
        ..running
    });
    let p = core.pointed().unwrap();
    assert_eq!((&*p.what, p.live), ("src/cart.rs", false));
    core.leave();
    core.open("a".into());
    assert_eq!(core.pointed(), None);
}

#[test]
fn a_kept_chat_has_its_cards_and_not_what_its_steps_returned() {
    let kept = |name: &str, input: &str, output: &str| {
        crate::places::kept_output(&format!("mcp__bunshn__{name}"), input, output)
    };
    let run = kept(
        "run_command",
        r#"{"command":"x"}"#,
        "Command 7 runs, since 1 s: x\n\nKEY=1",
    );
    assert_eq!(run.as_deref(), Some("Command 7 "));
    let page = kept(
        "scratchpad_write",
        r#"{"text":"x"}"#,
        r#"{"page":4,"title":"secret"}"#,
    );
    assert_eq!(page.as_deref(), Some(r#"{"page":4}"#));
    assert_eq!(kept("read_command", r#"{"id":7}"#, "Command 7 KEY=1"), None);

    // A change that was shown is still one, and has no patch with it.
    let shown = crate::kept::short(r#"{"file":"a.rs","diff":true}"#);
    assert!(shown.contains(r#""diff":true"#), "{shown}");
    assert_eq!(crate::kept::short(r#"{"diff":"+ KEY=1"}"#), "{}");
}

#[test]
fn both_versions_of_a_line_stay_and_a_tick_goes_to_the_new_words() {
    let phone = Phone::with_pages(vec![page(1, 1, "# Plan\n\nfour\nfive\n\n- [ ] one\n")]);
    let core = &phone.core;
    core.scratch_typed(
        "a".into(),
        1,
        "# Plan\n\nfour, I say\nfive\n\n- [ ] one\n".into(),
    );
    phone.tick(1, 0);
    let theirs = "# Plan\n\nfour tries\nfive tries\n\n- [ ] one, soon\n";
    phone.changed(by_agent(1, 2, theirs));
    let both = "# Plan\n\nfour, I say\nfour tries\nfive tries\n\n- [x] one, soon\n";
    assert_eq!(phone.words(1), both);
    assert!(core.scratchpad("a".into()).pages[0].news);
    assert!(phone.drawn(1).iter().any(|b| b.fresh));
}

#[test]
fn pages_that_cannot_be_had_do_not_stop_the_saves() {
    let no = || ProtoError {
        code: ErrorCode::Internal,
        message: "busy".into(),
    };
    let phone = Phone::with_pages(vec![page(1, 1, "a")]);
    let core = &phone.core;
    core.scratch_typed("a".into(), 1, "ab".into());
    phone.hear(gone());
    phone.hear(NetMsg::Online(None, vec![]));
    phone.asked();
    phone.hear(NetMsg::Response(phone.asks_pages(), Err(no())));
    let (text, id, _) = phone.saves().unwrap();
    assert_eq!(text, "ab");
    // The save fails too, and what is there: it is not tried for ever.
    phone.hear(NetMsg::Response(id, Err(no())));
    let (_, id) = phone.asked();
    phone.hear(NetMsg::Response(id, Err(no())));
    assert_eq!(phone.saves(), None);
    assert_eq!(core.scratchpad("a".into()).error, "busy");
    // With the next key it is.
    core.scratch_typed("a".into(), 1, "abc".into());
    core.save();
    assert_eq!(phone.saves().unwrap().0, "abc");
}
