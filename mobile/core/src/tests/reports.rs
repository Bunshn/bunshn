//! The cards of sub-threads that have reported, and of those that ask (`reports`, `questions`).

use bunshn_protocol::{ChildReport, Document, HalfAnswer, Question, QuestionOption, Workspace};

use super::*;
use crate::reports::{ReportCard, WholeReport, question_page};

const KID: &str = "01890a5d-ac96-774b-bcce-b302099a8057";
/// Asked 1000 ms after `ASKED - 1000`; its id says when.
const ASK: &str = "019b5b2f-3fe8-7000-8000-000000000000";

fn told(reply: &str, document: Option<Document>, answers: Option<&str>) -> String {
    ChildReport {
        title: "Checkout\ndesign",
        id: KID,
        ok: true,
        reply: Some(reply),
        document,
        answers,
    }
    .to_string()
}

fn kid(status: ThreadStatus) -> Thread {
    Thread {
        parent_id: Some(tid("a")),
        title: "Checkout design".into(),
        created_at: 15,
        status,
        ..thread(KID, "p", 3)
    }
}

fn at(id: i64, role: Role, text: &str) -> Message {
    Message {
        created_at: id * 10,
        ..msg(id, role, text)
    }
}

fn turn(thread: &str, started_at: i64, finished_at: Option<i64>) -> bunshn_protocol::TurnInfo {
    bunshn_protocol::TurnInfo {
        thread_id: tid(thread),
        started_at,
        finished_at,
        ..log::tests::turn(finished_at.map(|_| true), false)
    }
}

fn page(messages: Vec<Message>) -> Response {
    Response::TimelinePage {
        timeline: Timeline {
            messages,
            ..Default::default()
        },
        more: false,
        users_before: 0,
    }
}

impl Phone {
    /// The chat "a" is open with these messages, and its sub-thread has had `turns`.
    fn with(kid: Thread, messages: Vec<Message>, turns: Vec<bunshn_protocol::TurnInfo>) -> Phone {
        let phone = Phone::new(vec![]);
        phone.hear(NetMsg::Event(Event::ThreadCreated(kid)));
        phone.core.open("a".into());
        phone.reply_all(&messages, &turns);
        phone
    }

    /// Answer all that is asked for: what was, but for turns and `Follow`.
    fn reply_all(&self, messages: &[Message], turns: &[bunshn_protocol::TurnInfo]) -> Vec<Request> {
        let mut out = Vec::new();
        while let Ok((id, req)) = self.requests.try_recv() {
            let reply = match &req {
                Request::GetTimelinePage { thread_id, .. } if thread_id.0 == "a" => {
                    page(messages.to_vec())
                }
                Request::GetTimelinePage { .. } => {
                    page(vec![at(9, Role::Assistant, "The design is ready.")])
                }
                Request::GetTurns { thread_id } if thread_id.0 == KID => {
                    Response::Turns(turns.to_vec())
                }
                Request::GetTurns { .. } => Response::Turns(vec![]),
                _ => Response::Ok,
            };
            if !matches!(req, Request::GetTurns { .. } | Request::Follow { .. }) {
                out.push(req);
            }
            self.hear(NetMsg::Response(id, Ok(reply)));
        }
        out
    }

    fn told_cards(&self) -> Vec<(String, ReportCard)> {
        let card = |s: crate::chat::Shown| match s.item {
            Item::Report { card } => Some((s.key, card)),
            _ => None,
        };
        self.chat().items.into_iter().filter_map(card).collect()
    }

    fn body(&self) -> Option<WholeReport> {
        self.items().into_iter().find_map(|i| match i {
            Item::ReportBody { body } => Some(body),
            _ => None,
        })
    }

    /// One word for each item.
    fn order(&self) -> Vec<String> {
        let word = |i| match i {
            Item::User { text, .. } | Item::Assistant { text, .. } => text,
            Item::Report { card } => format!("report {}", card.line),
            Item::ReportBody { .. } => "body".into(),
            Item::PassedOn { text, thread_id } => format!("{text} > {thread_id}"),
            Item::Workers { rows } => format!("row x{}", rows.len()),
            _ => "?".into(),
        };
        self.items().into_iter().map(word).collect()
    }

    fn marked(&self) -> usize {
        let asked = self.asked().0.into_iter();
        let marks =
            |r: &Request| matches!(r, Request::MarkRead { thread_id } if thread_id.0 == KID);
        asked.filter(marks).count()
    }
}

#[test]
fn a_report_is_a_card_with_its_outcome_and_document() {
    let answers = "The user answered:\n- Guests?\n  Yes\n\nNot confirmed by the user:\n- Tax?\n  Passed on by the main agent: No\n\nThe user did not answer:\n- Old page?";
    let reply = "## Result\n\nThe design is **ready**.\n\n| A | B |\n|---|---|\n| x | y |";
    let text = told(
        reply,
        Some(Document::File("docs/checkout.md")),
        Some(answers),
    );
    let mut t = kid(ThreadStatus::Idle);
    t.provider = bunshn_protocol::Provider::Codex;
    t.unread_at = Some(5);
    let phone = Phone::with(
        t,
        vec![at(1, Role::User, "Go"), at(3, Role::User, &text)],
        vec![turn(KID, 15, Some(60_025))],
    );
    // Its row is gone: the report stands for it.
    assert_eq!(phone.order(), ["Go", "report The design is ready."]);
    let (key, card) = phone.told_cards().remove(0);
    assert_eq!(card.title, "Checkout design");
    assert_eq!(card.about, "Sub-thread · Codex");
    assert_eq!(
        (card.state, card.question.as_str()),
        (WorkerState::Done, "")
    );
    assert_eq!((card.at, card.unread, card.open), (Some(30), true, false));
    assert_eq!(card.thread_id.as_deref(), Some(KID));
    let doc = card.doc.unwrap();
    assert_eq!((&*doc.name, &*doc.line), ("checkout.md", "File in Shop"));

    // It opens under its head, with all that the message has.
    phone.core.fold(key, true);
    assert_eq!(phone.order(), ["Go", "report The design is ready.", "body"]);
    let body = phone.body().unwrap();
    assert!(body.text.starts_with("## Result") && body.text.contains("**x**: B: y"));
    assert!(!body.text.contains("answered"));
    let said: Vec<_> = body
        .answers
        .iter()
        .map(|a| (&*a.question, &*a.answer, &*a.note))
        .collect();
    assert_eq!(
        said,
        [
            ("Guests?", "Yes", ""),
            // The main agent said so, not the user.
            (
                "Tax?",
                "No",
                "Passed on by the main agent, not confirmed by you"
            ),
            ("Old page?", "", ""),
        ]
    );
}

#[test]
fn how_long_it_worked_is_of_the_turn_it_reported() {
    let messages = vec![
        at(3, Role::User, &told("One.", None, None)),
        at(9, Role::User, &told("Two.", None, None)),
    ];
    let turns = vec![turn(KID, 1, Some(20)), turn(KID, 40, Some(85))];
    let phone = Phone::with(kid(ThreadStatus::Idle), messages, turns);
    let cards = phone.told_cards();
    assert_eq!(cards.len(), 2);
    for (key, _) in &cards {
        phone.core.fold(key.clone(), true);
    }
    let worked = phone.items().into_iter().filter_map(|i| match i {
        Item::ReportBody { body } => Some(body.worked),
        _ => None,
    });
    let time = bunshn_client::goals::time;
    assert_eq!(worked.collect::<Vec<_>>(), [time(19), time(45)]);
}

#[test]
fn a_report_and_the_row_take_turns() {
    let phone = Phone::with(
        kid(ThreadStatus::Working),
        vec![at(1, Role::User, "Go")],
        vec![turn(KID, 15, None)],
    );
    assert_eq!(phone.order(), ["Go", "row x1"]);
    // It ends, and its report comes in.
    phone.hear(NetMsg::Event(Event::ThreadUpdated(kid(ThreadStatus::Idle))));
    phone.hear(NetMsg::Event(Event::MessageAppended {
        thread_id: tid("a"),
        role: Role::User,
        text: told("Ready.", None, None),
        message_id: None,
    }));
    assert_eq!(phone.order(), ["Go", "report Ready."]);
    // It works again: a new row at the end, and the report stays where it came.
    phone.hear(NetMsg::Event(Event::TurnStarted {
        thread_id: tid(KID),
        turn_id: TurnId("2".into()),
    }));
    phone.hear(NetMsg::Event(Event::ThreadUpdated(kid(
        ThreadStatus::Working,
    ))));
    assert_eq!(phone.order(), ["Go", "report Ready.", "row x1"]);
}

#[test]
fn a_report_that_waited_does_not_hide_a_sub_thread_at_work() {
    // It began again before its parent could take the report.
    let phone = Phone::with(
        kid(ThreadStatus::Working),
        vec![
            at(1, Role::User, "Go"),
            at(3, Role::User, &told("One.", None, None)),
        ],
        vec![turn(KID, 15, Some(20)), turn(KID, 25, None)],
    );
    assert!(
        phone.order().contains(&"row x1".to_owned()),
        "{:?}",
        phone.order()
    );
}

#[test]
fn an_opened_reply_does_not_count_no_files() {
    let text = told("Ready.\n\nFiles changed in this turn: 0", None, None);
    let messages = vec![at(3, Role::User, &text)];
    let phone = Phone::with(kid(ThreadStatus::Idle), messages, vec![]);
    let key = phone.told_cards()[0].0.clone();
    phone.core.fold(key, true);
    assert_eq!(phone.body().unwrap().text, "Ready.");
}

#[test]
fn what_was_passed_on_is_a_line_where_it_was() {
    let passed = bunshn_protocol::PassedOn {
        thread: KID,
        title: "Checkout design",
        questions: vec!["Guests?"],
        text: "Yes",
    };
    let line = "Passed on by the main agent, not confirmed by you: \u{201c}Yes\u{201d} to \
                \u{201c}Guests?\u{201d}";
    let line = format!("{line} > {KID}");
    let note = Message {
        message_id: Some(passed.message_id()),
        ..at(3, Role::System, &passed.to_string())
    };
    // Loaded with the chat, and heard.
    let messages = vec![at(1, Role::User, "Yes to guests"), note.clone()];
    let phone = Phone::with(kid(ThreadStatus::Working), messages, vec![]);
    assert!(phone.order().contains(&line), "{:?}", phone.order());
    // Only Bunshn says it, not a message that looks the same.
    let forged = Message {
        role: Role::User,
        ..note.clone()
    };
    let phone = Phone::with(kid(ThreadStatus::Working), vec![forged], vec![]);
    assert!(!phone.order().contains(&line), "{:?}", phone.order());
    let messages = vec![at(1, Role::User, "Yes to guests")];
    let phone = Phone::with(kid(ThreadStatus::Working), messages, vec![]);
    phone.hear(NetMsg::Event(Event::MessageAppended {
        thread_id: tid("a"),
        role: Role::System,
        text: note.text,
        message_id: note.message_id,
    }));
    assert!(phone.order().contains(&line), "{:?}", phone.order());
}

#[test]
fn an_open_card_stays_open_over_a_reconnect() {
    let messages = [
        at(1, Role::User, "Go"),
        at(3, Role::User, &told("Ready.", None, None)),
    ];
    let phone = Phone::with(kid(ThreadStatus::Idle), messages.to_vec(), vec![]);
    let key = phone.told_cards()[0].0.clone();
    phone.core.fold(key.clone(), true);
    phone.reply_all(&messages, &[]);
    phone.hear(gone());
    // Without the computer it still has the whole reply.
    assert_eq!(phone.body().unwrap().text, "Ready.");
    phone.hear(NetMsg::Online(None, vec![]));
    let mut me = lock(&phone.core.inner);
    me.load(true);
    me.ask_chat(tid("a"));
    drop(me);
    phone.reply_all(&messages, &[]);
    assert_eq!(phone.told_cards()[0].0, key);
    assert!(phone.body().is_some());
    phone.core.fold(key, false);
    assert!(phone.body().is_none());
}

#[test]
fn only_the_newest_report_is_unread_and_opening_it_reads_it() {
    let messages = vec![
        at(3, Role::User, &told("One.", None, None)),
        at(9, Role::User, &told("Two.", None, None)),
    ];
    let mut t = kid(ThreadStatus::Idle);
    t.unread_at = Some(5);
    let phone = Phone::with(t.clone(), messages, vec![turn(KID, 40, Some(85))]);
    let bold = || {
        phone
            .told_cards()
            .iter()
            .map(|(_, c)| c.unread)
            .collect::<Vec<_>>()
    };
    assert_eq!(bold(), [false, true]);
    let keys: Vec<_> = phone.told_cards().into_iter().map(|(key, _)| key).collect();
    phone.asked();
    phone.core.fold(keys[0].clone(), true);
    assert_eq!((phone.marked(), bold()), (0, vec![false, true]));
    phone.core.fold(keys[1].clone(), true);
    assert_eq!((phone.marked(), bold()), (1, vec![false, false]));
    // Its document does the same.
    phone.hear(NetMsg::Event(Event::ThreadUpdated(t)));
    phone.core.saw(KID.into());
    phone.core.saw(KID.into());
    assert_eq!(phone.marked(), 1);
    // The list has it bold too, until then.
    let unread = phone.core.threads(false, false, false).into_iter();
    let unread = unread.filter(|r| matches!(r, ListItem::Thread { unread: true, .. }));
    assert_eq!(unread.count(), 0);
}

/// Of a settled one only the last reply is loaded: its card needs nothing more, and opening it gets
/// the rest.
#[test]
fn opening_the_card_of_a_settled_one_gets_its_page() {
    let mut t = kid(ThreadStatus::Idle);
    t.settled_at = Some(30);
    let messages = [at(3, Role::User, &told("Ready.", None, None))];
    let phone = Phone::new(vec![]);
    phone.hear(NetMsg::Event(Event::ThreadCreated(t)));
    phone.core.open("a".into());
    let limits = |asked: Vec<Request>| {
        let its = asked.into_iter().filter_map(|r| match r {
            Request::GetTimelinePage {
                thread_id, limit, ..
            } if thread_id.0 == KID => Some(limit),
            _ => None,
        });
        its.collect::<Vec<_>>()
    };
    assert_eq!(limits(phone.reply_all(&messages, &[])), [1]);
    let (key, card) = phone.told_cards().remove(0);
    assert_eq!(card.line, "Ready.");
    phone.core.fold(key, true);
    assert_eq!(phone.body().unwrap().text, "Ready.");
    let more = limits(phone.reply_all(&messages, &[]));
    assert!(more.len() == 1 && more[0] > 1, "{more:?}");
}

#[test]
fn one_that_stopped_says_why_if_that_is_known() {
    let stopped = ChildReport {
        title: "Checkout design",
        id: KID,
        ..Default::default()
    };
    let text = stopped.to_string();
    let phone = Phone::with(
        kid(ThreadStatus::Idle),
        vec![at(3, Role::User, &text)],
        vec![],
    );
    let card = phone.told_cards().remove(0).1;
    assert_eq!((card.state, &*card.line), (WorkerState::Stopped, "Stopped"));
    phone.hear(NetMsg::Event(Event::TurnCompleted {
        thread_id: tid(KID),
        turn_id: TurnId("x".into()),
        ok: false,
        error: Some("no credit".into()),
        usage: None,
    }));
    let card = phone.told_cards().remove(0).1;
    assert_eq!(card.state, WorkerState::Failed);
    assert!(card.line.contains("no credit"), "{}", card.line);
}

fn question(text: &str) -> Question {
    let option = |label: &str, description: &str| QuestionOption {
        label: label.into(),
        description: description.into(),
    };
    Question {
        header: String::new(),
        question: text.into(),
        options: vec![
            option("Yes", "Recommended. Most buyers come once."),
            option("No", "Everyone signs up first."),
        ],
        multi_select: false,
        allow_other: true,
    }
}

/// Its turn is over, and two questions wait.
fn asking() -> Phone {
    let phone = Phone::with(
        kid(ThreadStatus::Working),
        vec![at(1, Role::User, "Go"), at(3, Role::Assistant, "Started.")],
        vec![turn(KID, 15, None)],
    );
    let of = |e| phone.hear(NetMsg::Event(e));
    let input = r#"{"file":"docs/checkout.md"}"#;
    of(Event::ToolCallStarted {
        thread_id: tid(KID),
        call_id: "s".into(),
        name: "mcp__bunshn__show".into(),
        input_summary: "".into(),
        input_json: input.into(),
    });
    of(Event::ToolCallFinished {
        thread_id: tid(KID),
        call_id: "s".into(),
        ok: true,
        output_excerpt: "".into(),
    });
    of(Event::MessageAppended {
        thread_id: tid(KID),
        role: Role::Assistant,
        text: "# Plan\n\nThe design is ready.".into(),
        message_id: None,
    });
    of(Event::TurnCompleted {
        thread_id: tid(KID),
        turn_id: TurnId("x".into()),
        ok: true,
        error: None,
        usage: None,
    });
    of(Event::ApprovalRequested {
        thread_id: tid(KID),
        approval_id: ApprovalId(ASK.into()),
        tool_name: asks::ASKED_AFTER.into(),
        input_summary: "".into(),
        input_json: "{}".into(),
        call_id: None,
    });
    of(Event::QuestionAsked {
        thread_id: tid(KID),
        approval_id: ApprovalId(ASK.into()),
        questions: vec![question("May guests pay?"), question("Keep the old page?")],
    });
    of(Event::ThreadUpdated(kid(ThreadStatus::NeedsYou)));
    phone.asked();
    phone
}

#[test]
fn a_card_that_asks_has_the_outcome_and_document_too() {
    let phone = asking();
    // Near the end of the chat, not where its work began.
    assert_eq!(phone.order(), ["Go", "Started.", "row x1"]);
    let card = phone.card();
    assert_eq!(card.state, WorkerState::NeedsYou);
    assert_eq!(card.line, "The design is ready.");
    assert_eq!(card.doc.unwrap().name, "checkout.md");
    assert_eq!(card.ago, asks::asked_at(&ApprovalId(ASK.into())));
    assert_eq!(card.since, None);
    let ask = card.ask.unwrap();
    assert_eq!(ask.questions.len(), 2);
    assert_eq!(ask.questions[0].options[0].label, "Yes");
}

#[test]
fn one_question_shows_at_a_time_and_what_is_filled_in_stays() {
    let phone = asking();
    let page = |at| {
        let ask = phone.ask();
        let half = ask
            .questions
            .iter()
            .map(|q| (q.picked.clone(), q.typed.clone()));
        let (picked, typed) = half.unzip();
        let p = question_page(ask.questions, picked, typed, at);
        (p.at, p.label, p.back, p.next, p.submit)
    };
    let is = |at, l: &str, back, next, submit| (at, l.to_owned(), back, next, submit);
    assert_eq!(page(None), is(0, "1 of 2", false, false, false));
    phone.core.fill(
        ASK.into(),
        vec![vec!["Yes".into()], vec![]],
        vec!["".into(); 2],
    );
    assert_eq!(page(Some(0)), is(0, "1 of 2", false, true, false));
    // Shown again later, it goes on where it was left.
    assert_eq!(page(None), is(1, "2 of 2", true, false, false));
    // Dictated words go behind what is typed, wherever the card is by then.
    let before = phone.ask().filled;
    phone.core.dictated(ASK.into(), 1, "for a".into());
    phone.core.dictated(ASK.into(), 1, "month".into());
    let ask = phone.ask();
    assert!(ask.filled > before, "the card reads it again");
    assert_eq!(ask.questions[1].typed, "for a month");
    assert_eq!(ask.questions[0].picked, ["Yes"]);
    assert_eq!(page(None), is(1, "2 of 2", true, false, true));
    phone.core.dictated("gone".into(), 0, "lost".into());
    // It is written down for when the app is ended.
    phone.core.save();
    let half = [
        HalfAnswer {
            picks: vec!["Yes".into()],
            typed: String::new(),
        },
        HalfAnswer {
            picks: vec![],
            typed: "for a month".into(),
        },
    ];
    let to = MessageTo::Answer(tid(KID), ApprovalId(ASK.into()));
    let kept = Request::SetUnsent(unsent_answer(to, &half));
    assert!(phone.asked().0.contains(&kept));
}

#[test]
fn a_document_is_read_where_the_sub_thread_works_then_beside_the_chat() {
    let mut t = kid(ThreadStatus::Idle);
    t.workspace = Workspace::Worktree {
        path: "/wt/checkout".into(),
        branch: "b".into(),
    };
    let text = told("Ready.", Some(Document::File("docs/a.md")), None);
    let phone = Phone::with(t, vec![at(3, Role::User, &text)], vec![]);
    let doc = |phone: &Phone| phone.told_cards().remove(0).1.doc.unwrap();
    let crate::places::Spot::File { path, .. } = doc(&phone).spot else {
        panic!()
    };
    let missing = || {
        Err(ProtoError {
            code: ErrorCode::BadRequest,
            message: "no such path: docs/a.md".into(),
        })
    };
    let file = Ok(Response::File(bunshn_protocol::FileText {
        path: "docs/a.md".into(),
        size: 2,
        text: Some("Hi".into()),
        truncated: false,
        version: None,
    }));
    let read = |replies: Vec<Reply>| {
        let mut asked = Vec::new();
        let serve = async {
            for reply in replies {
                let (id, req) = loop {
                    let (id, req) = phone.requests.recv().await.unwrap();
                    if let Request::ReadFile { thread_id, path } = req {
                        break (id, (thread_id.0, path));
                    }
                };
                asked.push(req);
                phone.hear(NetMsg::Response(id, reply));
            }
        };
        let get = phone.core.document(KID.into(), path.clone());
        let (got, ()) = smol::block_on(smol::future::zip(get, serve));
        (got.map(|f| f.text).map_err(|e| e.to_string()), asked)
    };
    let there = (KID.to_owned(), "docs/a.md".to_owned());
    let here = ("a".to_owned(), "docs/a.md".to_owned());
    let both = vec![there.clone(), here];
    // Its folder is gone after a merge.
    assert_eq!(
        read(vec![missing(), file.clone()]),
        (Ok("Hi".into()), both.clone())
    );
    let gone = Err("No longer there".to_owned());
    assert_eq!(read(vec![missing(), missing()]), (gone, both));
    assert_eq!(doc(&phone).line, "No longer there");
    assert_eq!(read(vec![file]), (Ok("Hi".into()), vec![there]));
    assert_eq!(doc(&phone).line, "File in Shop");
}
