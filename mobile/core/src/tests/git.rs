//! Git on the computer, from the phone (`git`).

use bunshn_protocol::{
    CheckCounts, CheckRun, CheckState, CommitFile, DirtyFile, DirtyStatus, FileAt, FileDiff,
    FileStatus, GitStatus, MergeState, PrInfo, PrState, PullRequestDetails, UnsentFile,
};

use super::*;
use crate::git::{ChecksAre, Next, PrIs, Scope};

fn status(ahead: u32, dirty: u32) -> GitStatus {
    let file = |n| DirtyFile {
        path: format!("{n}.rs"),
        status: DirtyStatus::Modified,
        staged: false,
    };
    GitStatus {
        branch: Some("retry".into()),
        upstream: Some("origin/retry".into()),
        ahead,
        behind: 0,
        dirty_files: (0..dirty).map(file).collect(),
        is_worktree: false,
        remote_url: Some("git@github.com:acme/shop.git".into()),
        default_branch: Some("main".into()),
    }
}

impl Phone {
    /// "a" is open, and its repository is like this.
    fn in_repo(status: GitStatus) -> Self {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.asked();
        phone.repo_is("a", status);
        phone
    }

    fn repo_is(&self, thread: &str, status: GitStatus) {
        self.hear(NetMsg::Event(Event::GitStatusChanged {
            thread_id: tid(thread),
            status,
        }));
    }

    /// Do `what`, and answer what that asks for.
    fn answers<T>(&self, what: impl Future<Output = T>, reply: Reply) -> (T, Request) {
        let serve = async {
            let (id, req) = self.requests.recv().await.unwrap();
            self.hear(NetMsg::Response(id, reply));
            req
        };
        smol::block_on(smol::future::zip(what, serve))
    }

    fn next(&self) -> (Next, u32, String, String) {
        let r = self.core.repo().unwrap();
        (r.next, r.dirty, r.line, r.under)
    }
}

fn no(why: &str) -> Reply {
    Err(ProtoError {
        code: ErrorCode::BadRequest,
        message: why.into(),
    })
}

#[test]
fn a_commit_is_pushed_and_then_proposed() {
    let phone = Phone::in_repo(status(0, 2));
    let step = |next, dirty, line: &str, under: &str| (next, dirty, line.into(), under.into());
    let (line, under) = ("2 files to commit", "retry");
    assert_eq!(phone.next(), step(Next::PullRequest, 2, line, under));
    phone.repo_is("a", status(1, 0));
    let (line, under) = ("1 commit to push", "retry \u{2192} origin");
    assert_eq!(phone.next(), step(Next::Push, 0, line, under));
    // Files that were left out do not stop the commit from being pushed.
    phone.repo_is("a", status(1, 1));
    assert_eq!(phone.next().0, Next::Push);
    phone.repo_is("a", status(0, 0));
    let (line, under) = ("All pushed", "retry into main");
    assert_eq!(phone.next(), step(Next::PullRequest, 0, line, under));

    // Once it is proposed there is nothing left to do.
    let made = |url: &str, state| {
        let number = Some(42);
        let url = url.to_owned();
        let mut t = thread("a", "p", 2);
        t.pr = Some(PrInfo {
            url,
            number,
            state,
            checks: None,
        });
        phone.hear(NetMsg::Event(Event::ThreadUpdated(t)));
        phone.core.repo().unwrap().pr.unwrap()
    };
    let url = "https://github.com/acme/shop/pull/42";
    let pr = made(url, PrState::Open);
    assert_eq!(
        (&*pr.title, &*pr.url, &*pr.host, pr.state),
        ("Pull request #42", url, "GitHub", PrIs::Open)
    );
    assert_eq!(phone.next(), step(Next::Nothing, 0, "", ""));
    // Only a browser opens it.
    assert_eq!(made("file:///etc/passwd", PrState::Merged).url, "");
}

#[test]
fn there_is_not_always_somewhere_to_push_to() {
    let next = |change: fn(&mut GitStatus)| {
        let mut s = status(0, 0);
        change(&mut s);
        let repo = Phone::in_repo(s).core.repo().unwrap();
        (repo.next, repo.remote)
    };
    assert_eq!(next(|s| s.upstream = None), (Next::Push, true));
    let alone = |s: &mut GitStatus| (s.remote_url, s.upstream, s.ahead) = (None, None, 1);
    assert_eq!(next(alone), (Next::Nothing, false));
    let detached = |s: &mut GitStatus| (s.branch, s.upstream) = (None, None);
    assert_eq!(next(detached), (Next::Nothing, false));
    let main = |s: &mut GitStatus| s.branch = s.default_branch.clone();
    assert_eq!(next(main), (Next::Nothing, true));
}

#[test]
fn only_the_repository_of_the_open_thread_is_known() {
    let phone = Phone::in_repo(status(0, 1));
    let version = phone.core.repo().unwrap().version;
    // Asking for it makes the computer tell it to all: that is no news.
    phone.repo_is("a", status(0, 1));
    phone.repo_is("b", status(5, 5));
    let repo = phone.core.repo().unwrap();
    assert_eq!((repo.dirty, repo.version), (1, version));
    phone.core.open("b".into());
    assert_eq!(phone.core.repo(), None);
    phone.asked();

    let read = |reply| phone.answers(phone.core.read_git("b".into()), reply).0;
    let known = read(Ok(Response::GitStatus(status(1, 0))));
    assert!(known.unwrap() && phone.next().0 == Next::Push);
    assert!(!read(no("this project is not a git repository")).unwrap());
    assert!(read(no("git status: index.lock exists")).is_err());
}

#[test]
fn a_commit_names_its_files() {
    let phone = Phone::in_repo(status(0, 3));
    let file = |path: &str, old: Option<&str>| FileDiff {
        path: path.into(),
        old_path: old.map(Into::into),
        status: old.map_or(FileStatus::Modified, |_| FileStatus::Renamed),
        additions: 1,
        deletions: 0,
        binary: false,
        truncated: false,
        hunks: vec![],
    };
    let files = vec![file("a.rs", None), file("new.rs", Some("old.rs"))];
    let ask = phone.core.changes(Scope::Uncommitted);
    let (files, req) = phone.answers(ask, Ok(Response::Diff(files)));
    let scope = DiffScope::Uncommitted;
    let thread_id = tid("a");
    assert_eq!(req, Request::GetDiff { thread_id, scope });

    // Never "all": the agent may have changed more since. A renamed file goes from where it was.
    let paths: Vec<_> = files.unwrap().into_iter().flat_map(|f| f.paths).collect();
    let commit = phone.core.commit("a".into(), "fix: it".into(), paths);
    let (done, req) = phone.answers(commit, no("git commit: lint failed"));
    let whole = |path: &str| CommitFile {
        path: path.into(),
        hunks: None,
    };
    let want = Request::CommitHunks {
        thread_id: tid("a"),
        message: "fix: it".into(),
        files: ["a.rs", "new.rs", "old.rs"].map(whole).into(),
    };
    assert_eq!(req, want);
    assert_eq!(done.unwrap_err().to_string(), "git commit: lint failed");
}

#[test]
fn a_commit_is_not_tried_again() {
    let phone = Phone::in_repo(status(0, 1));
    let commit = phone.core.commit("a".into(), "x".into(), vec!["a".into()]);
    let lose = async {
        phone.requests.recv().await.unwrap();
        phone.hear(gone());
    };
    let (done, ()) = smol::block_on(smol::future::zip(commit, lose));
    // It may be done: the list says.
    assert!(
        done.unwrap_err()
            .to_string()
            .contains("still not committed")
    );
    phone.hear(NetMsg::Online(None, vec![]));
    let git = |r: &Request| matches!(r, Request::CommitHunks { .. } | Request::Push { .. });
    assert!(!phone.asked().0.iter().any(git));
    // Offline nothing is kept for later.
    phone.hear(gone());
    let push = smol::block_on(phone.core.push("a".into()));
    assert_eq!(push.unwrap_err().to_string(), "Not connected");
    phone.hear(NetMsg::Online(None, vec![]));
    assert!(!phone.asked().0.iter().any(git));
}

#[test]
fn a_push_that_is_behind_goes_to_the_agent() {
    let phone = Phone::in_repo(status(1, 0));
    let push = |why: &str| {
        let push = phone.core.push("a".into());
        phone.answers(push, no(why)).0.unwrap_err()
    };
    let behind = "git push: To github.com:acme/shop.git\n ! [rejected]        retry -> retry \
                  (fetch first)\nerror: failed to push some refs";
    assert!(matches!(push(behind), CoreError::Behind { .. }));
    let host = "git push: remote: no.\n ! [remote rejected] retry -> retry (protected branch)";
    assert!(matches!(push(host), CoreError::Failed { .. }));

    // What was typed stays, and nothing is sent.
    phone.core.typed("also the docs".into());
    phone.core.ask_to_catch_up("a".into());
    let text = phone.core.text();
    assert!(text.starts_with("also the docs\n") && text.contains("`retry`"));
    assert!(text.contains("Do not force"));
    let sends = |r: &Request| !matches!(r, Request::SetUnsent(_));
    assert!(!phone.asked().0.iter().any(sends));
}

#[test]
fn a_pull_request_starts_from_the_thread() {
    let phone = Phone::in_repo(status(0, 0));
    let say = |role, text: &str| {
        phone.hear(NetMsg::Event(Event::MessageAppended {
            thread_id: tid("a"),
            role,
            text: text.into(),
            message_id: None,
        }));
    };
    say(Role::Assistant, "first");
    say(Role::User, "go on");
    let reply = "Retries now.\n\n```mermaid\ngraph TD\n```\n\nFour times.";
    say(Role::Assistant, reply);
    assert_eq!(phone.core.pr_draft().unwrap().body, reply);
    say(Role::User, "and?");
    say(Role::Assistant, &"é".repeat(5000));
    let new = phone.core.pr_draft().unwrap();
    assert_eq!((&*new.base, &*new.branch), ("main", "retry"));
    assert_eq!((&*new.repository, &*new.host), ("acme/shop", "GitHub"));
    assert_eq!(new.body.chars().count(), 4001);
    let place = |url: &str| {
        let mut s = status(0, 0);
        s.remote_url = Some(url.into());
        phone.repo_is("a", s);
        let new = phone.core.pr_draft().unwrap();
        (new.host, new.repository)
    };
    let is = |host: &str, path: &str| (host.to_owned(), path.to_owned());
    let gitlab = place("ssh://git@gitlab.acme.dev:2222/web/shop.git");
    assert_eq!(gitlab, is("GitLab", "web/shop"));
    assert_eq!(
        place("https://code.acme.dev/a/b"),
        is("code.acme.dev", "a/b")
    );
    // Of a folder no more than the name is shown.
    assert_eq!(place("C:\\work\\shop.git"), is("the host", "shop"));
    assert_eq!(place("file:///home/x/shop"), is("the host", "shop"));

    let open = |reply| {
        let (title, base) = (" Retry ".into(), "main".into());
        let open = phone
            .core
            .open_pr("a".into(), title, "b".into(), base, true);
        phone.answers(open, reply)
    };
    // Not signed in: the page to make it on.
    let url = "https://github.com/acme/shop/compare/main...retry".to_owned();
    let number = None;
    let (page, req) = open(Ok(Response::PullRequest {
        url: url.clone(),
        number,
    }));
    assert_eq!(page.unwrap(), url);
    let want = Request::CreatePullRequest {
        thread_id: tid("a"),
        title: "Retry".into(),
        body: "b".into(),
        base: Some("main".into()),
        draft: true,
    };
    assert_eq!(req, want);
    let why = open(no("sign in to gitlab.com in Settings")).0.unwrap_err();
    assert_eq!(
        why.to_string(),
        "On your computer, sign in to gitlab.com in Settings"
    );
    // It is there, though its host gave it no number.
    let mut t = thread("a", "p", 2);
    let state = PrState::Open;
    t.pr = Some(PrInfo {
        url,
        number,
        state,
        checks: None,
    });
    let url = t.pr.as_ref().unwrap().url.clone();
    phone.hear(NetMsg::Event(Event::ThreadUpdated(t)));
    let made = open(Ok(Response::PullRequest { url, number })).0;
    assert_eq!(made.unwrap(), "");
}

const PULL: &str = "https://github.com/acme/shop/pull/42";

/// The thread's pull request, as all devices hear of it.
fn proposed(phone: &Phone, state: PrState, checks: Option<CheckCounts>) {
    let mut t = thread("a", "p", 2);
    t.pr = Some(PrInfo {
        url: PULL.into(),
        number: Some(42),
        state,
        checks,
    });
    phone.hear(NetMsg::Event(Event::ThreadUpdated(t)));
}

fn pull(state: PrState, checks: &[(&str, CheckState)]) -> PullRequestDetails {
    let check = |(name, state): &(&str, CheckState)| CheckRun {
        log: None,
        name: (*name).into(),
        state: *state,
        started_at: None,
        finished_at: None,
        url: None,
    };
    PullRequestDetails {
        url: PULL.into(),
        number: Some(42),
        state,
        draft: false,
        title: "Retry the fetcher".into(),
        base: "main".into(),
        head: "abc".into(),
        checks: checks.iter().map(check).collect(),
        missing: None,
        merge: Some(MergeState {
            commits: Some(2),
            branch: "retry".into(),
            ..Default::default()
        }),
    }
}

#[test]
fn a_pull_request_says_how_its_checks_stand() {
    use CheckState::{Failed, Passed, Running, Skipped};
    let phone = Phone::in_repo(status(0, 0));
    let counts = CheckCounts {
        failed: 1,
        running: 1,
        passed: 1,
    };
    proposed(&phone, PrState::Open, Some(counts));
    let card = || {
        let pr = phone.core.repo().unwrap().pr.unwrap();
        let checks = pr.checks.map(|c| (c.line, c.are));
        (pr.title, pr.way, checks)
    };
    // Known without asking: also from the last time, while the computer is away.
    let some = |line: &str, are| Some((line.to_owned(), are));
    let (title, way) = ("Pull request #42".to_owned(), "retry".to_owned());
    let line = some("1 of 3 checks failed", ChecksAre::Failed);
    assert_eq!(card(), (title, way, line));

    let look = |d: PullRequestDetails, pushed| {
        let reply = Ok(Response::PullRequestDetails(d));
        phone.answers(phone.core.read_pull("a".into(), pushed), reply)
    };
    let (next, req) = look(
        pull(
            PrState::Open,
            &[
                ("clippy", Failed),
                ("windows", Running),
                ("fmt", Passed),
                ("docs", Skipped),
            ],
        ),
        false,
    );
    assert_eq!(next, 30);
    let thread_id = tid("a");
    assert_eq!(req, Request::GetPullRequest { thread_id });
    let title = "#42 Retry the fetcher".to_owned();
    let way = "retry into main \u{b7} 2 commits".to_owned();
    let line = some("1 of 3 checks failed: clippy", ChecksAre::Failed);
    assert_eq!(card(), (title, way, line));

    // The host needs a moment after the last check, and after a push to begin.
    let done = || pull(PrState::Open, &[("fmt", Passed)]);
    assert_eq!(look(done(), false).0, 30);
    assert_eq!(card().2, some("1 check passed", ChecksAre::Passed));
    let version = phone.core.repo().unwrap().version;
    assert_eq!(look(done(), false).0, 300);
    assert_eq!(look(done(), true).0, 30);
    assert_eq!(phone.core.repo().unwrap().version, version);

    // Names are by strangers, and there may be many.
    let long = format!("a\n{}", "b".repeat(60));
    let many = [(&*long, Running), ("x", Running), ("y", Running)];
    let many = [&many[..], &[("z", Running), ("fmt", Passed)]].concat();
    look(pull(PrState::Open, &many), false);
    let line = format!(
        "4 of 5 checks running: a {}\u{2026}, x, y and 1 more",
        "b".repeat(38)
    );
    assert_eq!(card().2, some(&line, ChecksAre::Running));

    // Not reached: what was known stays.
    let (next, _) = phone.answers(phone.core.read_pull("a".into(), false), no("offline"));
    assert_eq!((next, card().2), (300, some(&line, ChecksAre::Running)));
    let mut hidden = pull(PrState::Open, &[]);
    hidden.missing = Some("The token may not read checks".into());
    look(hidden, false);
    let pr = phone.core.repo().unwrap().pr.unwrap();
    assert_eq!(
        (pr.checks, &*pr.missing),
        (None, "The token may not read checks")
    );
    // Nothing is left to wait for, or to be fixed.
    proposed(&phone, PrState::Merged, None);
    assert_eq!(
        look(pull(PrState::Merged, &[("clippy", Failed)]), false).0,
        0
    );
    assert_eq!(card().2, None);
}

#[test]
fn a_failing_check_is_put_to_the_agent_but_not_sent() {
    let phone = Phone::in_repo(status(0, 0));
    proposed(&phone, PrState::Open, None);
    phone.core.typed("First this".into());
    let file = UnsentFile {
        at: FileAt::Upload("u".into()),
        name: "clippy.log".into(),
        size: 9,
    };
    let fix = Response::CheckFix {
        text: "The check fails.".into(),
        files: vec![file.clone()],
    };
    let (done, req) = phone.answers(phone.core.fix_checks("a".into()), Ok(fix));
    assert_eq!(done.map_err(|e| e.to_string()), Ok(()));
    let thread_id = tid("a");
    assert_eq!(req, Request::PrepareCheckFix { thread_id });
    assert_eq!(phone.core.text(), "First this\nThe check fails.");
    let draft = Unsent {
        files: vec![file],
        ..text(to("a"), "First this\nThe check fails.")
    };
    // The computer keeps it as a draft: that is all.
    assert_eq!(phone.asked().0, [Request::SetUnsent(draft)]);

    let (none, _) = phone.answers(phone.core.fix_checks("a".into()), no("No check fails now"));
    assert_eq!(none.unwrap_err().to_string(), "No check fails now");
    assert_eq!(phone.core.text(), "First this\nThe check fails.");
}
