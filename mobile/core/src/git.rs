//! Git on the computer, for the open thread: what there is to commit, push and propose, and doing
//! it. The computer runs all of it, with its hooks and its sign-in.

use bunshn_client::unsent::{all, both};
use bunshn_protocol::{
    CheckState, CommitFile, DiffScope, Event, GitStatus, MessageTo, PrInfo, PrState,
    PullRequestDetails, Request, Response, ThreadId, TurnId, Unsent,
};

use crate::log::Row;
use crate::model::{DiagramKind, State};
use crate::review::FileChange;
use crate::{Core, CoreError, LOST, Polish, failed, lock};

/// As much of a reply as a pull request begins with, as on the desktop (`default_body`).
const BODY: usize = 4000;
/// How soon to look at checks again while they run, and when none does, in seconds.
const LOOK: u32 = 30;
const SLOW_LOOK: u32 = 300;
/// The most checks that the card names, and of each name.
const NAMES: usize = 3;
const NAME: usize = 40;

/// Which changes to look at.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Scope {
    Turn {
        id: String,
    },
    /// All turns of the thread.
    Thread,
    /// Since the last commit.
    Uncommitted,
    /// Since the branch left the default one.
    Branch,
}

/// The repository that the open thread works in.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Repo {
    /// "" when none is checked out.
    pub branch: String,
    /// Files with changes that are not committed.
    pub dirty: u32,
    /// What comes after a commit.
    pub next: Next,
    /// "1 commit to push", with "retry → origin" under it: what waits for the first step.
    pub line: String,
    pub under: String,
    /// There is somewhere to push to.
    pub remote: bool,
    pub pr: Option<Pr>,
    /// Goes up when any of it changed.
    pub version: u32,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Next {
    Nothing,
    Push,
    PullRequest,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Pr {
    /// "#42 Retry the fetcher", or "Pull request #42" while only its number is known.
    pub title: String,
    pub state: PrIs,
    /// "" if it is not one for a browser.
    pub url: String,
    /// "GitHub".
    pub host: String,
    /// "retry into main · 2 commits", or only the branch.
    pub way: String,
    /// While it is open.
    pub checks: Option<Checks>,
    /// Why some of it cannot be seen, or "".
    pub missing: String,
}

/// How the checks of a pull request stand.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Checks {
    /// "1 of 3 checks failed: clippy".
    pub line: String,
    pub are: ChecksAre,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum ChecksAre {
    Failed,
    Running,
    Passed,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum PrIs {
    Open,
    Merged,
    Closed,
}

/// What a new pull request starts with.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct PrDraft {
    pub title: String,
    pub body: String,
    /// The branch it goes into.
    pub base: String,
    pub branch: String,
    /// "acme/shop", and "GitHub".
    pub repository: String,
    pub host: String,
}

/// The git status of the open thread.
#[derive(Default)]
pub struct Git {
    of: Option<(ThreadId, GitStatus)>,
    /// What the host last said of a thread's pull request.
    pull: Option<(ThreadId, PullRequestDetails)>,
    version: u32,
}

impl State {
    pub fn git_heard(&mut self, e: &Event) {
        if let Event::GitStatusChanged { thread_id, status } = e {
            self.git_is(thread_id, status);
        }
    }

    fn git_is(&mut self, id: &ThreadId, status: &GitStatus) {
        let known = |(of, now): &(ThreadId, GitStatus)| of == id && now == status;
        if self.is_open(id) && !self.git.of.as_ref().is_some_and(known) {
            self.git.of = Some((id.clone(), status.clone()));
            self.git.version += 1;
        }
    }

    fn git_status(&self) -> Option<&GitStatus> {
        let (of, status) = self.git.of.as_ref()?;
        self.is_open(of).then_some(status)
    }

    fn repo(&self) -> Option<Repo> {
        let s = self.git_status()?;
        let pr = self.open_thread()?.pr.as_ref();
        let dirty = s.dirty_files.len() as u32;
        let to = s.upstream.as_deref().and_then(|u| u.split_once('/'));
        let to = to.map_or("origin", |(remote, _)| remote);
        let branch = s.branch.clone().unwrap_or_default();
        let next = if s.remote_url.is_none() || branch.is_empty() {
            Next::Nothing
        } else if s.ahead > 0 || s.upstream.is_none() {
            Next::Push
        } else if pr.is_none() && s.default_branch.as_ref().is_some_and(|b| *b != branch) {
            Next::PullRequest
        } else {
            Next::Nothing
        };
        let base = s.default_branch.as_deref().unwrap_or_default();
        let (line, under) = match next {
            _ if dirty > 0 => (
                format!("{} to commit", count(dirty, "file")),
                branch.clone(),
            ),
            Next::Push if s.ahead > 0 => (
                format!("{} to push", count(s.ahead, "commit")),
                format!("{branch} \u{2192} {to}"),
            ),
            Next::Push => (
                "Branch not pushed yet".to_owned(),
                format!("{branch} \u{2192} {to}"),
            ),
            Next::PullRequest => ("All pushed".to_owned(), format!("{branch} into {base}")),
            Next::Nothing => Default::default(),
        };
        Some(Repo {
            dirty,
            next,
            line,
            under,
            remote: s.remote_url.is_some() && !branch.is_empty(),
            branch,
            pr: pr.map(|p| self.pr(p, s.branch.as_deref().unwrap_or_default())),
            version: self.git.version,
        })
    }

    /// The pull request `p` of the open thread, which works on `branch`.
    fn pr(&self, p: &PrInfo, branch: &str) -> Pr {
        let pull = self.git.pull.as_ref();
        let d = pull.filter(|(of, d)| self.is_open(of) && d.url == p.url);
        let d = d.map(|(_, d)| d);
        let title = d.map(|d| d.title.trim()).filter(|t| !t.is_empty());
        let merge = d.and_then(|d| d.merge.as_ref());
        let from = merge.map(|m| &*m.branch).filter(|b| !b.is_empty());
        let mut way = from.unwrap_or(branch).to_owned();
        if let Some(d) = d.filter(|d| !d.base.is_empty() && !way.is_empty()) {
            way += &format!(" into {}", d.base);
            if let Some(n) = merge.and_then(|m| m.commits) {
                way += &format!(" \u{b7} {}", count(n, "commit"));
            }
        }
        let open = p.state == PrState::Open;
        Pr {
            title: match (p.number, title) {
                (Some(n), Some(title)) => format!("#{n} {title}"),
                (None, Some(title)) => title.to_owned(),
                (Some(n), None) => format!("Pull request #{n}"),
                (None, None) => "Pull request".to_owned(),
            },
            state: match p.state {
                PrState::Open => PrIs::Open,
                PrState::Merged => PrIs::Merged,
                PrState::Closed => PrIs::Closed,
            },
            url: web(&p.url),
            host: place(&p.url).0,
            way,
            checks: if open { checks(p, d) } else { None },
            missing: d
                .filter(|_| open)
                .and_then(|d| d.missing.clone())
                .unwrap_or_default(),
        }
    }

    fn pr_draft(&self) -> Option<PrDraft> {
        let s = self.git_status()?;
        let rows = self.log().map_or(&[][..], |log| &log.rows);
        // The last reply, which the log has in blocks.
        let block = |r: &Row| match r {
            Row::Assistant(text) => Some(text.clone()),
            Row::Diagram { kind, src } => {
                let fence = match kind {
                    DiagramKind::Mermaid => "mermaid",
                    DiagramKind::Svg => "svg",
                };
                Some(format!("```{fence}\n{}\n```", src.trim_end()))
            }
            _ => None,
        };
        let blocks = rows.iter().rev().map(block);
        let last = blocks.skip_while(Option::is_none).map_while(|b| b);
        let mut last: Vec<String> = last.collect();
        last.reverse();
        let said = last.join("\n\n");
        let said = said.trim();
        let (host, repository) = place(s.remote_url.as_deref().unwrap_or_default());
        Some(PrDraft {
            title: self.open_thread()?.title.clone(),
            body: match said.char_indices().nth(BODY) {
                Some((end, _)) => format!("{}\u{2026}", said[..end].trim_end()),
                None => said.to_owned(),
            },
            base: s.default_branch.clone().unwrap_or_default(),
            branch: s.branch.clone().unwrap_or_default(),
            repository,
            host,
        })
    }
}

fn count(n: u32, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// How the checks of `p` stand, with the names of those that matter most if `d` has them.
fn checks(p: &PrInfo, d: Option<&PullRequestDetails>) -> Option<Checks> {
    let c = d.map_or(p.checks, PullRequestDetails::counts)?;
    let total = count(c.failed + c.running + c.passed, "check");
    let (are, state, line) = match (c.failed, c.running) {
        (0, 0) => (ChecksAre::Passed, None, format!("{total} passed")),
        (0, n) => {
            let running = Some(CheckState::Running);
            (
                ChecksAre::Running,
                running,
                format!("{n} of {total} running"),
            )
        }
        (n, _) => {
            let failed = Some(CheckState::Failed);
            (ChecksAre::Failed, failed, format!("{n} of {total} failed"))
        }
    };
    // Whoever set the checks up named them.
    let name = |name: &str| {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        match name.char_indices().nth(NAME) {
            Some((end, _)) => format!("{}\u{2026}", name[..end].trim_end()),
            None => name,
        }
    };
    let all = d.map_or(&[][..], |d| &d.checks).iter();
    let mut names: Vec<_> = (all.filter(|c| Some(c.state) == state))
        .map(|c| name(&c.name))
        .collect();
    let more = names.len().saturating_sub(NAMES);
    names.truncate(NAMES);
    let mut line = line;
    if !names.is_empty() {
        line += &format!(": {}", names.join(", "));
    }
    if more > 0 {
        line += &format!(" and {more} more");
    }
    Some(Checks { line, are })
}

/// `url` if a browser may open it.
fn web(url: &str) -> String {
    let web = ["https://", "http://"].iter().any(|s| url.starts_with(s));
    if web { url.to_owned() } else { String::new() }
}

/// What the host of a repository is called, and its path there: "GitHub" and "acme/shop". Of a
/// remote that is a folder only its name.
fn place(url: &str) -> (String, String) {
    let clean = url.trim_end_matches('/').trim_end_matches(".git");
    let rest = match clean.split_once("://") {
        Some(("file", _)) => None,
        Some((_, rest)) => rest.split_once('/'),
        // `git@github.com:acme/shop`, but not `C:\shop`.
        None => clean.split_once(':').filter(|(host, _)| host.len() > 1),
    };
    let Some((host, path)) = rest else {
        let name = clean.rsplit(['/', '\\']).next().unwrap_or_default();
        return ("the host".to_owned(), name.to_owned());
    };
    let host = host.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    let known = [
        ("github", "GitHub"),
        ("gitlab", "GitLab"),
        ("bitbucket", "Bitbucket"),
    ];
    let name = known.iter().find(|(part, _)| host.contains(part));
    let name = name.map_or(host, |(_, name)| name);
    (name.to_owned(), path.trim_start_matches('/').to_owned())
}

/// Git did not push because the remote has commits that are not here. What it says in brackets may
/// be in the computer's language; `[remote rejected]` is the host's own no.
fn is_behind(why: &str) -> bool {
    why.lines()
        .map(str::trim_start)
        .any(|l| l.starts_with("! [") && !l.starts_with("! [remote"))
}

#[uniffi::export]
impl Core {
    /// The repository of the open thread, once `read_git` has asked for it. `None` if it is in none.
    pub fn repo(&self) -> Option<Repo> {
        lock(&self.inner).state.repo()
    }

    /// Ask how the repository of a thread is now. False if it is in none.
    pub async fn read_git(&self, thread_id: String) -> Result<bool, CoreError> {
        let id = ThreadId(thread_id);
        let req = Request::GetGitStatus {
            thread_id: id.clone(),
        };
        match self.ask(req).await {
            Ok(Response::GitStatus(status)) => {
                lock(&self.inner).state.git_is(&id, &status);
                self.listener.changed();
                Ok(true)
            }
            Ok(_) => Err(failed("Unexpected answer")),
            // `repo_cwd` on the server.
            Err(e) if e.message.contains("not a git repository") => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// The files that changed in the open thread.
    pub async fn changes(&self, scope: Scope) -> Result<Vec<FileChange>, CoreError> {
        let (thread_id, folders) = {
            let me = lock(&self.inner);
            let t = me
                .state
                .open_thread()
                .ok_or_else(|| failed("No thread is open"))?;
            let mut projects = me.state.projects.iter();
            let project = projects.find(|p| p.id == t.project_id);
            let folders = project.map_or(Vec::new(), |p| p.folders.clone());
            (t.id.clone(), folders)
        };
        let scope = match scope {
            Scope::Turn { id } => DiffScope::Turn(TurnId(id)),
            Scope::Thread => DiffScope::Thread,
            Scope::Uncommitted => DiffScope::Uncommitted,
            Scope::Branch => DiffScope::Base(None),
        };
        match self.ask(Request::GetDiff { thread_id, scope }).await? {
            Response::Diff(files) => {
                let file = |f| FileChange::new(f, &folders);
                Ok(files.into_iter().map(file).collect())
            }
            _ => Err(failed("Unexpected answer")),
        }
    }

    /// A message for all that is not committed, written by the thread's harness.
    pub async fn commit_message(&self, thread_id: String) -> Result<String, CoreError> {
        let thread_id = ThreadId(thread_id);
        match self
            .ask(Request::GenerateCommitMessage { thread_id })
            .await?
        {
            Response::CommitMessage(text) => Ok(text.trim().to_owned()),
            _ => Err(failed("Unexpected answer")),
        }
    }

    /// Commit whole files: the `FileChange::paths` of each. They are always named, so that other
    /// files that the agent changed since stay out. A named one goes in as it is at that moment, also
    /// with what changed in it since it was listed. Not tried again if the connection goes.
    pub async fn commit(
        &self,
        thread_id: String,
        message: String,
        paths: Vec<String>,
    ) -> Result<(), CoreError> {
        let whole = |path| CommitFile { path, hunks: None };
        let req = Request::CommitHunks {
            thread_id: ThreadId(thread_id),
            message,
            files: paths.into_iter().map(whole).collect(),
        };
        match self.ask(req).await {
            Ok(_) => Ok(()),
            Err(e) if e.message == LOST => Err(failed(
                "The connection was lost. Once it is back, the files listed here are those that are \
                 still not committed.",
            )),
            Err(e) => Err(e.into()),
        }
    }

    /// Push the branch; never by force.
    pub async fn push(&self, thread_id: String) -> Result<(), CoreError> {
        let thread_id = ThreadId(thread_id);
        match self.ask(Request::Push { thread_id }).await {
            Ok(_) => Ok(()),
            Err(e) if is_behind(&e.message) => {
                let why = "The push was refused: the remote has commits that are not here yet";
                Err(CoreError::Behind { why: why.into() })
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Have the computer ask the host about a thread's pull request. Says in how many seconds to look
    /// again; 0 is never. `pushed`: since the last look, so its checks begin in a moment.
    pub async fn read_pull(&self, thread_id: String, pushed: bool) -> u32 {
        let id = ThreadId(thread_id);
        let req = Request::GetPullRequest {
            thread_id: id.clone(),
        };
        let Ok(Response::PullRequestDetails(d)) = self.ask(req).await else {
            // What was known stays.
            return SLOW_LOOK;
        };
        let runs = |d: &PullRequestDetails| d.checks.iter().any(|c| c.state == CheckState::Running);
        let mut me = lock(&self.inner);
        let git = &mut me.state.git;
        let had = git.pull.as_ref().filter(|(of, _)| *of == id);
        let ran = had.is_some_and(|(_, d)| runs(d));
        let next = match d.state {
            PrState::Open if pushed || ran || runs(&d) => LOOK,
            PrState::Open => SLOW_LOOK,
            _ => 0,
        };
        if had.is_none_or(|(_, had)| *had != d) {
            git.pull = Some((id, d));
            git.version += 1;
            drop(me);
            self.listener.changed();
        }
        next
    }

    /// Put a message about the checks that fail, with the ends of their logs, under what is typed
    /// for a thread. It is not sent.
    pub async fn fix_checks(&self, thread_id: String) -> Result<(), CoreError> {
        let thread_id = ThreadId(thread_id);
        let on = lock(&self.inner).computer.clone();
        let req = Request::PrepareCheckFix {
            thread_id: thread_id.clone(),
        };
        let Response::CheckFix { text, files } = self.ask_of(Some(&on), req).await? else {
            return Err(failed("Unexpected answer"));
        };
        let mut me = lock(&self.inner);
        if me.computer != on || me.state.thread(&thread_id).is_none() {
            return Err(failed("That thread is not there any more"));
        }
        let now = me.state.typed(&MessageTo::Thread(thread_id));
        me.state.put(Unsent {
            text: both(&now.text, &text),
            files: all(&now.files, &files),
            ..now
        });
        me.save();
        drop(me);
        self.listener.changed();
        Ok(())
    }

    /// Ask the agent, in the message box, to bring in what a push was refused for. It is not sent.
    pub fn ask_to_catch_up(&self, thread_id: String) {
        let mut me = lock(&self.inner);
        let to = MessageTo::Thread(ThreadId(thread_id));
        let branch = me.state.git_status().and_then(|s| s.branch.clone());
        let branch = branch.map_or("this branch".to_owned(), |b| format!("`{b}`"));
        let words = format!(
            "`git push` was refused: the remote has commits on {branch} that are not here. Bring \
             them in, keep the changes of both sides, check that it still works, and push again. \
             Do not force the push."
        );
        let now = me.state.typed(&to);
        me.state.put(Unsent {
            text: both(&now.text, &words),
            ..now
        });
        me.save();
        drop(me);
        self.listener.changed();
    }

    /// What a pull request of the open thread starts with.
    pub fn pr_draft(&self) -> Option<PrDraft> {
        lock(&self.inner).state.pr_draft()
    }

    /// Open a pull request. "" when it is there; when the computer is not signed in, the page where
    /// it can be made in a browser.
    pub async fn open_pr(
        &self,
        thread_id: String,
        title: String,
        body: String,
        base: String,
        draft: bool,
    ) -> Result<String, CoreError> {
        let req = Request::CreatePullRequest {
            thread_id: ThreadId(thread_id.clone()),
            title: title.trim().to_owned(),
            body,
            base: Some(base.trim().to_owned()).filter(|b| !b.is_empty()),
            draft,
        };
        let made = |url: &str| {
            let me = lock(&self.inner);
            let t = me.state.thread(&ThreadId(thread_id));
            t.and_then(|t| t.pr.as_ref()).is_some_and(|p| p.url == url)
        };
        match self.ask(req).await {
            Ok(Response::PullRequest { url, .. }) if made(&url) => Ok(String::new()),
            Ok(Response::PullRequest { url, .. }) => Ok(web(&url)),
            Ok(_) => Err(failed("Unexpected answer")),
            Err(e) => Err(match e.message.strip_prefix("sign in to ") {
                Some(rest) => failed(format!("On your computer, sign in to {rest}")),
                None => e.into(),
            }),
        }
    }

    /// The words of a recording, for a text that is not the message box. See `dictate`.
    pub async fn write_down(
        &self,
        pcm: Vec<u8>,
        polish: Polish,
        custom: String,
    ) -> Result<String, CoreError> {
        let (provider, on) = {
            let me = lock(&self.inner);
            // Not all of these texts belong to a thread.
            let provider = me.state.open.as_ref().and_then(|to| me.state.provider(to));
            (provider, me.computer.clone())
        };
        let said = self.transcribe(provider, &on, pcm, polish, &custom).await?;
        Ok(said.trim().to_owned())
    }
}
