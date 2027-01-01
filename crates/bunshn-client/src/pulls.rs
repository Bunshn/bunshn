//! What a pull request is in words, and what can be done with it next: for the server's widget of it
//! and the lines that the apps draw.

use bunshn_protocol::{
    CheckCounts, MergeHow, MergeMethod, PrInfo, PrState, PullRequestDetails, Replaces,
};

/// The one thing to do next with a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// Its checks, its commits or a rule come first.
    Nothing,
    Update,
    Ready,
    Merge,
    WhenReady,
    /// The host merges it by itself.
    Waiting,
}

/// `ahead`: commits that are not pushed.
pub fn offer(d: &PullRequestDetails, ahead: u32) -> Offer {
    let Some(m) = d.merge.as_ref().filter(|_| d.state == PrState::Open) else {
        return Offer::Nothing;
    };
    let c = d.counts().unwrap_or_default();
    match () {
        _ if m.auto == Some(true) => Offer::Waiting,
        // The host does not have them yet.
        _ if ahead > 0 => Offer::Nothing,
        _ if m.update => Offer::Update,
        _ if c.failed > 0 => Offer::Nothing,
        _ if d.draft => Offer::Ready,
        _ if c.running > 0 && m.auto.is_some() => Offer::WhenReady,
        _ if c.running > 0 || m.blocked.is_some() || m.methods.is_empty() => Offer::Nothing,
        _ => Offer::Merge,
    }
}

pub fn method_label(m: MergeMethod) -> &'static str {
    match m {
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Merge => "Merge commit",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

/// What is said beside it, of a pull request with so many commits.
pub fn method_note(m: MergeMethod, commits: Option<u32>) -> Option<String> {
    match (m, commits) {
        (MergeMethod::Squash, _) => Some("one commit".to_owned()),
        (MergeMethod::Merge, Some(n)) if n > 1 => Some(format!("keeps all {n}")),
        _ => None,
    }
}

/// What the press that merges says of the branch that goes with it.
pub fn deletes(how: &MergeHow) -> String {
    let branch = how.delete_branch.as_ref();
    branch.map_or(String::new(), |b| format!(" and delete {b}"))
}

/// Folders that go with a worktree, for the user to read before.
pub fn with_folders(removes: &[String]) -> Option<String> {
    const MOST: usize = 8;
    let names = removes[..removes.len().min(MOST)].join(", ");
    match removes.len().saturating_sub(MOST) {
        _ if removes.is_empty() => None,
        0 => Some(format!("with {names}")),
        n => Some(format!("with {names} and {n} more folders")),
    }
}

/// How the checks stand, in a few words.
pub fn says(pr: &PrInfo) -> Option<String> {
    match pr.state {
        PrState::Open => pr.checks.map(count_words),
        PrState::Merged => Some("Merged".into()),
        PrState::Closed => Some("Closed".into()),
    }
}

fn count_words(c: CheckCounts) -> String {
    let n = c.failed + c.running + c.passed;
    let all = format!("{n} check{}", if n == 1 { "" } else { "s" });
    match (c.failed, c.running) {
        (0, 0) => all,
        (0, n) => format!("{n} of {all} running"),
        (n, _) => format!("{n} of {all} failed"),
    }
}

pub fn fix_label(failed: u32) -> &'static str {
    match failed {
        1 => "Fix failing check",
        _ => "Fix failing checks",
    }
}

pub fn commits(n: u32) -> String {
    format!("{n} commit{}", if n == 1 { "" } else { "s" })
}

/// "3 commits replace 3 on origin/mine", for the branch `branch`: only one of the same name is
/// replaced.
pub fn replaces(p: &Replaces, branch: &str) -> String {
    let verb = if p.commits == 1 {
        "replaces"
    } else {
        "replace"
    };
    format!(
        "{} {verb} {} on {}/{branch}",
        commits(p.commits),
        p.on_remote,
        p.remote
    )
}
