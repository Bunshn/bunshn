//! The turns of the open chat, in the three choices.

use super::*;
use crate::chat::LinePart;
use bunshn_protocol::{ApprovalDecision, Question, ToolCall, TurnInfo};

const ALL: [Detail; 3] = [Detail::ShowAll, Detail::Summarised, Detail::Minimal];

fn join(words: &[&str]) -> String {
    let words: Vec<_> = words.iter().filter(|w| !w.is_empty()).copied().collect();
    words.join(" ")
}

fn arrow(open: bool) -> &'static str {
    if open { "v" } else { ">" }
}

fn line(p: &LinePart) -> String {
    let bad = if p.bad { "!" } else { "" };
    join(&[bad, &p.icon, &p.name, &p.more, &p.plus, &p.minus])
}

/// An item in words.
fn words(item: &Item) -> String {
    match item {
        Item::User { text, .. } => format!("you: {text}"),
        Item::Assistant { text, past, .. } => match past {
            true => format!("past: {text}"),
            false => format!("says: {text}"),
        },
        Item::Turn {
            text,
            bad,
            why,
            open,
            folds,
        } => {
            let arrow = if *folds { arrow(*open) } else { "" };
            join(&[if *bad { "!" } else { "" }, text, arrow, why])
        }
        Item::Line { parts, open, .. } => {
            let parts: Vec<_> = parts.iter().map(line).collect();
            format!("- {} {}", parts.join(" | "), arrow(*open))
        }
        Item::Step {
            icon,
            name,
            scope,
            plus,
            minus,
            exit,
            time,
            allowed,
            bad,
            ..
        } => {
            let bad = if *bad { "!" } else { "" };
            let allowed = if *allowed { "allowed" } else { "" };
            let all = [bad, icon, name, scope, allowed, plus, minus, exit, time];
            format!("  {}", join(&all))
        }
        Item::Workers { rows } => {
            let rows: Vec<_> = rows.iter().map(|w| &*w.title).collect();
            format!("[{}]", rows.join(", "))
        }
        Item::Asks { ask } => join(&["asks:", &ask.title]),
        Item::Answered { question, yes, .. } => format!("{question} {yes}"),
        Item::Changed { files, .. } => format!("[{files} files]"),
        Item::Note { text } => format!("note: {text}"),
        Item::Again { .. } => "again".into(),
        other => format!("{other:?}"),
    }
}

/// The turn of the design, all of it: 7 looks, 6 edits, 2 commands, a sub-thread and 4 texts.
fn of_the_design() -> Timeline {
    let texts = [
        (Role::User, "Make it try again"),
        (Role::Assistant, "I'll look."),
        (Role::Assistant, "There is no retry."),
        (Role::Assistant, "One test expects a single try."),
        (Role::Assistant, "Now the whole set."),
        (Role::Assistant, "It tries four times."),
    ];
    let messages = (1..).zip(texts).map(|(id, (role, text))| Message {
        thread_id: tid("a"),
        created_at: id * 100_000,
        ..msg(id, role, text)
    });
    let mut n = 0;
    let mut call = |after: i64, name: &str, input: serde_json::Value, secs: i64, exit: i32| {
        n += 1;
        ToolCall {
            thread_id: tid("a"),
            call_id: format!("c{n}"),
            name: name.into(),
            input_summary: String::new(),
            input_json: input.to_string(),
            ok: Some(exit == 0),
            output_excerpt: Some(format!("Exit code {exit}")),
            after_message_id: after,
            started_at: after * 100_000 + n,
            finished_at: Some(after * 100_000 + n + secs * 1000),
        }
    };
    let file = |path: &str| serde_json::json!({ "file_path": format!("/shop/{path}") });
    let edit = |path: &str, minus: usize, plus: usize| {
        let lines = |n: usize| vec!["x"; n].join("\n");
        let (old, new) = (lines(minus), lines(plus));
        serde_json::json!({ "file_path": path, "old_string": old, "new_string": new })
    };
    let find = |what: &str| serde_json::json!({ "pattern": what, "path": "src" });
    let run = |what: &str| serde_json::json!({ "command": what });
    let tool_calls = vec![
        call(2, "Grep", find("retry|backoff"), 0, 0),
        call(2, "Read", file("src/fetch.rs"), 0, 0),
        call(2, "Read", file("src/client.rs"), 0, 0),
        call(3, "Edit", edit("src/retry.rs", 0, 42), 0, 0),
        call(3, "Edit", edit("src/fetch.rs", 3, 9), 0, 0),
        call(3, "Bash", run("cargo test -p shop"), 18, 101),
        call(4, "Read", file("tests/fetch.rs"), 0, 0),
        call(4, "Edit", edit("tests/fetch.rs", 2, 6), 0, 0),
        call(5, "Bash", run("cargo test --features net"), 34, 0),
    ];
    Timeline {
        messages: messages.collect(),
        tool_calls,
        ..Default::default()
    }
}

fn info(ok: Option<bool>) -> TurnInfo {
    TurnInfo {
        started_at: 100_000,
        finished_at: ok.map(|_| 472_000),
        has_checkpoint: true,
        files_changed: 5,
        ..log::tests::turn(ok, false)
    }
}

impl Phone {
    /// The chat of "a" is open and has this turn, during which "kid" was started.
    fn at_turn(timeline: Timeline, status: ThreadStatus, info: TurnInfo) -> Self {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let kid = Thread {
            parent_id: Some(tid("a")),
            origin: Some(ThreadOrigin::Agent),
            created_at: 350_000,
            ..thread("kid", "p", 3)
        };
        phone.hear(NetMsg::Event(Event::ThreadCreated(kid)));
        phone.hear(NetMsg::Event(Event::ThreadUpdated(Thread {
            status,
            ..thread("a", "p", 5)
        })));
        phone.asked();
        let mut me = lock(&phone.core.inner);
        me.state.on_log(&tid("a"), |log, at| {
            log.load(timeline, false, 0, at);
            log.turns(&[info]);
        });
        drop(me);
        phone
    }

    fn finished() -> Self {
        Self::at_turn(of_the_design(), ThreadStatus::Idle, info(Some(true)))
    }

    /// It stands in its last command.
    fn working() -> Self {
        let mut t = of_the_design();
        t.messages.pop();
        let last = t.tool_calls.last_mut().unwrap();
        (last.ok, last.finished_at) = (None, None);
        Self::at_turn(t, ThreadStatus::Working, info(None))
    }

    fn draws(&self, detail: Detail) -> Vec<String> {
        let items = self.core.chat(detail).unwrap().items;
        let mut keys: Vec<_> = items.iter().map(|i| &i.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), items.len(), "a key is there twice");
        items.iter().map(|i| words(&i.item)).collect()
    }

    /// Tap the item that says this.
    fn tap(&self, detail: Detail, what: &str) {
        let items = self.core.chat(detail).unwrap().items;
        let its = items.iter().find(|i| words(&i.item).contains(what));
        let its = its.unwrap_or_else(|| panic!("no {what}"));
        let (Item::Turn { open, .. } | Item::Line { open, .. }) = its.item else {
            panic!("{what} does not open");
        };
        self.core.fold(its.key.clone(), !open);
    }

    fn hears(&self, e: Event) {
        self.hear(NetMsg::Event(e));
    }

    fn speaks(&self, text: &str) {
        self.hears(Event::MessageAppended {
            thread_id: tid("a"),
            role: Role::Assistant,
            text: text.into(),
            message_id: None,
        });
    }

    fn starts(&self, call: &str) {
        self.hears(Event::ToolCallStarted {
            thread_id: tid("a"),
            call_id: call.into(),
            name: "Bash".into(),
            input_summary: call.into(),
            input_json: format!(r#"{{"command":"{call}"}}"#),
        });
    }

    fn ends(&self, call: &str, ok: bool) {
        self.hears(Event::ToolCallFinished {
            thread_id: tid("a"),
            call_id: call.into(),
            ok,
            output_excerpt: "Exit code 1".into(),
        });
    }

    fn requests(&self, call: Option<&str>, questions: Vec<Question>) {
        let approval_id = ApprovalId("ap".into());
        self.hears(Event::ApprovalRequested {
            thread_id: tid("a"),
            approval_id: approval_id.clone(),
            tool_name: "Bash".into(),
            input_summary: String::new(),
            input_json: r#"{"command":"make"}"#.into(),
            call_id: call.map(str::to_owned),
        });
        if !questions.is_empty() {
            self.hears(Event::QuestionAsked {
                thread_id: tid("a"),
                approval_id,
                questions,
            });
        }
    }

    /// Look for `text` in the chat: the computer has it in the message `id`.
    fn finds(&self, text: &str, id: i64) {
        self.core.find(text.into());
        while let Ok((no, req)) = self.requests.try_recv() {
            if matches!(req, Request::FindInThread { .. }) {
                let found = vec![bunshn_protocol::FoundMessage { id, count: 1 }];
                self.hear(NetMsg::Response(no, Ok(Response::Found(found))));
            }
        }
    }

    fn resolved(&self, decision: ApprovalDecision) {
        self.hears(Event::ApprovalResolved {
            approval_id: ApprovalId("ap".into()),
            decision,
            thread_id: tid("a"),
        });
    }
}

/// The turn of the design, opened, without its steps.
const OPENED: [&str; 13] = [
    "you: Make it try again",
    "Worked for 6m 12s v",
    "past: I'll look.",
    "- file-text fetch.rs 2 more",
    "past: There is no retry.",
    "- file-pen retry.rs 1 more +51 \u{2212}3 | ! circle-x cargo test -p shop",
    "[kid]",
    "past: One test expects a single try.",
    "- file-text fetch.rs | file-pen fetch.rs +6 \u{2212}2",
    "past: Now the whole set.",
    "- terminal cargo test --features net",
    "says: It tries four times.",
    "[5 files]",
];

/// Without the arrows of the lines.
fn bare(drawn: &[String]) -> Vec<&str> {
    let bare = |l: &'_ str| match l.starts_with('-') {
        true => l.len() - 2,
        false => l.len(),
    };
    drawn.iter().map(|l| &l[..bare(l)]).collect()
}

#[test]
fn a_finished_turn_is_one_line_and_the_answer() {
    let phone = Phone::finished();
    let folded = [
        "you: Make it try again",
        "Worked for 6m 12s >",
        "[kid]",
        "says: It tries four times.",
        "[5 files]",
    ];
    // No word of the step that failed.
    for detail in [Detail::Summarised, Detail::Minimal] {
        assert_eq!(phone.draws(detail), folded, "{detail:?}");
    }
    let all = phone.draws(Detail::ShowAll);
    let steps = |s: &&str| s.starts_with("  ");
    let (rows, rest): (Vec<_>, Vec<_>) = bare(&all).into_iter().partition(steps);
    assert_eq!(rest, OPENED);
    assert_eq!(
        rows,
        [
            "  search retry|backoff src",
            "  file-text src/fetch.rs",
            "  file-text src/client.rs",
            "  file-pen src/retry.rs +42",
            "  file-pen src/fetch.rs +9 \u{2212}3",
            "  ! circle-x cargo test -p shop exit 101 18s",
            "  file-text tests/fetch.rs",
            "  file-pen tests/fetch.rs +6 \u{2212}2",
            "  terminal cargo test --features net 34s",
        ]
    );
}

#[test]
fn a_tap_opens_a_turn_and_a_line_in_all_choices() {
    for detail in [Detail::Summarised, Detail::Minimal] {
        let phone = Phone::finished();
        phone.tap(detail, "Worked for");
        assert_eq!(bare(&phone.draws(detail)), OPENED);
        phone.tap(detail, "- file-pen retry.rs");
        let opened = phone.draws(detail);
        assert_eq!(opened.len(), OPENED.len() + 3);
        assert_eq!(opened[8], "  ! circle-x cargo test -p shop exit 101 18s");
        phone.tap(detail, "- file-pen retry.rs");
        phone.tap(detail, "Worked for");
        assert_eq!(phone.draws(detail).len(), 5);
    }
    let phone = Phone::finished();
    phone.tap(Detail::ShowAll, "Worked for");
    assert_eq!(phone.draws(Detail::ShowAll).len(), 5);
}

#[test]
fn what_the_phone_keeps_of_a_turn_reads_the_same() {
    let phone = Phone::finished();
    let all = phone.draws(Detail::ShowAll);
    let page = crate::kept::Page::new(&of_the_design(), false, 0);
    let page = serde_json::to_string(&page).unwrap();
    assert!(!page.contains("old_string"));
    let page: crate::kept::Page = serde_json::from_str(&page).unwrap();
    lock(&phone.core.inner).state.on_log(&tid("a"), |log, at| {
        page.open(log, at);
        log.turns(&[info(Some(true))]);
    });
    assert_eq!(phone.draws(Detail::ShowAll), all);
}

#[test]
fn a_turn_that_works() {
    let phone = Phone::working();
    let mut short: Vec<_> = OPENED[2..10]
        .iter()
        .map(|l| l.replace("past", "says"))
        .collect();
    let you = || OPENED[0].to_owned();
    short.insert(0, you());
    // The step that runs is not in a line.
    assert_eq!(bare(&phone.draws(Detail::Summarised)), short);
    let all = phone.draws(Detail::ShowAll);
    let lines: Vec<_> = bare(&all)
        .into_iter()
        .filter(|l| !l.starts_with("  "))
        .collect();
    assert_eq!(lines, short);
    assert_eq!(all.len(), short.len() + 8);
    let folded = phone.draws(Detail::Minimal);
    assert_eq!(folded, [&*you(), "Working >", "[kid]"]);
    phone.tap(Detail::Minimal, "Working");
    let mut opened = short.clone();
    opened.insert(1, "Working v".into());
    assert_eq!(bare(&phone.draws(Detail::Minimal)), opened);
}

#[test]
fn a_turn_opened_while_it_works_folds_when_it_ends() {
    // It ends before our eyes, or while the phone is away.
    for seen in [true, false] {
        let phone = Phone::working();
        phone.tap(Detail::Minimal, "Working");
        phone.tap(Detail::Minimal, "- file-pen retry.rs");
        if seen {
            phone.hears(Event::TurnCompleted {
                thread_id: tid("a"),
                turn_id: TurnId("x".into()),
                ok: true,
                error: None,
                usage: None,
            });
        }
        phone.hears(Event::ThreadUpdated(thread("a", "p", 6)));
        let told = |now| {
            lock(&phone.core.inner)
                .state
                .on_log(&tid("a"), |log, _| log.turns(&[now]))
        };
        if !seen {
            told(info(Some(true)));
        }
        let head = |i: usize| phone.draws(Detail::Minimal).swap_remove(i);
        assert!(head(1).ends_with('>'), "{}", head(1));
        // What the user does then stays, and so do the lines.
        phone.tap(Detail::Minimal, "Worked");
        told(info(Some(true)));
        assert!(head(1).ends_with('v'), "{}", head(1));
        assert_eq!(head(6), "  file-pen src/retry.rs +42");
    }
}

#[test]
fn a_text_stays_when_a_step_follows_it() {
    let phone = Phone::working();
    phone.speaks("The set is slow.");
    for detail in [Detail::ShowAll, Detail::Summarised] {
        let before = phone.draws(detail);
        assert_eq!(before.last().unwrap(), "says: The set is slow.");
        phone.starts("make");
        assert_eq!(phone.draws(detail), before);
        phone.ends("make", true);
        assert_eq!(phone.draws(detail)[..before.len()], before);
        phone.speaks("The set is slow.");
    }
}

#[test]
fn an_opened_line_stays_open_while_it_grows() {
    let phone = Phone::working();
    let last = |detail| phone.draws(detail).split_off(9);
    phone.speaks("Two at once.");
    phone.starts("one");
    phone.starts("two");
    phone.ends("two", true);
    phone.tap(Detail::Summarised, "terminal two");
    let open = ["says: Two at once.", "- terminal two v", "  terminal two"];
    assert_eq!(last(Detail::Summarised), open);
    // The one that began first ends last, and is the first of the line then.
    phone.ends("one", true);
    let open = [
        "says: Two at once.",
        "- terminal one 1 more v",
        "  terminal one",
        "  terminal two",
    ];
    assert_eq!(last(Detail::Summarised), open);
}

#[test]
fn an_opened_line_stays_open_when_the_chat_is_loaded_again() {
    let (first, second) = ("- file-text fetch.rs", "- terminal one");
    let phone = Phone::working();
    lock(&phone.core.inner).state.on_log(&tid("a"), |log, _| {
        log.users_before = 1;
        log.turns(&[info(Some(true)), info(None)]);
    });
    phone.speaks("One more.");
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::ReasoningDelta {
        thread_id: tid("a"),
        message_id: "m".into(),
        text: "Which?".into(),
    }));
    phone.starts("one");
    phone.ends("one", true);
    phone.tap(Detail::Summarised, first);
    // The server does not have the thought that this one begins with.
    phone.tap(Detail::Summarised, second);
    let opened = |phone: &Phone| {
        let drawn = phone.draws(Detail::Summarised);
        let lines = drawn
            .iter()
            .filter(|l| l.starts_with('-') && l.ends_with('v'));
        lines.cloned().collect::<Vec<_>>()
    };
    let before = opened(&phone);
    assert_eq!(
        before,
        ["- file-text fetch.rs 2 more v", "- terminal one v"]
    );
    // The page has a turn before it now: all rows have other numbers.
    let mut t = of_the_design();
    t.messages.pop();
    t.messages.push(Message {
        thread_id: tid("a"),
        created_at: 600_000,
        ..msg(6, Role::Assistant, "One more.")
    });
    let last = t.tool_calls.last_mut().unwrap();
    (last.ok, last.finished_at) = (None, None);
    let one = ToolCall {
        call_id: "one".into(),
        input_json: r#"{"command":"one"}"#.into(),
        ok: Some(true),
        after_message_id: 6,
        started_at: 600_001,
        finished_at: Some(600_002),
        ..last.clone()
    };
    t.tool_calls.push(one);
    lock(&phone.core.inner).state.on_log(&tid("a"), |log, at| {
        t.messages.insert(0, msg(0, Role::User, "Before"));
        log.load(t, false, 0, at);
    });
    assert_eq!(opened(&phone), before);
}

#[test]
fn a_permission_is_a_card_and_then_a_shield() {
    let ask = |decision| {
        let phone = Phone::working();
        phone.speaks("I'll build.");
        phone.starts("make");
        phone.requests(Some("make"), vec![]);
        for detail in ALL {
            let drawn = phone.draws(detail);
            let end = &drawn[drawn.len() - 2..];
            assert_eq!(end, ["says: I'll build.", "asks: Run command?"]);
        }
        // Answered here, it is gone before the computer says so.
        let here = lock(&phone.core.inner).take_ask(&ApprovalId("ap".into()));
        assert!(here.is_some());
        let shield = || phone.core.working_line().unwrap().allowed;
        assert_eq!(shield(), "");
        phone.resolved(decision);
        // While it runs, the working line has the shield.
        let allowed = decision != ApprovalDecision::Deny;
        assert_eq!(shield(), if allowed { "make" } else { "" });
        if decision != ApprovalDecision::Deny {
            phone.ends("make", true);
        }
        phone.draws(Detail::ShowAll).split_off(17)
    };
    let yes = [
        "says: I'll build.",
        "- terminal make v",
        "  terminal make allowed",
    ];
    assert_eq!(ask(ApprovalDecision::AllowOnce), yes);
    assert_eq!(ask(ApprovalDecision::AllowAlways), yes);
    let no = ["says: I'll build.", "- ! ban make v", "  ! ban make"];
    assert_eq!(ask(ApprovalDecision::Deny), no);
}

#[test]
fn the_working_line_has_a_shield_for_all_that_was_allowed() {
    // Whether the harness says which step it asks for or not.
    for call in [Some("make"), None] {
        let phone = Phone::working();
        let shield = || phone.core.working_line().unwrap().allowed;
        phone.starts("make");
        phone.requests(call, vec![]);
        phone.resolved(ApprovalDecision::AllowOnce);
        assert_eq!(shield(), "make", "{call:?}");
        // Another step is the newest that runs.
        phone.starts("ls");
        assert_eq!(shield(), "make", "{call:?}");
        phone.ends("make", true);
        assert_eq!(shield(), "", "{call:?}");
    }
    // No command and no file.
    let phone = Phone::working();
    phone.hears(Event::ToolCallStarted {
        thread_id: tid("a"),
        call_id: "web".into(),
        name: "mcp__shop__stock".into(),
        input_summary: "stock".into(),
        input_json: "{}".into(),
    });
    phone.requests(Some("web"), vec![]);
    phone.resolved(ApprovalDecision::AllowOnce);
    assert_ne!(phone.core.working_line().unwrap().allowed, "");
}

#[test]
fn a_question_stays_with_what_was_said_before_it() {
    let phone = Phone::working();
    phone.speaks("There are two ways.");
    phone.starts("ask");
    let question = Question {
        header: String::new(),
        question: "Which one?".into(),
        options: vec![],
        multi_select: false,
        allow_other: true,
    };
    phone.requests(Some("ask"), vec![question]);
    let drawn = phone.draws(Detail::Minimal);
    assert_eq!(
        drawn[1..],
        ["Working >", "[kid]", "says: There are two ways.", "asks:"]
    );
    phone.resolved(ApprovalDecision::AllowOnce);
    phone.ends("ask", true);
    phone.speaks("Done.");
    phone.hear(turns("a", ThreadStatus::Idle));
    let drawn = phone.draws(Detail::Minimal);
    let end = [
        "past: There are two ways.",
        "Which one? true",
        "says: Done.",
    ];
    assert_eq!(drawn[3..6], end);
    // Its card opens the step, which is not there twice.
    let items = phone.items();
    let step = |i: &Item| matches!(i, Item::Answered { step, .. } if step == "ask");
    assert!(items.iter().any(step));
    let again = |i: &Item| matches!(i, Item::Step { id, .. } if id == "ask");
    assert!(!items.iter().any(again));
}

#[test]
fn a_turn_that_did_not_end_well_says_why() {
    let phone = Phone::working();
    let over = |error: &str| {
        phone.hears(Event::TurnCompleted {
            thread_id: tid("a"),
            turn_id: TurnId("x".into()),
            ok: false,
            error: Some(error.into()),
            usage: None,
        });
        phone.hear(turns("a", ThreadStatus::Idle));
        let mut me = lock(&phone.core.inner);
        me.state
            .on_log(&tid("a"), |log, _| log.turns(&[info(Some(false))]));
    };
    over("no credit");
    // Why is on the card below, not on the head too.
    let folded = [
        "! Failed after 6m 12s >",
        "[kid]",
        "[5 files]",
        "again",
    ];
    assert_eq!(phone.draws(Detail::Minimal)[1..], folded);
    let open = phone.draws(Detail::Summarised);
    assert_eq!(open[1], "! Failed after 6m 12s v");
    // What it did not finish shows, and is not red.
    assert!(open.contains(&"- terminal cargo test --features net >".to_owned()));
    over("interrupted");
    assert_eq!(phone.draws(Detail::Minimal)[1], "! Stopped after 6m 12s >");
    // The next turn folds it, and it still says how it ended.
    phone.hear(said("a", "Go on", None));
    phone.hears(Event::TurnStarted {
        thread_id: tid("a"),
        turn_id: TurnId("y".into()),
    });
    phone.hear(turns("a", ThreadStatus::Working));
    let folded = [
        "you: Make it try again",
        "! Stopped after 6m 12s >",
        "[kid]",
        "[5 files]",
        "you: Go on",
    ];
    assert_eq!(phone.draws(Detail::Summarised), folded);
}

#[test]
fn a_search_opens_the_turn_it_finds_something_in() {
    let phone = Phone::finished();
    let went = |detail| {
        let chat = phone.core.chat(detail).unwrap();
        let mut its = chat.items.iter().filter(|i| i.key == chat.spot);
        its.next().map(|i| words(&i.item))
    };
    assert_eq!(went(Detail::Minimal), None);
    phone.tap(Detail::Minimal, "Worked for");
    phone.tap(Detail::Minimal, "Worked for");
    phone.finds("retry", 3);
    for detail in ALL {
        let found = went(detail);
        assert_eq!(
            found.as_deref(),
            Some("past: There is no retry."),
            "{detail:?}"
        );
    }
    // It can be folded for all that.
    phone.tap(Detail::Minimal, "Worked for");
    assert_eq!(phone.draws(Detail::Minimal).len(), 5);
    // The answer is there without opening anything.
    let phone = Phone::finished();
    phone.finds("times", 6);
    assert_eq!(phone.draws(Detail::Minimal).len(), 5);
}

#[test]
fn a_part_that_cuts_a_turn_shows_what_it_has() {
    let phone = Phone::finished();
    let mut t = of_the_design();
    // The page begins in the middle of it.
    t.messages.drain(..2);
    t.tool_calls.retain(|c| c.after_message_id > 2);
    let mut me = lock(&phone.core.inner);
    me.state
        .on_log(&tid("a"), |log, at| log.load(t, true, 1, at));
    drop(me);
    phone.tap(Detail::Minimal, "Worked for 6m 12s");
    let drawn = phone.draws(Detail::Minimal);
    assert!(drawn.contains(&"past: There is no retry.".to_owned()));
    // It is still open once the rest is there.
    let mut me = lock(&phone.core.inner);
    me.state.on_log(&tid("a"), |log, at| {
        let mut t = of_the_design();
        t.messages.truncate(2);
        t.tool_calls.retain(|c| c.after_message_id <= 2);
        log.prepend(&t, false, 0, at);
    });
    drop(me);
    assert_eq!(bare(&phone.draws(Detail::Minimal)), OPENED);
}
