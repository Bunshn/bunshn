//! Reviewing changes: what a branch or the work tree changed according to the user's own
//! repository, and taking a diff apart by its hunks, to undo one or to commit some.
//!
//! A hunk is only ever used where every one of its lines is found, on both sides of the diff, at
//! the place its header names. A file that changed since the diff was taken is therefore refused,
//! or, for a checkpoint's diff, merged by git with what came after.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, bail};
use bunshn_protocol::{CommitFile, DiffLineKind, DiffScope, FileDiff, Hunk};

use crate::{
    checkpoint::{
        MAX_OUTPUT, MAX_TOTAL_BYTES, Output, not_through_link, parse_diff, remove_file, run_with,
    },
    git::{self, LOCAL, NETWORK},
};

const CHANGED: &str = "the file has changed since this diff was taken";

// ---- hunks ----

/// Where a hunk's lines are, counted from 0: (first, how many) in the old file and in the new.
fn span(header: &str) -> Option<[(usize, usize); 2]> {
    let mut parts = header.strip_prefix("@@ ")?.split(' ');
    let mut side = |mark| {
        let part = parts.next()?.strip_prefix(mark)?;
        let (start, len) = part.split_once(',').unwrap_or((part, "1"));
        let (start, len) = (start.parse::<usize>().ok()?, len.parse().ok()?);
        // With no lines on this side, it names the line before.
        Some((
            if len == 0 {
                start
            } else {
                start.checked_sub(1)?
            },
            len,
        ))
    };
    Some([side('-')?, side('+')?])
}

/// Which side of the diff is at hand, to be turned into the other where the hunks are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// The old file: apply the hunks.
    Forward,
    /// The new file: undo them.
    Back,
}

/// `have` with `hunks` turned to the other side, whose file is `other`. Lines that a hunk does not
/// change stay the bytes they are.
fn turn(have: &[u8], other: &[u8], hunks: &[Hunk], way: Turn) -> Result<Vec<u8>> {
    let have: Vec<&[u8]> = have.split_inclusive(|b| *b == b'\n').collect();
    let other: Vec<&[u8]> = other.split_inclusive(|b| *b == b'\n').collect();
    let mut placed = hunks
        .iter()
        .map(|h| {
            let [old, new] = span(&h.header).context("not a hunk")?;
            Ok(match way {
                Turn::Forward => (old, new, h),
                Turn::Back => (new, old, h),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    placed.sort_by_key(|(at, ..)| *at);
    // As the diff shows a line: without its ending, and readable.
    let same = |line: Option<&&[u8]>, text: &str| {
        line.is_some_and(|l| {
            let l = l.strip_suffix(b"\n").unwrap_or(l);
            let l = l.strip_suffix(b"\r").unwrap_or(l);
            String::from_utf8_lossy(l) == text
        })
    };
    let mut out = Vec::new();
    let mut done = 0;
    for ((at, len), (other_at, other_len), hunk) in placed {
        // Below `done` when a hunk was given twice.
        if at < done || at > have.len() {
            bail!(CHANGED);
        }
        out.extend(&have[done..at]);
        let (mut i, mut j) = (at, other_at);
        for line in &hunk.lines {
            let (here, there) = match (line.kind, way) {
                (DiffLineKind::Context, _) => (true, true),
                (DiffLineKind::Del, Turn::Forward) | (DiffLineKind::Add, Turn::Back) => {
                    (true, false)
                }
                _ => (false, true),
            };
            if (here && !same(have.get(i), &line.text))
                || (there && !same(other.get(j), &line.text))
            {
                bail!(CHANGED);
            }
            if there {
                out.push(if here { have[i] } else { other[j] });
            }
            i += usize::from(here);
            j += usize::from(there);
        }
        if (i, j) != (at + len, other_at + other_len) {
            bail!("this diff was cut short, so its last hunk cannot be used alone");
        }
        done = i;
    }
    out.extend(&have[done..]);
    // A last line without an ending, with others after it now.
    if out.iter().rev().skip(1).any(|l| !l.ends_with(b"\n")) {
        bail!(CHANGED);
    }
    Ok(out.concat())
}

/// What the work tree gets for `now` when `hunk` of the diff from `old` to `new` is undone, with
/// what changed after `new` kept. An error where that is not clear.
#[allow(clippy::disallowed_methods)]
pub(crate) fn undo(now: &[u8], old: &[u8], new: &[u8], hunk: &Hunk) -> Result<Vec<u8>> {
    let want = turn(new, old, std::slice::from_ref(hunk), Turn::Back)?;
    if now == new {
        return Ok(want);
    }
    let dir = Scratch::new("merge");
    std::fs::create_dir(&dir.0)?;
    for (name, bytes) in [("now", now), ("new", new), ("want", &want)] {
        std::fs::write(dir.0.join(name), bytes)?;
    }
    // Into the file, not to its output: that is cut at a limit.
    let mut cmd = Command::new("git");
    cmd.args(["merge-file", "-q", "now", "new", "want"])
        .current_dir(&dir.0);
    if !run_with(cmd, None, LOCAL)?.ok {
        bail!("these lines have changed again since; revert the later change first");
    }
    Ok(std::fs::read(dir.0.join("now"))?)
}

/// A file or folder for one moment, with the lock git puts beside an index.
struct Scratch(PathBuf);

impl Scratch {
    fn new(what: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let name = format!("bunshn-{what}-{}-{n}", std::process::id());
        let path = std::env::temp_dir().join(name);
        // Left by a process that had the same number.
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.with_extension("lock"));
        if std::fs::remove_file(&self.0).is_err() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// The text of `rel` in the work tree, `None` if there is no such file.
pub(crate) fn read(root: &Path, rel: &str) -> Result<Option<Vec<u8>>> {
    let path = root.join(rel);
    let meta = match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        meta => meta?,
    };
    let parent = path.parent().context("no folder")?.canonicalize()?;
    if !meta.is_file() || !parent.starts_with(root.canonicalize()?) {
        bail!("{rel} is not a file of this folder");
    }
    if meta.len() >= MAX_OUTPUT as u64 {
        bail!("{rel} is too large to change by hunks");
    }
    Ok(Some(std::fs::read(path)?))
}

/// Replace the text of `rel`, which was `now` a moment ago. Nothing left of a file that was
/// `added` takes the file away.
pub(crate) fn write(root: &Path, rel: &str, now: &[u8], text: &[u8], added: bool) -> Result<()> {
    if read(root, rel)?.as_deref() != Some(now) {
        bail!(CHANGED);
    }
    if added && text.is_empty() {
        return remove_file(root, rel);
    }
    std::fs::write(root.join(rel), text).with_context(|| format!("writing {rel}"))
}

/// The whole of what git printed; it is cut at a limit.
pub(crate) fn whole(out: Output) -> Result<Vec<u8>> {
    if !out.ok {
        bail!("git: {}", out.stderr.trim());
    }
    if out.stdout.len() >= MAX_OUTPUT {
        bail!("the file is too large to change by hunks");
    }
    Ok(out.stdout)
}

// ---- the user's repository ----

/// The checkout with a copy of its index, so that nothing done here shows in the user's own.
struct Aside<'a> {
    cwd: &'a Path,
    index: Scratch,
    /// No hook runs, but for the commit itself.
    quiet: git::Quiet,
}

impl<'a> Aside<'a> {
    fn new(cwd: &'a Path) -> Result<Self> {
        let index = Scratch::new("index");
        let own = git::ok(cwd, &["rev-parse", "--git-path", "index"])?;
        let own = cwd.join(own);
        match std::fs::copy(&own, &index.0) {
            // As old as the user's: git reads again only the files that are not older than its
            // index, and would miss an edit that keeps the size, in the second of the last commit.
            Ok(_) => {
                let time = std::fs::metadata(&own)?.modified()?;
                let copy = std::fs::OpenOptions::new().write(true).open(&index.0)?;
                copy.set_modified(time)?;
            }
            // Nothing was ever staged.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => Err(e)?,
        }
        Ok(Self {
            cwd,
            index,
            quiet: git::Quiet::of(cwd)?,
        })
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = self.hooked(&[&self.quiet.args()[..], args].concat());
        let count = std::env::var("GIT_CONFIG_COUNT").ok();
        self.quiet.env(&mut cmd, count);
        cmd
    }

    /// With the user's hooks.
    fn hooked(&self, args: &[&str]) -> Command {
        let mut cmd = git::command(self.cwd, args);
        cmd.env("GIT_INDEX_FILE", &self.index.0);
        cmd
    }

    fn git(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<Vec<u8>> {
        let out = run_with(self.cmd(args), stdin, LOCAL)?;
        if !out.ok {
            bail!("git {}: {}", args[0], out.stderr.trim());
        }
        Ok(out.stdout)
    }
}

fn exists(cwd: &Path, rev: &str) -> bool {
    let commit = format!("{rev}^{{commit}}");
    git::ok(cwd, &["rev-parse", "-q", "--verify", &commit]).is_ok()
}

/// What the work tree is compared with: a commit, or the empty tree before the first one.
pub(crate) fn base(cwd: &Path, scope: &DiffScope) -> Result<String> {
    let DiffScope::Base(name) = scope else {
        return if exists(cwd, "HEAD") {
            git::ok(cwd, &["rev-parse", "HEAD"])
        } else {
            Ok(git::ok(cwd, &["hash-object", "-t", "tree", "--stdin"])?)
        };
    };
    let name = name.clone().or_else(|| git::default_branch(cwd));
    let name = name.context("this repository has no main or master branch to compare with")?;
    // The branch here can be behind its remote, or the other way round: the later of the two
    // points where this branch left them. The branch itself is compared with its remote only.
    let own = git::current_branch(cwd).as_deref() == Some(&name);
    let mut refs = vec![format!("refs/remotes/origin/{name}")];
    if !own {
        refs.push(format!("refs/heads/{name}"));
        refs.push(format!("refs/remotes/{name}"));
    }
    refs.retain(|r| exists(cwd, r));
    if refs.is_empty() {
        if own {
            return base(cwd, &DiffScope::Uncommitted);
        }
        bail!("there is no branch {name}");
    }
    let mut args = vec!["merge-base", "HEAD"];
    args.extend(refs.iter().map(String::as_str));
    git::ok(cwd, &args).with_context(|| format!("nothing in common with {name}"))
}

/// The work tree as it is, new files included, against `base`.
pub(crate) fn diff(cwd: &Path, scope: &DiffScope) -> Result<Vec<FileDiff>> {
    let base = base(cwd, scope)?;
    let aside = Aside::new(cwd)?;
    // A file in conflict would be listed twice.
    if !aside.git(&["ls-files", "-u"], None)?.is_empty() {
        aside.git(&["read-tree", "--reset", "HEAD"], None)?;
    }
    // Git compares only files it knows. Their names are enough, so nothing is stored.
    let new = aside.git(&["ls-files", "--others", "--exclude-standard", "-z"], None)?;
    let new: Vec<u8> = new
        .split_inclusive(|b| *b == 0)
        // Another repository inside this one.
        .filter(|name| !name.ends_with(b"/\0"))
        .flatten()
        .copied()
        .collect();
    if !new.is_empty() {
        let add = ["add", "-N", "--pathspec-from-file=-", "--pathspec-file-nul"];
        aside.git(&add, Some(&new))?;
    }
    let run = |form: &[&str]| {
        let mut args = vec![
            "-c",
            "diff.suppressBlankEmpty=false",
            "diff",
            "-M",
            "--relative",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
        ];
        args.extend(form);
        args.push(&base);
        args.push("--");
        let out = run_with(aside.cmd(&args), None, LOCAL)?;
        if !out.ok {
            bail!("git diff: {}", out.stderr.trim());
        }
        Ok(out.stdout)
    };
    let names = run(&["--name-status", "-z"])?;
    let patch = run(&[
        "-U3",
        "--inter-hunk-context=0",
        "--no-color",
        "--submodule=short",
    ])?;
    let mut budget = MAX_TOTAL_BYTES;
    Ok(parse_diff(
        &names,
        &String::from_utf8_lossy(&patch),
        &mut budget,
    ))
}

fn in_tree(cwd: &Path, tree: &str, rel: &str) -> Result<bool> {
    Ok(!git::ok(cwd, &["ls-tree", "--name-only", tree, "--", rel])?.is_empty())
}

/// Put `rel` back as it is in the scope's base; take it away if it is not there.
pub(crate) fn revert_file(cwd: &Path, scope: &DiffScope, rel: &str) -> Result<()> {
    not_through_link(cwd, rel)?;
    let base = base(cwd, scope)?;
    if in_tree(cwd, &base, rel)? {
        let source = format!("--source={base}");
        git::ok(cwd, &["restore", &source, "--worktree", "--", rel])?;
    } else {
        remove_file(cwd, rel)?;
    }
    if *scope == DiffScope::Uncommitted {
        // Also what was staged of it, or it would still count as changed.
        if exists(cwd, "HEAD") {
            git::ok(cwd, &["reset", "-q", "--", rel])?;
        } else {
            git::ok(
                cwd,
                &["rm", "-q", "--cached", "--ignore-unmatch", "--", rel],
            )?;
        }
    }
    Ok(())
}

/// Undo `hunk` in the work tree, which has it as the scope's diff says or is left alone.
pub(crate) fn revert_hunk(
    cwd: &Path,
    scope: &DiffScope,
    rel: &str,
    old_rel: &str,
    hunk: &Hunk,
) -> Result<()> {
    let base = base(cwd, scope)?;
    let known = in_tree(cwd, &base, old_rel)?;
    let now = read(cwd, rel)?;
    let old = |filters: &str| {
        if !known {
            return Ok(Vec::new());
        }
        let name = format!("{base}:./{old_rel}");
        whole(git::run_git(cwd, &["cat-file", filters, &name], LOCAL)?)
    };
    let crlf = |text: &[u8]| text.windows(2).any(|w| w == b"\r\n");
    // The endings that a checkout gives the lines, unless this file has others.
    let old = match &now {
        Some(now) if !crlf(now) => old("blob")?,
        _ => old("--filters")?,
    };
    let text = undo(
        now.as_deref().unwrap_or_default(),
        &old,
        now.as_deref().unwrap_or_default(),
        hunk,
    )?;
    match now {
        Some(now) => write(cwd, rel, &now, &text, !known),
        // A deleted file is one hunk. This way it comes back with its mode.
        None => revert_file(cwd, scope, rel),
    }
}

/// Commit `files`, some of them only in part, with the user's own identity. The rest of a file
/// stays as it is in the work tree, not staged.
pub(crate) fn commit_hunks(cwd: &Path, message: &str, files: &[CommitFile]) -> Result<()> {
    if message.trim().is_empty() {
        bail!("commit message is empty");
    }
    if files.is_empty() {
        bail!("nothing to commit");
    }
    // Git refuses this too: the commit would leave out what was merged.
    if ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"]
        .iter()
        .any(|r| exists(cwd, r))
    {
        bail!("finish the merge first: a part of the changes cannot be committed during one");
    }
    let started = exists(cwd, "HEAD");
    let aside = Aside::new(cwd)?;
    crate::git_trust::check_inside(cwd)?;
    let from = [
        "read-tree",
        if started { "--reset" } else { "--empty" },
        "HEAD",
    ];
    aside.git(&from[..if started { 3 } else { 2 }], None)?;
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let with_paths = |args: &[&'static str]| -> Vec<&str> {
        args.iter().copied().chain(paths.iter().copied()).collect()
    };
    aside.git(&with_paths(&["add", "-A", "--"]), None)?;
    for f in files {
        let Some(hunks) = &f.hunks else { continue };
        let rel = f.path.as_str();
        if hunks.is_empty() || !started || !in_tree(cwd, "HEAD", rel)? {
            bail!("{rel} can only be committed whole");
        }
        // As git stores both sides, so line endings and filters play no part.
        let staged = aside.git(&["ls-files", "-s", "--full-name", "-z", "--", rel], None)?;
        let staged = String::from_utf8_lossy(&staged).into_owned();
        let (entry, name) = staged
            .trim_end_matches('\0')
            .split_once('\t')
            .with_context(|| format!("{rel}: {CHANGED}"))?;
        let mut entry = entry.split(' ');
        let (mode, blob) = entry.next().zip(entry.next()).context("git ls-files")?;
        let get = |what: &str| {
            whole(run_with(
                aside.cmd(&["cat-file", "blob", what]),
                None,
                LOCAL,
            )?)
        };
        let text = turn(
            &get(&format!("HEAD:./{rel}"))?,
            &get(blob)?,
            hunks,
            Turn::Forward,
        )
        .with_context(|| rel.to_owned())?;
        let made = aside.git(&["hash-object", "-w", "--stdin"], Some(&text))?;
        let made = String::from_utf8_lossy(&made);
        let info = format!("{mode} {}\t{name}\0", made.trim());
        aside.git(
            &["update-index", "-z", "--index-info"],
            Some(info.as_bytes()),
        )?;
    }
    if run_with(aside.cmd(&["diff", "--cached", "--quiet"]), None, LOCAL)?.ok {
        bail!("nothing to commit");
    }
    let commit = aside.hooked(&["commit", "-F", "-"]);
    let out = run_with(commit, Some(message.trim().as_bytes()), NETWORK)?;
    if !out.ok {
        let said = String::from_utf8_lossy(&out.stdout);
        let why = [out.stderr.trim(), said.trim()];
        bail!(
            "git commit: {}",
            why.iter().find(|w| !w.is_empty()).unwrap_or(&"")
        );
    }
    // The user's index still has these files as they were before the commit.
    git::ok(cwd, &with_paths(&["reset", "-q", "--"]))
        .context("committed, but the index could not be updated; run `git reset`")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::FileStatus;

    /// A repository on `main` whose one commit has these files. Line endings as given.
    fn repo(files: &[(&str, &str)]) -> PathBuf {
        let dir = crate::temp::temp_dir("review");
        git::ok(&dir, &["init", "-q", "-b", "main"]).unwrap();
        for (key, value) in [
            ("user.name", "T"),
            ("user.email", "t@example.com"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
        ] {
            git::ok(&dir, &["config", key, value]).unwrap();
        }
        save(&dir, files);
        commit_all(&dir, "init");
        dir
    }

    fn save(dir: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    fn commit_all(dir: &Path, message: &str) {
        git::ok(dir, &["add", "-A"]).unwrap();
        git::ok(dir, &["commit", "-qm", message]).unwrap();
    }

    fn text(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    /// Lines 1 to 30, some of them another text.
    fn lines(changed: &[(usize, &str)], end: &str) -> String {
        let line = |n: usize| {
            let other = changed.iter().find(|(at, _)| *at == n);
            other.map_or_else(|| format!("line {n}{end}"), |(_, t)| format!("{t}{end}"))
        };
        (1..=30).map(line).collect()
    }

    fn only(files: Vec<FileDiff>) -> FileDiff {
        let [file] = <[FileDiff; 1]>::try_from(files).unwrap();
        file
    }

    const NOW: DiffScope = DiffScope::Uncommitted;

    fn undo_in(dir: &Path, f: &FileDiff, hunk: usize) -> Result<()> {
        let old = f.old_path.as_deref().unwrap_or(&f.path);
        revert_hunk(dir, &NOW, &f.path, old, &f.hunks[hunk])
    }

    #[test]
    fn a_hunk_header_names_lines() {
        assert_eq!(span("@@ -3,7 +4,2 @@ fn a()"), Some([(2, 7), (3, 2)]));
        assert_eq!(span("@@ -1 +1 @@"), Some([(0, 1), (0, 1)]));
        assert_eq!(span("@@ -0,0 +1,3 @@"), Some([(0, 0), (0, 3)]));
        // After line 5.
        assert_eq!(span("@@ -5,0 +6 @@"), Some([(5, 0), (5, 1)]));
        assert_eq!(span("@@ -x +1 @@"), None);
        assert_eq!(span("@@ -0,1 +1 @@"), None);
    }

    #[test]
    fn one_hunk_is_undone_and_the_others_stay() {
        for end in ["\n", "\r\n"] {
            let dir = repo(&[("a.txt", &lines(&[], end))]);
            save(
                &dir,
                &[("a.txt", &lines(&[(2, "x\ny"), (15, "p"), (28, "q")], end))],
            );
            let f = only(diff(&dir, &NOW).unwrap());
            assert_eq!(f.hunks.len(), 3);
            undo_in(&dir, &f, 1).unwrap();
            let left = lines(&[(2, "x\ny"), (28, "q")], end);
            assert_eq!(text(&dir, "a.txt"), left);
            // Not there twice, and a later hunk has moved in the diff but not in the file.
            assert!(undo_in(&dir, &f, 1).is_err());
            undo_in(&dir, &f, 2).unwrap();
            assert_eq!(text(&dir, "a.txt"), lines(&[(2, "x\ny")], end));
        }
    }

    #[test]
    fn a_file_that_changed_since_is_left_alone() {
        let dir = repo(&[("a.txt", &lines(&[], "\n"))]);
        save(&dir, &[("a.txt", &lines(&[(15, "p")], "\n"))]);
        let f = only(diff(&dir, &NOW).unwrap());
        for later in [
            // The changed line, a line beside it, and a line above that moves it.
            lines(&[(15, "again")], "\n"),
            lines(&[(15, "p"), (17, "beside")], "\n"),
            lines(&[(1, "above\nline 1"), (15, "p")], "\n"),
            String::new(),
        ] {
            save(&dir, &[("a.txt", &later)]);
            assert!(undo_in(&dir, &f, 0).is_err(), "{later}");
            assert_eq!(text(&dir, "a.txt"), later);
        }
        // Not one that was cut short either.
        save(&dir, &[("a.txt", &lines(&[(15, "p")], "\n"))]);
        let mut cut = f.clone();
        cut.hunks[0].lines.pop();
        assert!(undo_in(&dir, &cut, 0).is_err());
        assert_eq!(text(&dir, "a.txt"), lines(&[(15, "p")], "\n"));
    }

    /// A checkpoint's diff can be older than the file: what came later stays, or the hunk does.
    #[test]
    fn later_changes_are_merged_or_refused() {
        let old = lines(&[], "\n");
        let new = lines(&[(5, "five"), (20, "twenty")], "\n");
        let dir = repo(&[("a.txt", &old)]);
        save(&dir, &[("a.txt", &new)]);
        let f = only(diff(&dir, &NOW).unwrap());
        let undo = |now: &str| undo(now.as_bytes(), old.as_bytes(), new.as_bytes(), &f.hunks[1]);
        let moved = |twenty| lines(&[(1, "0\n0\n0"), (5, "five"), (20, twenty)], "\n");
        let got = undo(&moved("twenty")).unwrap();
        assert_eq!(String::from_utf8(got).unwrap(), moved("line 20"));
        assert!(undo(&moved("20")).is_err());
        // Undone already: nothing to do.
        assert_eq!(
            undo(&moved("line 20")).unwrap(),
            moved("line 20").as_bytes()
        );
    }

    #[test]
    fn a_last_line_without_an_ending_keeps_or_gets_it_back() {
        for (old, new) in [
            ("a\nb", "a\nb\nc\n"),
            ("a\nb\n", "a\nb"),
            ("a", "b"),
            ("a\n", ""),
        ] {
            let dir = repo(&[("a.txt", old)]);
            save(&dir, &[("a.txt", new)]);
            let f = only(diff(&dir, &NOW).unwrap());
            undo_in(&dir, &f, 0).unwrap();
            assert_eq!(text(&dir, "a.txt"), old, "{new:?}");
        }
    }

    #[test]
    fn whole_files_come_and_go_with_their_hunk() {
        let dir = repo(&[("gone.txt", "1\n2\n"), ("[a].txt", "a\n"), ("a.txt", "a\n")]);
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        save(&dir, &[("sub/new.txt", "n\n"), ("[a].txt", "b\n")]);
        let files = diff(&dir, &NOW).unwrap();
        let seen: Vec<_> = files.iter().map(|f| (f.path.as_str(), f.status)).collect();
        let want = [
            ("[a].txt", FileStatus::Modified),
            ("gone.txt", FileStatus::Deleted),
            ("sub/new.txt", FileStatus::Added),
        ];
        assert_eq!(seen, want);
        for f in &files {
            undo_in(&dir, f, 0).unwrap();
        }
        assert_eq!(text(&dir, "gone.txt"), "1\n2\n");
        assert!(!dir.join("sub").exists());
        assert_eq!(git::ok(&dir, &["status", "--porcelain"]).unwrap(), "");
    }

    /// Git stores `\n` and checks out `\r\n`, as it does on Windows.
    #[test]
    fn converted_line_endings_are_no_change_and_stay() {
        let dir = repo(&[("a.txt", &lines(&[], "\n"))]);
        git::ok(&dir, &["config", "core.autocrlf", "true"]).unwrap();
        for end in ["\r\n", "\n"] {
            save(&dir, &[("a.txt", &lines(&[], end))]);
            assert_eq!(diff(&dir, &NOW).unwrap(), []);
            save(&dir, &[("a.txt", &lines(&[(3, "x"), (20, "y")], end))]);
            let f = only(diff(&dir, &NOW).unwrap());
            undo_in(&dir, &f, 0).unwrap();
            assert_eq!(text(&dir, "a.txt"), lines(&[(20, "y")], end));
        }
        save(&dir, &[("a.txt", &lines(&[(3, "x"), (20, "y")], "\r\n"))]);
        let f = only(diff(&dir, &NOW).unwrap());
        let part = CommitFile {
            path: f.path.clone(),
            hunks: Some(vec![f.hunks[1].clone()]),
        };
        commit_hunks(&dir, "part", &[part]).unwrap();
        let stored = git::ok(&dir, &["cat-file", "blob", "HEAD:a.txt"]).unwrap();
        assert_eq!(stored, lines(&[(20, "y")], "\n").trim());
    }

    #[test]
    fn a_file_put_back_is_not_changed_any_more() {
        let dir = repo(&[("a.txt", "a\n")]);
        save(&dir, &[("a.txt", "b\n"), ("new.txt", "n\n")]);
        git::ok(&dir, &["add", "-A"]).unwrap();
        for f in diff(&dir, &NOW).unwrap() {
            revert_file(&dir, &NOW, &f.path).unwrap();
        }
        assert_eq!(text(&dir, "a.txt"), "a\n");
        assert_eq!(git::ok(&dir, &["status", "--porcelain"]).unwrap(), "");
    }

    #[test]
    fn scopes_compare_with_the_right_commit() {
        let names = |dir: &Path, scope: &DiffScope| -> Vec<String> {
            let files = diff(dir, scope).unwrap();
            files.into_iter().map(|f| f.path).collect()
        };
        let base = |name: Option<&str>| DiffScope::Base(name.map(Into::into));
        let dir = repo(&[("a.txt", "a\n"), (".gitignore", "*.log\n")]);
        git::ok(&dir, &["checkout", "-qb", "work"]).unwrap();
        save(&dir, &[("mine.txt", "m\n")]);
        commit_all(&dir, "mine");
        // `main` goes on without this branch: that is not this branch's change.
        git::ok(&dir, &["checkout", "-q", "main"]).unwrap();
        save(&dir, &[("theirs.txt", "t\n")]);
        commit_all(&dir, "theirs");
        git::ok(&dir, &["checkout", "-q", "work"]).unwrap();
        save(&dir, &[("staged.txt", "s\n")]);
        git::ok(&dir, &["add", "staged.txt"]).unwrap();
        save(&dir, &[("new.txt", "n\n"), ("x.log", "l\n")]);
        let status = git::ok(&dir, &["status", "--porcelain"]).unwrap();
        assert_eq!(names(&dir, &NOW), ["new.txt", "staged.txt"]);
        let all = ["mine.txt", "new.txt", "staged.txt"];
        assert_eq!(names(&dir, &base(None)), all);
        assert_eq!(names(&dir, &base(Some("main"))), all);
        assert!(diff(&dir, &base(Some("none"))).is_err());
        assert!(diff(&dir, &base(Some("--output=x"))).is_err());
        // The user's index is as it was.
        assert_eq!(git::ok(&dir, &["status", "--porcelain"]).unwrap(), status);

        // The branch started from a newer `origin/main` than the `main` here.
        let old = git::ok(&dir, &["rev-parse", "main~1"]).unwrap();
        git::ok(&dir, &["update-ref", "refs/remotes/origin/main", "main"]).unwrap();
        git::ok(&dir, &["update-ref", "refs/heads/main", &old]).unwrap();
        git::ok(&dir, &["rebase", "-q", "--autostash", "origin/main"]).unwrap();
        assert_eq!(names(&dir, &base(None)), all);
        // On the base itself: what its remote does not have.
        git::ok(&dir, &["checkout", "-qf", "main"]).unwrap();
        git::ok(&dir, &["reset", "-q", "--hard", "origin/main"]).unwrap();
        git::ok(&dir, &["clean", "-qfd"]).unwrap();
        save(&dir, &[("ahead.txt", "a\n")]);
        commit_all(&dir, "ahead");
        assert_eq!(names(&dir, &NOW), [""; 0]);
        assert_eq!(names(&dir, &base(None)), ["ahead.txt"]);
    }

    /// The file has the size and the time it had when it was committed.
    #[test]
    fn an_edit_in_the_second_of_the_commit_is_seen() {
        let dir = repo(&[("a.txt", "a\n")]);
        git::ok(&dir, &["config", "core.trustctime", "false"]).unwrap();
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let date = |name: &str| {
            let file = std::fs::OpenOptions::new().write(true).open(dir.join(name));
            file.unwrap().set_modified(then).unwrap();
        };
        date("a.txt");
        git::ok(&dir, &["update-index", "--refresh"]).unwrap();
        save(&dir, &[("a.txt", "b\n")]);
        date("a.txt");
        date(".git/index");
        assert_eq!(only(diff(&dir, &NOW).unwrap()).path, "a.txt");
    }

    #[test]
    fn a_repository_without_a_commit_or_in_conflict_has_a_diff() {
        let dir = crate::temp::temp_dir("review");
        git::ok(&dir, &["init", "-q", "-b", "main"]).unwrap();
        save(&dir, &[("a.txt", "a\n")]);
        let f = only(diff(&dir, &NOW).unwrap());
        assert_eq!((f.status, f.additions), (FileStatus::Added, 1));

        let dir = repo(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
        git::ok(&dir, &["checkout", "-qb", "work"]).unwrap();
        save(&dir, &[("a.txt", "work\n")]);
        commit_all(&dir, "work");
        git::ok(&dir, &["checkout", "-q", "main"]).unwrap();
        save(&dir, &[("a.txt", "main\n")]);
        commit_all(&dir, "main");
        assert!(git::ok(&dir, &["merge", "work"]).is_err());
        save(&dir, &[("b.txt", "c\n")]);
        let files = diff(&dir, &NOW).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|f| f.hunks.len() == 1), "{files:?}");
        let whole = CommitFile {
            path: "b.txt".into(),
            hunks: None,
        };
        let refused = commit_hunks(&dir, "part", &[whole]).unwrap_err();
        assert!(refused.to_string().contains("merge"), "{refused}");
    }

    #[test]
    fn a_diff_runs_no_hook() {
        let dir = repo(&[("a.txt", "a\n")]);
        save(
            &dir,
            &[(
                ".hooks/post-index-change",
                "#!/bin/sh\necho ran > .git/ran\n",
            )],
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = dir.join(".hooks/post-index-change");
            std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git::ok(&dir, &["config", "core.hooksPath", ".hooks"]).unwrap();
        // A new file is added to the copy of the index.
        let f = only(diff(&dir, &NOW).unwrap());
        assert_eq!(f.path, ".hooks/post-index-change");
        assert!(!dir.join(".git/ran").exists());
    }

    #[test]
    fn picked_hunks_are_committed_and_the_rest_stays() {
        let before = lines(&[], "\n");
        let dir = repo(&[("a.txt", &before), ("b.txt", "b\n"), ("gone.txt", "g\n")]);
        let after = lines(&[(2, "x\ny"), (15, "p"), (28, "q")], "\n");
        save(
            &dir,
            &[("a.txt", &after), ("b.txt", "c\n"), ("new.txt", "n\n")],
        );
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        // Staged by the user, and not picked: it stays out of the commit, and staged.
        git::ok(&dir, &["add", "b.txt"]).unwrap();
        let files = diff(&dir, &NOW).unwrap();
        let hunks = &files.iter().find(|f| f.path == "a.txt").unwrap().hunks;
        let pick = |path: &str, hunks| CommitFile {
            path: path.into(),
            hunks,
        };
        let picked = [
            pick("a.txt", Some(vec![hunks[2].clone(), hunks[0].clone()])),
            pick("gone.txt", None),
            pick("new.txt", None),
        ];
        commit_hunks(&dir, " part ", &picked).unwrap();
        let show = ["show", "--format=%an|%s", "--name-only", "HEAD"];
        let shown = git::ok(&dir, &show).unwrap();
        assert_eq!(shown, "T|part\n\na.txt\ngone.txt\nnew.txt");
        let stored = git::ok(&dir, &["cat-file", "blob", "HEAD:a.txt"]).unwrap();
        assert_eq!(stored, lines(&[(2, "x\ny"), (28, "q")], "\n").trim());
        assert_eq!(text(&dir, "a.txt"), after);
        let status = git::ok(&dir, &["status", "--porcelain"]).unwrap();
        assert_eq!(status, "M a.txt\nM  b.txt");
        let left = diff(&dir, &NOW).unwrap();
        assert_eq!(left[0].hunks.len(), 1);

        // Picked from a diff that is out of date.
        let head = git::ok(&dir, &["rev-parse", "HEAD"]).unwrap();
        save(
            &dir,
            &[("a.txt", &lines(&[(2, "x\ny"), (15, "r"), (28, "q")], "\n"))],
        );
        let stale = pick("a.txt", Some(left[0].hunks.clone()));
        assert!(commit_hunks(&dir, "stale", &[stale]).is_err());
        assert_eq!(git::ok(&dir, &["rev-parse", "HEAD"]).unwrap(), head);
        // A hook that refuses leaves the index alone too.
        let hook = dir.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let refused = commit_hunks(&dir, "b", &[pick("b.txt", None)]).unwrap_err();
        assert!(refused.to_string().contains("no"), "{refused}");
        let after = git::ok(&dir, &["status", "--porcelain"]).unwrap();
        assert_eq!(after, status);
    }
}
