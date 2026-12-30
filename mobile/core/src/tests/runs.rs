//! The commands of an agent and the desktop's terminal, read on the phone (`runs`).

use bunshn_protocol::{Run, RunOp, TerminalOf};

use super::*;
use crate::runs::{Colours, Command, CommandIs, Ink, Output};

const LOOK: Colours = Colours {
    dark: true,
    text: 0xffffff,
    back: 0,
    cursor: 0xff6b4a,
};

fn run(id: u64, command: &str) -> Run {
    Run {
        id,
        command: command.into(),
        started_at: now_ms() - 12 * 60_000,
        ended_at: None,
        code: None,
        last_line: String::new(),
        action: None,
        setup: false,
    }
}

fn ended(id: u64, command: &str, code: Option<i32>) -> Run {
    Run {
        ended_at: Some(now_ms()),
        code,
        ..run(id, command)
    }
}

fn of(run: Option<u64>) -> TerminalOf {
    TerminalOf {
        thread_id: tid("a"),
        run,
    }
}

fn opened(output: &str, end: u64, cols: u16) -> Reply {
    Ok(Response::RunOpened {
        scrollback: output.into(),
        end,
        cols,
        rows: 5,
    })
}

impl Phone {
    /// Its commands are on screen, with the first of them; the desktop has no terminal open.
    fn with_runs(runs: Vec<Run>) -> Self {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.asked();
        phone.look(runs.first().map(|r| r.id));
        phone.serve(&runs, None);
        phone
    }

    fn look(&self, run: Option<u64>) {
        self.core.watch_command("a".into(), run);
    }

    /// Answer what is asked: `shell` is the desktop's terminal. Gives back which terminals it asked
    /// for, and what it follows.
    fn serve(&self, runs: &[Run], shell: Option<&Reply>) -> (Vec<u64>, Vec<TerminalOf>) {
        let (mut asked, mut follows) = (vec![], vec![]);
        while let Ok((id, req)) = self.requests.try_recv() {
            let reply = match req {
                Request::GetRuns { .. } => Ok(Response::Runs(runs.to_vec())),
                Request::WatchTerminal { .. } => {
                    asked.push(0);
                    let none = Err(ProtoError {
                        code: ErrorCode::BadRequest,
                        message: "no terminal".into(),
                    });
                    shell.cloned().unwrap_or(none)
                }
                Request::Run {
                    id,
                    op: RunOp::Watch,
                    ..
                } => {
                    asked.push(id);
                    opened("$ go\r\n", 6, 20)
                }
                Request::Follow { terminals, .. } => {
                    follows = terminals;
                    Ok(Response::Ok)
                }
                _ => continue,
            };
            self.hear(NetMsg::Response(id, reply));
        }
        (asked, follows)
    }

    fn wrote(&self, id: u64, offset: u64, data: &str) {
        self.hear(NetMsg::Ephemeral(EphemeralEvent::RunOutput {
            thread_id: tid("a"),
            id,
            offset,
            data: data.into(),
        }));
    }

    fn output(&self) -> Output {
        smol::block_on(self.core.output(0, LOOK))
    }

    fn text(&self) -> Vec<String> {
        let lines = self.output().lines.unwrap_or_default();
        lines.into_iter().map(|l| l.text).collect()
    }

    fn commands(&self) -> Vec<Command> {
        self.core.commands("a".into()).list
    }

    /// One command that has written this for a terminal of `cols` columns.
    fn reads(output: &str, cols: u16) -> Output {
        let phone = Phone::with_runs(vec![]);
        phone.look(Some(0));
        phone.serve(&[], Some(&opened(output, output.len() as u64, cols)));
        phone.output()
    }
}

#[test]
fn a_line_that_a_wide_terminal_broke_is_one_line_again() {
    let read = |s: &str| {
        let lines = Phone::reads(s, 10).lines.unwrap();
        lines.into_iter().map(|l| l.text).collect::<Vec<_>>()
    };
    // 24 characters in 10 columns, then a line that ends by itself at the edge.
    let out = "abcdefghijklmnopqrstuvwx\r\n1234567890\r\nend\r\n";
    let whole = "abcdefghijklmnopqrstuvwx";
    assert_eq!(read(out), [whole, "1234567890", "end", " "]);
    // Drawn over, as a progress bar is, and in the middle of what was already there.
    assert_eq!(read("10 %\r100 %\r\n\x1b[1Adone:"), ["done: "]);
    // A character that is two columns wide does not fit in the last one.
    assert_eq!(
        read("123456789\u{4f60}!\r\n"),
        ["123456789\u{4f60}!".to_owned(), " ".into()]
    );
}

#[test]
fn a_program_that_draws_the_whole_screen_keeps_its_rows() {
    let out = Phone::reads("before\r\n\x1b[?1049h\x1b[H0123456789ab", 10);
    let lines: Vec<_> = out.lines.unwrap().into_iter().map(|l| l.text).collect();
    assert!(out.screen);
    assert_eq!(lines, ["0123456789", "ab "]);
    let out = Phone::reads("before\r\n\x1b[?1049h\x1b[H0123\x1b[?1049lafter", 10);
    assert!(!out.screen);
    assert_eq!(out.lines.unwrap()[1].text, "after ");
}

#[test]
fn output_has_its_colours() {
    let inks = |s: &str| Phone::reads(s, 40).lines.unwrap().remove(0).inks;
    let cursor = |at| Ink {
        start: at,
        end: at + 1,
        colour: Some(0),
        behind: Some(0xff6b4a),
        ..Ink::default()
    };
    let ink = |start, end| Ink {
        start,
        end,
        ..Ink::default()
    };
    // An emoji is two units in Kotlin.
    let green = Ink {
        colour: Some(0xa6e3a1),
        bold: true,
        ..ink(3, 5)
    };
    assert_eq!(inks("\u{1f600} \x1b[1;32mok\x1b[0m."), [green, cursor(6)]);
    let of = |s: &str| inks(&format!("{s}x\x1b[0m\x1b[?25l"));
    let one = |i: Ink| {
        vec![Ink {
            start: 0,
            end: 1,
            ..i
        }]
    };
    let (colour, behind) = (Some(0x010203), Some(0xff0000));
    let made = Ink {
        colour,
        behind,
        ..ink(0, 1)
    };
    assert_eq!(of("\x1b[38;2;1;2;3;48;5;196m"), one(made));
    // Swapped, the app's own colours are named.
    let (colour, behind) = (Some(0), Some(0xffffff));
    let swapped = Ink {
        colour,
        behind,
        ..ink(0, 1)
    };
    assert_eq!(of("\x1b[7m"), one(swapped));
    let faint = Ink {
        faint: true,
        underline: true,
        ..ink(0, 1)
    };
    assert_eq!(of("\x1b[2;4m"), one(faint));
    assert_eq!(of(""), []);
    // What is hidden is not told.
    assert_eq!(
        Phone::reads("\x1b[8mkey\x1b[0m.", 40).lines.unwrap()[0].text,
        "   . "
    );
}

#[test]
fn old_lines_go_and_the_others_stay_where_they_are() {
    let phone = Phone::with_runs(vec![run(7, "npm run dev")]);
    let mut end = 6;
    let mut write = |from: usize, to: usize| {
        let out: String = (from..to).map(|i| format!("line {i}\r\n")).collect();
        phone.wrote(7, end, &out);
        end += out.len() as u64;
        phone.output().lines.unwrap()
    };
    let few = write(0, 10);
    let key = |lines: &[crate::runs::Line], text: &str| {
        lines.iter().find(|l| l.text == text).map(|l| l.key)
    };
    let many = write(10, 2000);
    assert_eq!(key(&few, "line 9"), key(&many, "line 9"));
    assert!(key(&many, "line 9").is_some());
    let more = write(2000, 9000);
    assert_eq!(key(&more, "line 9"), None);
    assert_eq!(more.len(), 2005);
    let key = |text| key(&more, text).unwrap();
    assert_eq!(key("line 8999") - key("line 8000"), 999);
    assert_eq!(key("line 8999"), 9000);
    // A line without an end is cut, as the phone lays it out whole.
    let long = Phone::reads(&"x".repeat(9000), 100).lines.unwrap();
    assert!(long.len() > 3 && long.iter().all(|l| l.text.len() <= 2100));
}

#[test]
fn a_command_is_followed_while_it_is_on_screen() {
    let runs = [run(7, "npm run dev"), run(8, "cargo watch")];
    let phone = Phone::new(vec![]);
    phone.core.open("a".into());
    phone.asked();
    // The list alone wants no output.
    phone.core.read_commands("a".into());
    assert_eq!(phone.serve(&runs, None), (vec![], vec![]));
    let list = phone.core.commands("a".into());
    assert_eq!((list.known, list.running), (true, 2));

    phone.look(Some(7));
    let follows = vec![of(Some(7)), of(None)];
    assert_eq!(phone.serve(&runs, None), (vec![0, 7], follows));
    assert_eq!(phone.text(), ["$ go", " "]);
    phone.wrote(7, 6, "ready");
    // Some of it comes twice.
    phone.wrote(7, 8, "ady!");
    assert_eq!(phone.text(), ["$ go", "ready! "]);
    // Another one's is not mixed in.
    phone.wrote(8, 6, "no");
    assert_eq!(phone.text(), ["$ go", "ready! "]);
    // Some is missing: it is asked for again.
    phone.wrote(7, 50, "later");
    assert_eq!(phone.serve(&runs, None).0, [7]);

    phone.look(Some(8));
    let follows = vec![of(Some(8)), of(None)];
    assert_eq!(phone.serve(&runs, None), (vec![8], follows));
    phone.core.leave_commands();
    assert_eq!(phone.serve(&runs, None), (vec![], vec![]));
    phone.wrote(8, 6, "unseen");
    phone.look(Some(8));
    assert_eq!(phone.text()[0], "$ go");
}

#[test]
fn output_waits_for_something_new_and_answers_no_program() {
    let phone = Phone::with_runs(vec![run(7, "npm run dev")]);
    let now = phone.output();
    let next = phone.core.output(now.version, LOOK);
    let writes = async {
        smol::Timer::after(Duration::from_millis(20)).await;
        // It asks the terminal where its cursor is, and what it is.
        phone.wrote(7, 6, "\x1b[6n\x1b[cnews");
    };
    let (next, ()) = smol::block_on(smol::future::zip(next, writes));
    assert_eq!(next.lines.unwrap()[1].text, "news ");
    assert_eq!(phone.asked().0, []);
    // Output alone does not draw the rest of the app again.
    let drawn = phone.told.3.lock().unwrap().len();
    phone.wrote(7, 17, "!");
    assert_eq!(phone.told.3.lock().unwrap().len(), drawn);
    assert_eq!(phone.text()[1], "news! ");
}

#[test]
fn the_list_says_how_each_command_is() {
    let runs = vec![
        ended(1, "cargo test", Some(101)),
        ended(2, "cargo build", Some(0)),
        ended(3, "sleep 9", None),
        run(4, "npm run dev"),
        run(5, "cat <<E\nsecret\nE"),
    ];
    let phone = Phone::with_runs(runs);
    let said = || {
        let line = |c: Command| (c.run, c.title, c.line, c.is);
        phone.commands().into_iter().map(line).collect::<Vec<_>>()
    };
    let is = |run, title: &str, line: &str, is| (run, title.to_owned(), line.to_owned(), is);
    let going = "Running \u{b7} 12 min";
    let failed = "Ended with exit code 101";
    let all = [
        is(5, "cat <<E \u{2026}", going, CommandIs::Running),
        is(4, "npm run dev", going, CommandIs::Running),
        is(3, "sleep 9", "Stopped", CommandIs::Ended),
        is(2, "cargo build", "Ended with exit code 0", CommandIs::Ended),
        is(1, "cargo test", failed, CommandIs::Failed),
    ];
    assert_eq!(said(), all);

    let hears = |run: Run| {
        let before = phone.told.3.lock().unwrap().len();
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::RunChanged {
            thread_id: tid("a"),
            run,
        }));
        phone.told.3.lock().unwrap().len() > before
    };
    // A new last line comes every second: nothing to draw.
    let wrote = Run {
        last_line: "ok".into(),
        ..run(4, "npm run dev")
    };
    assert!(!hears(wrote));
    assert!(hears(ended(4, "npm run dev", Some(1))));
    assert!(hears(run(6, "make")));
    assert_eq!(phone.core.commands("a".into()).running, 2);
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::RunRemoved {
        thread_id: tid("a"),
        id: 1,
    }));
    let ids: Vec<_> = phone.commands().iter().map(|c| c.run).collect();
    assert_eq!(ids, [6, 5, 4, 3, 2]);
    // Another thread has none of them.
    assert_eq!(phone.core.commands("b".into()), Default::default());
}

#[test]
fn a_command_that_ended_keeps_its_output_without_a_cursor() {
    let phone = Phone::with_runs(vec![run(7, "npm run dev")]);
    phone.wrote(7, 6, "bye");
    assert_eq!(phone.text(), ["$ go", "bye "]);
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::RunChanged {
        thread_id: tid("a"),
        run: ended(7, "npm run dev", Some(0)),
    }));
    assert_eq!(phone.text(), ["$ go", "bye"]);
}

#[test]
fn without_a_connection_the_last_output_stays_with_its_time() {
    let runs = [run(7, "npm run dev")];
    let phone = Phone::with_runs(runs.to_vec());
    phone.wrote(7, 6, "half");
    assert_eq!(phone.commands()[0].seen_at, None);
    let before = now_ms();
    phone.hear(gone());
    assert!(phone.commands()[0].seen_at.is_some_and(|at| at >= before));
    assert_eq!(phone.text(), ["$ go", "half"]);
    let stop = phone.core.stop_command("a".into(), 7);
    assert!(smol::block_on(stop).is_err());

    // Also when it is looked at only then, and it asks for all of it again later.
    phone.core.leave_commands();
    phone.look(Some(7));
    assert_eq!(phone.text(), ["$ go", "half"]);
    phone.hear(NetMsg::Online(None, vec![]));
    let follows = vec![of(Some(7)), of(None)];
    assert_eq!(phone.serve(&runs, None), (vec![0, 7], follows));
    assert_eq!(phone.commands()[0].seen_at, None);
}

#[test]
fn the_desktops_terminal_can_be_read() {
    let phone = Phone::with_runs(vec![run(7, "npm run dev")]);
    let shell = |data: &str| {
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::TerminalOutput {
            thread_id: tid("a"),
            offset: 0,
            data: data.into(),
        }));
    };
    let ids = || phone.commands().iter().map(|c| c.run).collect::<Vec<_>>();
    assert_eq!(ids(), [7]);
    // It is opened: its first output says so, and more of it is not wanted.
    shell("$ ");
    assert_eq!(ids(), [7, 0]);
    assert_eq!(phone.serve(&[], None).1, [of(Some(7))]);
    phone.look(Some(0));
    let open = opened("$ ls\r\n", 6, 80);
    assert_eq!(phone.serve(&[], Some(&open)), (vec![0], vec![of(None)]));
    assert_eq!(phone.text(), ["$ ls", " "]);
    assert_eq!(phone.commands()[1].line, "Read only");

    // Its end is seen, and then it is gone.
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::TerminalExited {
        thread_id: tid("a"),
        code: Some(0),
    }));
    assert_eq!(phone.commands()[1].line, "Ended");
    assert_eq!(phone.text(), ["$ ls"]);
    phone.look(Some(7));
    assert_eq!(ids(), [7]);
}

#[test]
fn stop_is_sent_once_it_is_pressed() {
    let phone = Phone::with_runs(vec![run(7, "npm run dev")]);
    let (done, asked) = {
        let serve = async {
            let (id, req) = phone.requests.recv().await.unwrap();
            phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
            req
        };
        let stop = phone.core.stop_command("a".into(), 7);
        smol::block_on(smol::future::zip(stop, serve))
    };
    assert!(done.is_ok());
    let stop = Request::Run {
        thread_id: tid("a"),
        id: 7,
        op: RunOp::Stop,
    };
    assert_eq!(asked, stop);
}

#[test]
fn accents_without_end_make_no_huge_line() {
    let mark = "\u{301}";
    let lines = Phone::reads(&format!("e{}f", mark.repeat(100_000)), 20);
    let lines = lines.lines.unwrap();
    assert_eq!(lines[0].text.trim_end(), format!("e{}f", mark.repeat(8)));
    // Every place of rows that wrap has some.
    let cell = format!("e{}", mark.repeat(50));
    let lines = Phone::reads(&cell.repeat(20 * 200), 20).lines.unwrap();
    assert!(lines.len() > 1);
    assert!(lines.iter().all(|l| l.text.len() < 2000 + 20 * 17));
}

#[test]
fn accents_that_keep_coming_are_not_all_kept() {
    let phone = Phone::with_runs(vec![run(1, "go")]);
    let mut at = 6;
    // Link and colour of the line stay.
    let start = "\x1b]8;;https://a.invalid\x07\x1b[31me";
    for part in [start.to_owned(), "\u{301}".repeat(200_000)] {
        phone.wrote(1, at, &part);
        at += part.len() as u64;
    }
    let mut me = lock(&phone.core.inner);
    assert!(me.state.commands.most_marks() < 200_000);
    drop(me);
    let line = phone.output().lines.unwrap()[1].clone();
    assert_eq!(line.text.trim_end().chars().count(), 9);
    assert!(line.inks[0].colour.is_some());
}

#[test]
fn an_update_that_does_not_end_is_shown() {
    let phone = Phone::with_runs(vec![run(1, "go")]);
    phone.wrote(1, 6, "\x1b[?2026hhalf");
    let first = phone.output();
    assert!(!phone.text().iter().any(|l| l.contains("half")));
    // Nothing more comes, and it shows all the same.
    let next = smol::block_on(phone.core.output(first.version, LOOK));
    assert!(next.lines.unwrap().iter().any(|l| l.text.contains("half")));
    // One that ends is shown at once.
    phone.wrote(1, 6 + 12, "\x1b[?2026h and whole\x1b[?2026l");
    assert!(phone.text().iter().any(|l| l.contains("half and whole")));
}

#[test]
fn an_update_that_goes_on_and_on_is_not_held_back() {
    let phone = Phone::with_runs(vec![run(1, "go")]);
    // Each start of one puts off its end.
    let part = format!("\x1b[?2026h{}\r\n", "x".repeat(990));
    let mut at = 6;
    for _ in 0..100 {
        phone.wrote(1, at, &part);
        at += part.len() as u64;
    }
    assert!(phone.text().iter().any(|l| l.contains("xxx")));
}

#[test]
fn a_script_is_played_only_where_the_computer_can_and_as_written() {
    use crate::play::PlayState;
    use bunshn_protocol::ScriptShell;
    let phone = Phone::with_runs(vec![]);
    let button = |lang: &str| {
        phone
            .core
            .play("a".into(), lang.into(), "echo \u{202e}x".into())
    };
    assert_eq!(button("bash"), None, "an older computer");
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::RunsScripts));
    assert_eq!(button("rust"), None);
    let play = button("bash").unwrap();
    assert_eq!(play.shown, "echo \u{27e8}U+202E\u{27e9}x");
    assert_eq!(play.state, PlayState::Ready);

    let serve = async {
        let (id, req) = phone.requests.recv().await.unwrap();
        let mut script = run(9, "echo \u{202e}x");
        script.action = Some("bash script".into());
        phone.hear(NetMsg::Response(id, Ok(Response::Runs(vec![script]))));
        req
    };
    let start = phone
        .core
        .run_script("a".into(), "bash".into(), "echo \u{202e}x\n".into());
    let (id, asked) = smol::block_on(smol::future::zip(start, serve));
    assert_eq!(id.unwrap(), 9);
    let sent = Request::RunScript {
        thread_id: tid("a"),
        shell: ScriptShell::Bash,
        script: "echo \u{202e}x".into(),
    };
    assert_eq!(asked, sent);
    assert_eq!(button("bash").unwrap().state, PlayState::Running { run: 9 });
}
