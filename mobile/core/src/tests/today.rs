//! What the agents did since midnight (`today`).

use bunshn_protocol::{ThreadActivity, TurnId, TurnInfo, Usage, Wait};

use super::search::{Asks, beside, hear_beside, listed};
use super::*;
use crate::today::{DayLine, Today, midnight};

const MIN: i64 = 60_000;

fn turn(id: &str, cost: f64) -> TurnInfo {
    TurnInfo {
        turn_id: TurnId("t".into()),
        thread_id: tid(id),
        started_at: 1,
        finished_at: Some(2),
        ok: Some(true),
        has_checkpoint: false,
        reverted: false,
        files_changed: 0,
        additions: 0,
        deletions: 0,
        usage: Some(Usage {
            input_tokens: 1,
            output_tokens: 1,
            cost_usd: cost,
            context_used: None,
            context_window: None,
        }),
    }
}

fn did(id: &str, costs: &[f64], waits: &[(i64, Option<i64>)]) -> ThreadActivity {
    let wait = |&(started_at, ended_at): &_| Wait {
        started_at,
        ended_at,
    };
    ThreadActivity {
        thread_id: tid(id),
        turns: costs.iter().map(|c| turn(id, *c)).collect(),
        waits: waits.iter().map(wait).collect(),
    }
}

/// The next time that a computer is asked, and since when.
fn asked(requests: &Asks) -> (u64, i64) {
    loop {
        if let (id, Request::Overview { since }) = requests.recv_blocking().unwrap() {
            return (id, since);
        }
    }
}

fn answer(all: Vec<ThreadActivity>) -> impl FnOnce(u64) -> NetMsg {
    |id| NetMsg::Response(id, Ok(Response::Overview(all)))
}

/// Ask, and let the computer in use answer.
fn ask(phone: &Phone, all: Vec<ThreadActivity>) -> Today {
    std::thread::scope(|s| {
        let ask = s.spawn(|| smol::block_on(phone.core.ask_today()));
        phone.hear(answer(all)(asked(&phone.requests).0));
        ask.join().unwrap();
    });
    phone.core.today()
}

fn say(lines: &[DayLine]) -> Vec<String> {
    let line = |l: &DayLine| format!("{} | {} | {}", l.title, l.about, l.amount);
    lines.iter().map(line).collect()
}

fn is(id: &str, status: ThreadStatus) -> Thread {
    Thread {
        status,
        ..thread(id, "p", 1)
    }
}

#[test]
fn the_day_begins_at_the_midnight_of_the_phone() {
    const HOUR: i64 = 60 * MIN;
    // Half past one in the night of the third day, two hours ahead of UTC.
    let now = 2 * 24 * HOUR - HOUR / 2;
    assert_eq!(midnight(now, &|_| 120), 2 * 24 * HOUR - 2 * HOUR);
    assert_eq!(midnight(now, &|_| 0), 24 * HOUR);
    assert_eq!(midnight(now, &|_| -300), 24 * HOUR + 5 * HOUR);
    // The clock went forward at one: midnight was still an hour ahead only.
    let changed = 47 * HOUR + 1;
    let offset = |at| if at < changed { 60 } else { 120 };
    assert_eq!(midnight(changed + HOUR / 4, &offset), 47 * HOUR);
}

#[test]
fn all_computers_are_counted_together_and_one_that_is_away_is_not() {
    let (phone, [_, b]) = two();
    phone.hear(listed(vec![
        is("a", ThreadStatus::Working),
        is("w", ThreadStatus::NeedsYou),
    ]));
    let other = beside(&phone, &b, listed(vec![is("x", ThreadStatus::Working)]));
    let core = &phone.core;
    std::thread::scope(|s| {
        let ask = s.spawn(|| smol::block_on(core.ask_today()));
        let (id, since) = asked(&other);
        let (now, long) = (now_ms(), 24 * 60 * MIN);
        assert!(since <= now && now - since < long, "{since}");
        hear_beside(&phone, &b, answer(vec![did("x", &[2.0, 0.6], &[])])(id));
        while !core.today().known {
            std::thread::yield_now();
        }
        // What is there already counts; the one in use has not answered.
        let t = core.today();
        assert!(t.waiting && t.away.is_empty());
        assert_eq!((t.work, t.need_you, &*t.spent), (1, 0, "$2.60"));
        let (id, _) = asked(&phone.requests);
        phone.hear(answer(vec![did("a", &[1.3], &[])])(id));
        ask.join().unwrap();
    });
    let t = core.today();
    assert_eq!((t.work, t.need_you, &*t.spent), (2, 1, "$3.90"));
    assert_eq!(say(&t.costs)[0], "x | Site · 2 turns | $2.60");
    assert_eq!((&t.costs[0].computer, t.costs[0].part), (&b, 1.0));
    assert_eq!(t.costs[1].part, 0.5);

    let why = "gone".into();
    hear_beside(&phone, &b, NetMsg::Offline(Link::Offline { why }));
    let t = core.today();
    assert_eq!((t.work, t.need_you, &*t.spent), (1, 1, "$1.30"));
    assert_eq!(t.away, ["127.0.0.1 is away: not counted"]);
    // Asked again without it, it is given up and stays named.
    let t = ask(&phone, vec![did("a", &[1.3], &[])]);
    assert!(!t.waiting);
    assert_eq!((t.away.len(), &*t.spent), (1, "$1.30"));
}

#[test]
fn a_thread_whose_sub_threads_work_is_at_work() {
    let (phone, _) = two();
    let kid = Thread {
        parent_id: Some(tid("a")),
        origin: Some(ThreadOrigin::Agent),
        ..is("k", ThreadStatus::Working)
    };
    phone.hear(listed(vec![is("a", ThreadStatus::Idle), kid]));
    let t = ask(&phone, vec![]);
    let g = phone.core.glance();
    assert_eq!((t.work, t.need_you), (1, 0));
    assert_eq!((g.at_work, g.needs_you), (1, 0));
}

#[test]
fn a_computer_that_is_unpaired_or_refuses_the_phone_is_not_counted() {
    let (phone, [_, b]) = two();
    let other = beside(&phone, &b, listed(vec![is("x", ThreadStatus::Idle)]));
    let core = &phone.core;
    std::thread::scope(|s| {
        let ask = s.spawn(|| smol::block_on(core.ask_today()));
        let (id, _) = asked(&other);
        hear_beside(&phone, &b, answer(vec![did("x", &[2.0], &[])])(id));
        let (id, _) = asked(&phone.requests);
        phone.hear(answer(vec![did("a", &[1.0], &[])])(id));
        ask.join().unwrap();
    });
    assert_eq!(core.today().spent, "$3.00");
    for _ in 0..2 {
        phone.hear(NetMsg::Offline(Link::Unknown));
    }
    let left = || lock(&core.inner).day.computers();
    assert_eq!(left(), std::slice::from_ref(&b));
    core.forget(b);
    assert!(left().is_empty());
}

#[test]
fn the_largest_are_named_and_the_others_are_one_line() {
    let ids = ["a", "b", "c", "d", "e"];
    let phone = Phone::new(vec![]);
    let list = ids.map(|id| is(id, ThreadStatus::Idle));
    phone.hear(listed(list.to_vec()));
    let costs = [0.5, 3.0, 1.0, 2.0, 4.0];
    let mut all: Vec<_> = ids
        .iter()
        .zip(costs)
        .map(|(id, c)| did(id, &[c], &[]))
        .collect();
    // Nothing is said of one that cost nothing, or of a cost that is none.
    all.push(did("free", &[0.0, f64::NAN, -3.0, f64::INFINITY], &[]));
    let titles = |t: &Today| -> Vec<String> { t.costs.iter().map(|l| l.title.clone()).collect() };
    let t = ask(&phone, all.clone());
    assert_eq!(titles(&t), ["e", "b", "d", "c", "a"]);
    // One that was deleted is counted, and cannot be opened, however much it cost.
    all.push(did("gone", &[90.0], &[]));
    let t = ask(&phone, all);
    assert_eq!(titles(&t), ["e", "b", "d", "c", "2 others"]);
    let last = t.costs.last().unwrap();
    assert_eq!((&*last.thread_id, &*last.amount), ("", "$90.50"));
    assert_eq!((last.part, &*t.spent), (1.0, "$100"));
}

#[test]
fn waits_count_from_midnight_and_two_questions_at_once_are_one() {
    let phone = Phone::new(vec![]);
    let list = vec![
        is("a", ThreadStatus::Idle),
        is("b", ThreadStatus::NeedsYou),
        is("c", ThreadStatus::Idle),
    ];
    phone.hear(listed(list));
    let now = now_ms();
    let since = midnight(now, &|at| phone.core.listener.offset(at));
    // As much as there is of today, if it has just begun.
    let early = (now - since).min(20 * MIN);
    let day = vec![
        did(
            "a",
            &[],
            &[
                (since - 90 * MIN, Some(since + 3 * MIN)),
                (since + 10 * MIN, Some(since + 20 * MIN)),
                (since + 12 * MIN, Some(since + 25 * MIN)),
                (since + 13 * MIN, Some(since + 14 * MIN)),
            ],
        ),
        did("b", &[], &[(now - early, None), (now - early / 2, None)]),
        did(
            "c",
            &[],
            &[(since + 40 * MIN, Some(since + 40 * MIN + 900))],
        ),
    ];
    ask(&phone, day);
    // Late in the day, whenever this runs.
    let t = lock(&phone.core.inner).today(now.max(since + 60 * MIN));
    let of = |id: &str| t.waits.iter().find(|l| l.thread_id == id).unwrap().clone();
    assert_eq!((&*of("a").amount, &*of("a").about), ("18 min", "Site"));
    assert!(!of("a").needs_you);
    // Answered at once.
    assert_eq!(t.waits.len(), 2);
    assert!(of("b").needs_you && of("b").about == "Needs you");
    if now >= since + 60 * MIN {
        assert_eq!((&*of("b").amount, &*t.waited), ("20 min", "38 min"));
    }
}

#[test]
fn it_is_time_to_ask_again_when_a_turn_begins_or_ends() {
    let phone = Phone::new(vec![]);
    phone.hear(listed(vec![is("a", ThreadStatus::Idle)]));
    let before = ask(&phone, vec![]);
    assert!(before.costs.is_empty() && before.known);
    assert_eq!((&*before.spent, &*before.waited), ("$0.00", "0 min"));
    assert_eq!(phone.core.today().now, before.now);
    phone.hear(listed(vec![is("a", ThreadStatus::Working)]));
    assert_ne!(phone.core.today().now, before.now);
}

#[test]
fn an_answer_to_an_earlier_question_is_not_taken() {
    let phone = Phone::new(vec![]);
    phone.hear(listed(vec![is("a", ThreadStatus::Idle)]));
    let core = &phone.core;
    std::thread::scope(|s| {
        let first = s.spawn(|| smol::block_on(core.ask_today()));
        let (old, _) = asked(&phone.requests);
        let second = s.spawn(|| smol::block_on(core.ask_today()));
        let (new, _) = asked(&phone.requests);
        phone.hear(answer(vec![did("a", &[1.0], &[])])(old));
        first.join().unwrap();
        assert!(core.today().waiting && !core.today().known);
        phone.hear(answer(vec![did("a", &[2.0], &[])])(new));
        second.join().unwrap();
        assert_eq!(core.today().spent, "$2.00");
    });
}
