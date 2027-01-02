//! Git checkpoints: a shadow bare repository per project records the work tree before and after
//! every turn, without touching the user's own `.git`.
//!
//! The shadow lives in `<data>/checkpoints/<project_id>.git`; every git call sets
//! `GIT_DIR=<shadow>`, `GIT_WORK_TREE=<project>` and a private `GIT_INDEX_FILE`. If the project has
//! its own repository, its object store is added as an alternate so snapshots share blobs.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError, TryLockResult,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use bunshn_protocol::{
    DiffLine, DiffLineKind, DiffScope, Event, FileDiff, FileStatus, Hunk, ProtoError, Response,
    ThreadId, ThreadStatus, TurnId,
};

use crate::{
    near, review,
    store::{Store, ThreadCtx, Undo, bad, internal, lock},
};

/// Upper bound for one git command (the first snapshot of a large tree is the slow one).
const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a prompt waits for the snapshot before its turn.
pub const BEFORE_LIMIT: Duration = Duration::from_secs(5);
/// How long the end of a turn, and with it the queue, waits for the snapshot after it.
const AFTER_LIMIT: Duration = Duration::from_secs(15);
/// How long a snapshot goes on that came too late for its turn, see [`Limit::late`].
const WARM_LIMIT: Duration = Duration::from_secs(600);
/// How long none goes on in a folder where that was not enough: each would read it all again.
const WARM_AGAIN: Duration = Duration::from_secs(60 * 60);
/// Git output kept per command; the rest is discarded.
pub(crate) const MAX_OUTPUT: usize = 16 * 1024 * 1024;
/// What snapshots leave out: `.git` (without a slash, so a worktree's `.git` file too), and the
/// file Claude holds while it has a timer.
const EXCLUDE: &str = ".git\n.claude/scheduled_tasks.lock\n";
/// The file in a shadow repository whose time says when it was last maintained.
const MAINTAINED: &str = "bunshn-maintained";
/// Begins a line `folder <commit> <path>` in the message of a snapshot's commit.
const FOLDER: &str = "folder ";
/// A line in the message of each snapshot's commit that says what it could not read is noted
/// there. Snapshots from before have none, and may miss any file.
const NOTED: &str = "unread noted";
/// Begins a line `unread <path>` under it: a file, or with a slash at its end a folder.
const UNREAD: &str = "unread ";
/// A line that says what was ignored then is noted too, each as `ignored <path>` under it.
const IGNORED_NOTED: &str = "ignored noted";
const IGNORED: &str = "ignored ";
/// A longer list is not noted: a rewind to that snapshot deletes nothing then.
const MAX_IGNORED: usize = 4 * 1024 * 1024;
/// How much a git command may complain; a snapshot that says more may not name all it missed.
const MAX_ERRORS: usize = 4 * 1024 * 1024;
/// Stands in a nested repository for one moment, in the index only (see [`Repo::enter_nested`]).
const SEED: &str = ".bunshn-seed";
const MAX_FILE_LINES: usize = 2000;
pub(crate) const MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;

pub(crate) const IDENT: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Bunshn"),
    ("GIT_AUTHOR_EMAIL", "bunshn@localhost"),
    ("GIT_COMMITTER_NAME", "Bunshn"),
    ("GIT_COMMITTER_EMAIL", "bunshn@localhost"),
];

/// A thread's snapshot target. The shadow repository is per project, but each thread has its own
/// work tree (the project, or a git worktree of it) and so its own index file: sharing one index
/// between work trees would make every snapshot rehash and rewrite the other tree's entries.
#[derive(Debug, Clone)]
pub struct Target {
    pub project_id: String,
    /// Names the private index (`bunshn-index-<thread>`).
    pub thread_id: String,
    /// The work tree: the project directory or the thread's worktree.
    pub path: PathBuf,
    /// The project directory, whose `.git/objects` is the shadow's alternate (a worktree's own
    /// `.git` is a file and shares those objects).
    pub project_path: PathBuf,
    /// The project's other folders. Each is a snapshot of its own, which the commit of the work
    /// tree names in its message ([`FOLDER`]).
    pub folders: Vec<String>,
}

impl Target {
    /// The folder `path` lies in, by its place in `folders`, and the path inside it.
    fn folder_of(&self, path: &str) -> Option<(usize, String)> {
        let mut folders = self.folders.iter().enumerate();
        folders.find_map(|(n, f)| Some((n, crate::files::inside(f, path)?)))
    }
}

/// The work of another thread, or of a helper that outlasted its turn, since the turn that is
/// rewound: what it changed is not taken back.
pub struct Beside {
    /// Whose it is, to begin a sentence with.
    pub who: String,
    pub before: String,
    /// Without one: up to now.
    pub after: Option<String>,
    /// In the same work tree, not only in the project's other folders.
    pub same_tree: bool,
}

/// What snapshots could not read. Nothing there is deleted or overwritten on their word.
/// Second, what was ignored, where that is noted: by rules that need not be in any snapshot, such
/// as a `.gitignore` that ignores itself.
#[derive(Default)]
struct Unread(BTreeSet<String>, Option<BTreeSet<String>>);

/// `path` as names are compared: where the disk does not tell case apart, they are one file.
fn fold(path: &str) -> String {
    match cfg!(any(windows, target_os = "macos")) {
        true => path.to_lowercase(),
        false => path.to_owned(),
    }
}

/// Whether `path`, or a folder it is in (with a slash at its end), is in `ignored`, all folded.
fn was_ignored(ignored: &HashSet<String>, path: &str) -> bool {
    let path = fold(path);
    let mut above = path.match_indices('/').map(|(at, _)| &path[..=at]);
    ignored.contains(&path) || above.any(|a| ignored.contains(a))
}

impl Unread {
    /// Whether `path`, or a file below it, is among them.
    fn covers(&self, path: &str) -> bool {
        let below = |a: &str, b: &str| {
            a.strip_prefix(b)
                .is_some_and(|r| r.is_empty() || r.starts_with('/'))
        };
        let path = fold(path);
        self.0.iter().any(|u| {
            let u = fold(u.trim_end_matches('/'));
            below(&path, &u) || below(&u, &path)
        })
    }

    /// The lines of a snapshot's message that record them.
    fn lines(&self) -> String {
        let paths = self.0.iter().map(|p| format!("\n{UNREAD}{p}"));
        let mut lines = format!("\n{NOTED}{}", paths.collect::<String>());
        if let Some(ignored) = &self.1 {
            lines += &format!("\n{IGNORED_NOTED}");
            lines.extend(ignored.iter().map(|p| format!("\n{IGNORED}{p}")));
        }
        lines
    }

    /// The ignored paths as [`was_ignored`] takes them.
    fn ignored(&self) -> impl Iterator<Item = String> {
        self.1.iter().flatten().map(|p| fold(p))
    }

    /// Those that `git add` complained about, in the C locale.
    fn of(errors: &str) -> Self {
        let path = |line: &str| {
            let between = |start: &str, end: &str| {
                let rest = line.strip_prefix(start)?;
                Some(rest[..rest.rfind(end)?].to_owned())
            };
            between("warning: could not open directory '", "': ")
                .or_else(|| between("error: open(\"", "\"): "))
                .or_else(|| between("error: readlink(\"", "\"): "))
                .or_else(|| between("error: unable to index file '", "'"))
                .or_else(|| between("error: invalid path '", "'"))
                .or_else(|| between("error: unable to add '", "' to index"))
                .or_else(|| between("error: '", "' does not have a commit checked out"))
                .or_else(|| between("error: ", ": failed to insert into database"))
        };
        Self(errors.lines().filter_map(path).collect(), None)
    }
}

/// What a rewind does in one work tree.
struct Undoing {
    /// Left as they are: a snapshot could not read them.
    unread: Vec<String>,
    /// Not deleted: the snapshot gone back to does not note what it left out.
    kept: Vec<String>,
    /// Links to other folders: nothing is done behind them.
    links: BTreeSet<String>,
    /// Before the paths of this work tree, to name them.
    prefix: String,
    /// Something to be restored is left as it is, so nothing is deleted anywhere: what is to go
    /// may be the only copy of it.
    blocked: bool,
    repo: Repo,
    commit: String,
    restore: Vec<Vec<u8>>,
    delete: Vec<Vec<u8>>,
}

/// How long a snapshot may take.
#[derive(Debug, Clone, Copy)]
pub struct Limit {
    /// Its turn waits for it until then.
    pub by: Instant,
    /// How long it goes on after that. It is no use to its turn then, as the agent may be changing
    /// files, but the index it leaves makes the next one fast.
    pub late: Duration,
}

impl Limit {
    fn within(time: Duration) -> Self {
        Self {
            by: Instant::now() + time,
            late: Duration::ZERO,
        }
    }

    fn end(&self) -> Instant {
        self.by + self.late
    }
}

/// A command or a lock took longer than it may.
#[derive(Debug)]
struct TimedOut(u64);

impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "command timed out after {}s", self.0)
    }
}

impl std::error::Error for TimedOut {}

pub struct Checkpoints {
    root: PathBuf,
    /// One lock per project: the shadow index is shared by all operations on it.
    locks: Mutex<HashMap<String, Arc<Locks>>>,
}

pub(crate) struct Output {
    pub ok: bool,
    /// `None`: a signal ended it.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Output {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }
}

struct Repo {
    git_dir: PathBuf,
    work_tree: PathBuf,
    index: PathBuf,
    /// No hook runs for a snapshot or a rewind.
    quiet: crate::git::Quiet,
    /// Of the snapshot at work. Without one each command has [`GIT_TIMEOUT`].
    limit: Option<(Limit, Arc<Locks>)>,
}

impl Repo {
    fn git(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<Output> {
        let cmd = self.cmd(args);
        let Some((limit, locks)) = &self.limit else {
            return run(cmd, stdin);
        };
        let left = limit.end().saturating_duration_since(Instant::now());
        // A late one makes way for what needs the project alone.
        let stop = || Instant::now() >= limit.by && locks.wanted.load(Ordering::SeqCst) > 0;
        // Not kept: a git that outlives the server would work on the index beside the next one's.
        collect(cmd, stdin, left, false, drain, &stop)
    }

    #[allow(clippy::disallowed_methods)]
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        cmd.args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.quotepath=false",
            "-c",
            "core.longpaths=true",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "commit.gpgsign=false",
            // A line for each file with LF would not fit in what is read of its errors.
            "-c",
            "core.safecrlf=false",
            "-c",
            "gc.auto=0",
            // Without the hash `is_whole` knows nothing.
            "-c",
            "index.skipHash=false",
        ])
        .args(self.quiet.args())
        .args(args)
        .current_dir(&self.work_tree)
        .env("GIT_DIR", &self.git_dir)
        .env("GIT_WORK_TREE", &self.work_tree)
        .env("GIT_INDEX_FILE", &self.index)
        .env("GIT_TERMINAL_PROMPT", "0")
        // [`Unread::of`] reads what git says.
        .env("LC_ALL", "C")
        // Paths are file names, not globs: `[id].tsx` must not also match `i.tsx`.
        .env("GIT_LITERAL_PATHSPECS", "1")
        .envs(IDENT);
        self.quiet
            .env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
        cmd
    }

    /// Run git and require success; returns trimmed stdout.
    fn ok(&self, args: &[&str]) -> Result<String> {
        let out = self.git(args, None)?;
        if !out.ok {
            bail!("git {}: {}", args.join(" "), out.stderr.trim());
        }
        Ok(out.text())
    }

    /// Stage the whole work tree into the private index and write it as a tree. Also what could
    /// not be read, which the tree lacks or has as it was before, and with `ignored` what that is.
    fn write_tree(&self, ignored: bool) -> Result<(String, Unread)> {
        // Nobody else uses this index now: this one is of a git that was killed.
        let lock = self.index.with_extension("lock");
        let _ = std::fs::remove_file(&lock);
        if lock.exists() {
            bail!("another git still works on the index");
        }
        if self.index.exists() && !is_whole(&self.index) {
            eprintln!("checkpoint: the index is damaged; starting a new one");
            std::fs::remove_file(&self.index)?;
        }
        self.stage(ignored).or_else(|e| {
            // Nothing is wrong with the index, and the next snapshot needs it to be faster.
            if e.is::<TimedOut>() {
                return Err(e);
            }
            // An index can be broken, or name files that `maintain` dropped: start a new one.
            eprintln!("checkpoint: {e:#}");
            let _ = std::fs::remove_file(&self.index);
            self.stage(ignored)
        })
    }

    fn stage(&self, ignored: bool) -> Result<(String, Unread)> {
        self.enter_nested()?;
        self.leave_nested()?;
        // A file git cannot read (locked, permissions) must not sink the snapshot.
        let add = self.git(&["add", "-A", "--ignore-errors"], None)?;
        // Only 1 is that. After any other the index is not of now, and `write-tree` would take it.
        if !matches!(add.code, Some(0 | 1)) {
            bail!("git add: {}", add.stderr.trim());
        }
        if !add.stderr.is_empty() {
            eprintln!("checkpoint: git add: {}", add.stderr.trim());
        }
        let mut unread = Unread::of(&add.stderr);
        if add.stderr.len() >= MAX_ERRORS || (!add.ok && unread.0.is_empty()) {
            bail!("git add did not say all it could not read");
        }
        // Side by side: the turn waits for this.
        let tree = std::thread::scope(|s| {
            let listed = ignored.then(|| s.spawn(|| self.ignored()));
            let tree = self.ok(&["write-tree"]);
            unread.1 = listed.and_then(|l| l.join().ok().flatten());
            tree
        })?;
        if let Some(listed) = &mut unread.1 {
            self.pass_over(&tree, listed)?;
        }
        Ok((tree, unread))
    }

    /// Git says nothing about a repository right inside the work tree of which `tree` holds no
    /// file: all that is in it was ignored.
    fn pass_over(&self, tree: &str, ignored: &mut BTreeSet<String>) -> Result<()> {
        let nested = nested(&self.work_tree)?;
        if nested.is_empty() {
            return Ok(());
        }
        let held = self.git(&["ls-tree", "-z", "--name-only", tree], None)?;
        if !held.ok {
            bail!("git ls-tree: {}", held.stderr.trim());
        }
        let held: HashSet<_> = held.stdout.split(|b| *b == 0).collect();
        for name in nested {
            if !held.contains(name.as_bytes()) && has_file(&self.work_tree.join(&name)) {
                ignored.insert(format!("{name}/"));
            }
        }
        Ok(())
    }

    /// Those of `paths` that hold more than a turn's work and are not to be deleted: in a folder
    /// that was a repository of its own in the snapshot `commit`, which has only a link to it, or
    /// what a file of `commit` is reached as through a link now.
    fn not_ours(&self, commit: &str, paths: &[Vec<u8>]) -> Result<HashSet<Vec<u8>>> {
        let list = self.git(&["ls-tree", "-r", "-z", "--full-tree", commit], None)?;
        // One that is cut short would miss what is to be kept.
        if !list.ok || list.stdout.len() >= MAX_OUTPUT {
            bail!("the checkpoint has too many files to tell which may be deleted");
        }
        let real = |p: &str| std::fs::canonicalize(self.work_tree.join(p)).ok();
        let (mut repos, mut reached) = (Vec::new(), HashSet::new());
        // By folder: a look at each file's would take seconds in a big tree.
        let mut linked = HashMap::new();
        for entry in list.stdout.split(|b| *b == 0) {
            let entry = String::from_utf8_lossy(entry);
            let Some((about, name)) = entry.split_once('\t') else {
                continue;
            };
            if about.starts_with("160000 ") {
                repos.push(format!("{}/", fold(name)));
            } else {
                let folder = name.rsplit_once('/').map_or("", |(f, _)| f).to_owned();
                let behind = || link_above(&self.work_tree, name).is_some();
                if *linked.entry(folder).or_insert_with(behind) {
                    reached.extend(real(name));
                }
            }
        }
        let keep = |path: &&Vec<u8>| {
            let name = String::from_utf8_lossy(path);
            let at = std::fs::symlink_metadata(self.work_tree.join(&*name));
            // Removing a link loses nothing.
            repos.iter().any(|r| fold(&name).starts_with(r))
                || at.is_ok_and(|m| !m.is_symlink())
                    && real(&name).is_some_and(|r| reached.contains(&r))
        };
        Ok(paths.iter().filter(keep).cloned().collect())
    }

    /// What is ignored now, a folder as one entry where all of it is. `None`: not to be told.
    fn ignored(&self) -> Option<BTreeSet<String>> {
        let args = [
            "ls-files",
            "-z",
            "-o",
            "-i",
            "--exclude-standard",
            "--directory",
        ];
        let out = self.git(&args, None).ok().filter(|o| o.ok)?;
        if out.stdout.len() >= MAX_IGNORED {
            return None;
        }
        let mut all = BTreeSet::new();
        for path in out.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let path = String::from_utf8_lossy(path);
            // A line of its own in the message: of a name with a line break, only its folder.
            match path.split_once('\n') {
                None => all.insert(path.into_owned()),
                Some((start, _)) => all.insert(start[..=start.rfind('/')?].to_owned()),
            };
        }
        // Git names a folder whose files all happen to be ignored, and then those too.
        let mut next = all.iter().skip(1);
        let alone = all.iter().filter(|p| {
            let below = next.next().is_some_and(|n| n.starts_with(p.as_str()));
            !(p.ends_with('/') && below)
        });
        Some(alone.cloned().collect())
    }

    /// Git records a repository inside the work tree as one link, or not at all while it has no
    /// commit, unless the index already holds a file in it: give each one such an entry. `add`
    /// then goes in, and drops the entry as there is no such file.
    // shortcut: only repositories right inside the work tree; walk deeper when someone nests them.
    fn enter_nested(&self) -> Result<()> {
        let nested = nested(&self.work_tree)?;
        if nested.is_empty() {
            return Ok(());
        }
        let blob = self.git(&["hash-object", "-w", "--stdin"], Some(b""))?;
        let entries: String = nested
            .iter()
            .map(|n| format!("100644 {}\t{n}/{SEED}\0", blob.text()))
            .collect();
        let args = ["update-index", "--add", "--replace", "-z", "--index-info"];
        let out = self.git(&args, Some(entries.as_bytes()))?;
        if !out.ok {
            bail!("git update-index: {}", out.stderr.trim());
        }
        Ok(())
    }

    /// Take the links to repositories further down out of the index. `add` puts them back; one that
    /// is there already it would look into, and git then runs what that repository's settings name.
    fn leave_nested(&self) -> Result<()> {
        let list = self.git(&["ls-files", "-s", "-z"], None)?;
        let list = crate::stash::done(list, "ls-files")?.stdout;
        let links = crate::git_trust::links(&list);
        if links.is_empty() {
            return Ok(());
        }
        // As long as the ids of this repository.
        let id = list.split(|b| *b == b' ').nth(1).map_or(40, <[u8]>::len);
        let none = format!("0 {}\t", "0".repeat(id));
        let gone = links.iter().map(|l| [none.as_bytes(), l, b"\0"].concat());
        let args = ["update-index", "-z", "--index-info"];
        let out = self.git(&args, Some(&gone.collect::<Vec<_>>().concat()))?;
        if !out.ok {
            bail!("git update-index: {}", out.stderr.trim());
        }
        Ok(())
    }

    /// The snapshots of the project's other folders that belong to the one in `commit`, by path.
    fn folders_of(&self, commit: &str) -> Result<HashMap<String, String>> {
        let text = self.ok(&["cat-file", "commit", commit])?;
        let lines = text.lines().filter_map(|l| l.strip_prefix(FOLDER));
        Ok(lines
            .filter_map(|l| l.split_once(' '))
            .map(|(commit, path)| (path.to_owned(), commit.to_owned()))
            .collect())
    }

    /// The name under which the snapshot `tree` has the file at `path`: on a disk that does not
    /// tell case apart, it may differ from `path` in that.
    fn name_in(&self, tree: &str, path: &str) -> Result<Option<String>> {
        let format = "--format=%(objecttype)";
        let args = ["ls-tree", "--full-tree", format, tree, "--", path];
        // A folder there is not the file: a junction on disk is one to git.
        if self.ok(&args)? == "blob" {
            return Ok(Some(path.to_owned()));
        }
        let args = ["ls-tree", "--full-tree", "-r", "-z", "--name-only", tree];
        let out = self.git(&args, None)?;
        if !out.ok {
            bail!("git ls-tree: {}", out.stderr.trim());
        }
        let names = out.stdout.split(|b| *b == 0).map(String::from_utf8_lossy);
        let mut names = names.filter(|n| same_file(&self.work_tree, n, path));
        Ok(names.next().map(std::borrow::Cow::into_owned))
    }

    /// Whether the file at `path` is on disk but not in the snapshot `tree` of now, so that what
    /// it holds would be lost: ignored, or git passed over it without a word. In the snapshot
    /// under another case, it counts only if `goes` says that one may be written over.
    fn unkept(&self, tree: &str, path: &str, goes: impl Fn(&str) -> bool) -> Result<bool> {
        let at = std::fs::symlink_metadata(self.work_tree.join(path));
        if !at.is_ok_and(|m| !m.is_dir()) {
            return Ok(false);
        }
        let name = self.name_in(tree, path)?;
        Ok(!name.is_some_and(|n| n == path || goes(&n)))
    }

    /// What the snapshots `commits` could not read, and whether all of them noted it.
    fn unread_in(&self, commits: &[&str]) -> Result<(Unread, bool)> {
        let (mut unread, mut noted) = (Unread::default(), true);
        // A few at a time: their lists of ignored files can be long.
        for commits in commits.chunks(3) {
            let ask: String = commits.iter().map(|c| format!("{c}\n")).collect();
            let out = self.git(&["cat-file", "--batch"], Some(ask.as_bytes()))?;
            if !out.ok {
                bail!("git cat-file: {}", out.stderr.trim());
            }
            let mut rest = &out.stdout[..];
            for commit in commits {
                // `<id> commit <size> LF <that many bytes> LF`
                let parsed = rest.iter().position(|b| *b == b'\n').and_then(|end| {
                    let head = std::str::from_utf8(&rest[..end]).ok()?;
                    let size: usize = head.split_once(" commit ")?.1.parse().ok()?;
                    let body = rest.get(end + 1..end + 1 + size)?;
                    Some((String::from_utf8_lossy(body), end + 2 + size))
                });
                let (body, next) =
                    parsed.with_context(|| format!("cannot read snapshot {commit}"))?;
                // The message begins after the first empty line.
                let message = body.split_once("\n\n").map_or("", |(_, m)| m);
                noted &= [NOTED, IGNORED_NOTED]
                    .iter()
                    .all(|n| message.lines().any(|l| l == *n));
                let lines = message
                    .lines()
                    .filter(|l| *l != NOTED && *l != IGNORED_NOTED);
                for line in lines {
                    if let Some(path) = line.strip_prefix(UNREAD) {
                        unread.0.insert(path.to_owned());
                    } else if let Some(path) = line.strip_prefix(IGNORED) {
                        unread.1.get_or_insert_default().insert(path.to_owned());
                    }
                }
                rest = rest.get(next..).unwrap_or_default();
            }
        }
        Ok((unread, noted))
    }

    /// Remove what a git that was killed, or lost its power, left: the lock would stop every later
    /// one, and a part of a pack can be as big as the user's repository. Call alone in the project,
    /// so no git is at work here.
    fn unlock(&self) {
        for name in ["packed-refs.lock", "packed-refs.new"] {
            let _ = std::fs::remove_file(self.git_dir.join(name));
        }
        let packs = std::fs::read_dir(self.git_dir.join("objects/pack"));
        for file in packs.into_iter().flatten().flatten() {
            let name = file.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("tmp_") || name.starts_with(".tmp-") {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }

    /// Those of `paths` that git ignored in the snapshot `commit`, by the rules of then: these are
    /// laid out in a folder of their own. Call alone in the project.
    fn ignored_in(&self, commit: &str, paths: &[Vec<u8>]) -> Result<Vec<Vec<u8>>> {
        let dir = self.git_dir.join("bunshn-rules");
        let clear = || match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        clear()?;
        let work_tree = dir.join("tree");
        std::fs::create_dir_all(&work_tree)?;
        let then = Repo {
            git_dir: self.git_dir.clone(),
            index: dir.join("index"),
            work_tree,
            quiet: self.quiet.clone(),
            limit: None,
        };
        let list = then.git(&["ls-tree", "-r", "-z", "--name-only", commit], None)?;
        if !list.ok {
            bail!("git ls-tree: {}", list.stderr.trim());
        }
        let files = list.stdout.split(|b| *b == 0);
        let rules = files.filter(|p| p.rsplit(|b| *b == b'/').next() == Some(b".gitignore"));
        let rules: Vec<_> = rules.map(<[u8]>::to_vec).collect();
        then.checkout(commit, &rules)?;
        let args = ["check-ignore", "--no-index", "--stdin", "-z"];
        let found = crate::git::ask_ignored(then.cmd(&args), paths);
        let _ = clear();
        found
    }

    /// Bring `paths` back from `commit`.
    fn checkout(&self, commit: &str, paths: &[Vec<u8>]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let list: Vec<_> = paths.iter().map(|p| [p, &b"\0"[..]].concat()).collect();
        let args = [
            "checkout",
            commit,
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ];
        let out = self.git(&args, Some(&list.concat()))?;
        if !out.ok {
            bail!("git checkout: {}", out.stderr.trim());
        }
        Ok(())
    }

    /// [`Self::checkout`] of as many of `paths` as can be; the others go into `failed`.
    fn restore(&self, commit: &str, paths: &[Vec<u8>], failed: &mut Vec<String>) {
        let Err(e) = self.checkout(commit, paths) else {
            return;
        };
        if paths.len() > 1 && !e.is::<TimedOut>() {
            let (first, second) = paths.split_at(paths.len() / 2);
            self.restore(commit, first, failed);
            self.restore(commit, second, failed);
            return;
        }
        eprintln!("checkpoint: {e:#}");
        let names = paths
            .iter()
            .map(|p| String::from_utf8_lossy(p).into_owned());
        failed.extend(names);
    }

    /// Where the disk does not tell case apart, a checkout of `paths` can leave the index with
    /// their other names too, and every later snapshot with both.
    fn forget_other_names(&self, paths: &[Vec<u8>]) -> Result<()> {
        if !cfg!(any(windows, target_os = "macos")) || paths.is_empty() {
            return Ok(());
        }
        let names = paths.iter().map(|p| String::from_utf8_lossy(p));
        let names: HashMap<_, _> = names.map(|p| (fold(&p), p)).collect();
        let list = self.git(&["ls-files", "-z"], None)?.stdout;
        let other = list.split(|b| *b == 0).filter(|n| {
            let n = String::from_utf8_lossy(n);
            let kept = names.get(&fold(&n));
            kept.is_some_and(|k| *k != n && same_file(&self.work_tree, k, &n))
        });
        let gone: Vec<u8> = other.flat_map(|n| [n, b"\0"].concat()).collect();
        if !gone.is_empty() {
            let args = ["update-index", "--force-remove", "-z", "--stdin"];
            let out = self.git(&args, Some(&gone))?;
            if !out.ok {
                bail!("git update-index: {}", out.stderr.trim());
            }
        }
        Ok(())
    }

    /// Without a parent: a snapshot that led to another thread's would keep that thread's files
    /// after its deletion.
    fn commit(&self, tree: &str, message: &str) -> Result<String> {
        // Not as an argument: a long list of unread files would not fit.
        let args = ["commit-tree", tree, "-F", "-"];
        let out = self.git(&args, Some(message.as_bytes()))?;
        if !out.ok {
            bail!("git commit-tree: {}", out.stderr.trim());
        }
        Ok(out.text())
    }

    /// Snapshots used to have the one before them as their parent, whichever thread that was of.
    /// Tell git to stop at each, as in a shallow clone.
    fn unchain(&self) -> Result<()> {
        const LAST: &str = "refs/bunshn/head";
        if !self.git(&["rev-parse", "-q", "--verify", LAST], None)?.ok {
            return Ok(());
        }
        let snapshots = self.ok(&["for-each-ref", "--format=%(objectname)", "refs/bunshn/"])?;
        std::fs::write(self.git_dir.join("shallow"), snapshots + "\n")?;
        self.ok(&["update-ref", "-d", LAST])?;
        Ok(())
    }

    /// Keep the work tree as it is, about to be changed, under
    /// `refs/bunshn/<thread>/rewound-<ms>-<folder>`. Returns its tree and what that could not read.
    fn keep(&self, thread_id: &ThreadId, folder: usize) -> Result<(String, Unread)> {
        let (tree, unread) = self.write_tree(false)?;
        let message = format!("bunshn {} before rewind{}", thread_id.0, unread.lines());
        let saved = self.commit(&tree, &message)?;
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let reference = format!("refs/bunshn/{}/rewound-{ms}-{folder}", thread_id.0);
        self.ok(&["update-ref", &reference, &saved])?;
        Ok((tree, unread))
    }
}

/// Whether the index ends with the hash of all that stands before it. Git does not look, and from
/// one that lost its end it can write a tree without some of the files.
fn is_whole(index: &Path) -> bool {
    use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, SHA256, digest};
    let Ok(all) = std::fs::read(index) else {
        return false;
    };
    // The second is of a user whose new repositories use SHA-256.
    [&SHA1_FOR_LEGACY_USE_ONLY, &SHA256]
        .into_iter()
        .any(|hash| {
            let at = all.len().checked_sub(hash.output_len());
            at.is_some_and(|at| digest(hash, &all[..at]).as_ref() == &all[at..])
        })
}

/// The names of the repositories right inside `dir`.
fn nested(dir: &Path) -> std::io::Result<Vec<String>> {
    Ok(std::fs::read_dir(dir)?
        .flatten()
        // Not through a link: git does not follow one either, and it can lead to another computer.
        .filter(|e| e.file_name() != ".git" && e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| near::symlink_metadata(e.path().join(".git")).is_ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect())
}

/// Whether there is a file in `dir`, not counting git's own.
fn has_file(dir: &Path) -> bool {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter(|e| e.file_name() != ".git").any(|e| {
        let folder = e.file_type().is_ok_and(|t| t.is_dir());
        !folder || has_file(&e.path())
    })
}

/// The object stores of the user's repositories in `target`, one a line. Those in `known` stay
/// while they exist: older snapshots may still borrow from them.
fn stores(target: &Target, known: &str) -> String {
    let mut stores: Vec<String> = known.lines().map(str::to_owned).collect();
    let folders = target.folders.iter().map(PathBuf::from);
    for dir in std::iter::once(target.project_path.clone()).chain(folders) {
        let inside = nested(&dir).unwrap_or_default();
        let repos = inside.iter().map(|n| dir.join(n));
        for repo in std::iter::once(dir.clone()).chain(repos) {
            let objects = repo.join(".git").join("objects");
            let line = objects.to_string_lossy().replace('\\', "/");
            if !stores.contains(&line) {
                stores.push(line);
            }
        }
    }
    stores.retain(|s| Path::new(s).is_dir());
    stores.iter().map(|s| format!("{s}\n")).collect()
}

fn run(cmd: Command, stdin: Option<&[u8]>) -> Result<Output> {
    run_with(cmd, stdin, GIT_TIMEOUT)
}

/// Spawn `cmd`, feed `stdin`, and collect its output. After `timeout` it is killed, and so is what
/// it started (git's ssh, a hook), which would go on and hold the pipes. What git leaves behind
/// when it is done in time, such as a credential daemon, stays.
pub(crate) fn run_with(cmd: Command, stdin: Option<&[u8]>, timeout: Duration) -> Result<Output> {
    spawn_collect(cmd, stdin, timeout, true, drain)
}

/// [`run_with`] that also ends the command when `stop` says so.
fn run_unless(cmd: Command, timeout: Duration, stop: &dyn Fn() -> bool) -> Result<Output> {
    collect(cmd, None, timeout, true, drain, stop)
}

/// [`run_with`] for a command that can print more than is wanted: only the last `max` bytes.
pub(crate) fn run_tail(
    cmd: Command,
    stdin: Option<&[u8]>,
    timeout: Duration,
    max: usize,
) -> Result<Output> {
    spawn_collect(cmd, stdin, timeout, true, move |mut pipe, _| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut end, mut buf) = (Vec::new(), [0; 16 * 1024]);
            while let Ok(n @ 1..) = pipe.read(&mut buf) {
                end.extend_from_slice(&buf[..n]);
                if end.len() > 2 * max {
                    end.drain(..end.len() - max);
                }
            }
            end.drain(..end.len().saturating_sub(max));
            let _ = tx.send(end);
        });
        rx
    })
}

/// The system's `curl`, to take its settings on stdin. They hold keys and sign-in details, so never
/// one that a folder in `PATH` puts before it.
#[allow(clippy::disallowed_methods)]
pub(crate) fn system_curl() -> Result<Command> {
    let mut cmd = Command::new(bunshn_update::system_program("curl")?);
    cmd.args(["-K", "-"]);
    Ok(cmd)
}

/// [`run_with`] for a harness: nothing it started outlives it.
pub(crate) fn run_harness(cmd: Command, stdin: Option<&[u8]>, timeout: Duration) -> Result<Output> {
    spawn_collect(cmd, stdin, timeout, false, drain)
}

/// Read `pipe` to its end on a thread of its own, which hands over the first `max` bytes.
fn drain(mut pipe: impl Read + Send + 'static, max: usize) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut pipe).take(max as u64).read_to_end(&mut buf);
        // Keep draining so the command never blocks on a full pipe.
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        let _ = tx.send(buf);
    });
    rx
}

fn spawn_collect(
    cmd: Command,
    stdin: Option<&[u8]>,
    timeout: Duration,
    keep: bool,
    read_out: impl FnOnce(std::process::ChildStdout, usize) -> mpsc::Receiver<Vec<u8>>,
) -> Result<Output> {
    collect(cmd, stdin, timeout, keep, read_out, &|| false)
}

fn collect(
    mut cmd: Command,
    stdin: Option<&[u8]>,
    timeout: Duration,
    keep: bool,
    read_out: impl FnOnce(std::process::ChildStdout, usize) -> mpsc::Receiver<Vec<u8>>,
    stop: &dyn Fn() -> bool,
) -> Result<Output> {
    // On a busy computer it could be done before it is killed.
    if timeout.is_zero() {
        return Err(TimedOut(0).into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let flags = crate::job::console_flags(cmd.get_program());
        cmd.creation_flags(flags);
    }
    // A process group of its own, to be killed as one.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd.spawn().with_context(|| format!("running {program}"))?;
    let tree = crate::job::contain_std(&child, keep);
    if let Some(data) = stdin {
        let mut pipe = child.stdin.take().expect("piped stdin");
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    let out = read_out(child.stdout.take().expect("piped stdout"), MAX_OUTPUT);
    let err = drain(child.stderr.take().expect("piped stderr"), MAX_ERRORS);
    let deadline = Instant::now() + timeout;
    let left = || deadline.saturating_duration_since(Instant::now());
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if left().is_zero() || stop() {
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // Something it left running can hold the pipes after it has ended.
    let done = status.and_then(|status| {
        let stdout = out.recv_timeout(left()).ok()?;
        Some((status, stdout, err.recv_timeout(left()).ok()?))
    });
    let Some((status, stdout, stderr)) = done else {
        tree.kill();
        let _ = child.kill();
        let _ = child.wait();
        return Err(TimedOut(timeout.as_secs()).into());
    };
    Ok(Output {
        ok: status.success(),
        code: status.code(),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// A project-relative path that stays inside the project and avoids `.git`.
pub(crate) fn clean_path(path: &str) -> Result<String> {
    let p = Path::new(path);
    let mut parts = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => bail!("path must be relative to the project: {path}"),
        }
    }
    if parts.is_empty() || parts[0].eq_ignore_ascii_case(".git") {
        bail!("invalid path: {path}");
    }
    Ok(parts.join("/"))
}

/// Snapshots of a project go on side by side: git takes new objects and refs from several at once.
/// What takes some away, or changes a work tree, is alone.
#[derive(Default)]
struct Locks {
    project: RwLock<()>,
    /// One for the private indexes of each thread.
    indexes: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// How many wait for `project`: [`Checkpoints::maintain`] makes way for them.
    waiting: AtomicUsize,
    /// How many of them want it alone: a late snapshot makes way for those ([`Repo::git`]).
    wanted: AtomicUsize,
    /// The work trees that a late snapshot did not get through, and when it gave up.
    gave_up: Mutex<HashMap<PathBuf, Instant>>,
}

/// The guard, unless another has the lock.
fn taken<G>(tried: TryLockResult<G>) -> Option<G> {
    match tried {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Try for a lock until `by`. The locks of the standard library cannot wait for a time.
fn lock_by<G>(by: Instant, tried: impl Fn() -> TryLockResult<G>) -> Result<G> {
    loop {
        if let Some(guard) = taken(tried()) {
            return Ok(guard);
        }
        if Instant::now() >= by {
            return Err(anyhow::Error::new(TimedOut(0)).context("the checkpoints are in use"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Locks {
    fn shared(&self, by: Instant) -> Result<RwLockReadGuard<'_, ()>> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let guard = lock_by(by, || self.project.try_read());
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        guard
    }

    fn alone(&self) -> RwLockWriteGuard<'_, ()> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.wanted.fetch_add(1, Ordering::SeqCst);
        let guard = self.project.write().unwrap_or_else(|p| p.into_inner());
        self.wanted.fetch_sub(1, Ordering::SeqCst);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        guard
    }

    /// [`Self::alone`], or an error after `by`.
    fn alone_by(&self, by: Instant) -> Result<RwLockWriteGuard<'_, ()>> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.wanted.fetch_add(1, Ordering::SeqCst);
        let guard = lock_by(by, || self.project.try_write());
        self.wanted.fetch_sub(1, Ordering::SeqCst);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        guard
    }

    fn index(&self, thread_id: &str) -> Arc<Mutex<()>> {
        let mut all = self.indexes.lock().unwrap_or_else(|p| p.into_inner());
        all.entry(thread_id.to_owned()).or_default().clone()
    }
}

impl Checkpoints {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("checkpoints"),
            locks: Mutex::default(),
        }
    }

    fn locks_of(&self, project_id: &str) -> Arc<Locks> {
        let mut locks = self.locks.lock().unwrap_or_else(|p| p.into_inner());
        locks.entry(project_id.to_owned()).or_default().clone()
    }

    /// End the late snapshots in the project: Windows deletes no folder that a git works in. No turn
    /// may begin meanwhile in the one that is to go.
    pub fn make_way(&self, project_id: &str) {
        let by = Instant::now() + AFTER_LIMIT;
        drop(self.locks_of(project_id).alone_by(by));
    }

    /// How long a snapshot of `target` may go on that comes too late.
    fn late(&self, target: &Target) -> Duration {
        let locks = self.locks_of(&target.project_id);
        let gave_up = locks.gave_up.lock().unwrap_or_else(|p| p.into_inner());
        match gave_up.get(&target.path) {
            Some(at) if at.elapsed() < WARM_AGAIN => Duration::ZERO,
            _ => WARM_LIMIT,
        }
    }

    /// Whether [`Self::repo`] has nothing to write.
    fn is_ready(&self, target: &Target) -> bool {
        let git_dir = self.root.join(format!("{}.git", target.project_id));
        let read = |file: &str| std::fs::read_to_string(git_dir.join(file)).unwrap_or_default();
        let known = read("objects/info/alternates");
        git_dir.join("HEAD").exists()
            && read("info/exclude") == EXCLUDE
            && stores(target, &known) == known
    }

    /// The project's shadow repository, created on first use.
    #[allow(clippy::disallowed_methods)]
    fn repo(&self, target: &Target) -> Result<Repo> {
        let git_dir = self.root.join(format!("{}.git", target.project_id));
        let repo = Repo {
            index: git_dir.join(format!("bunshn-index-{}", target.thread_id)),
            git_dir,
            work_tree: target.path.clone(),
            quiet: crate::git::Quiet::unasked(&target.path)?,
            limit: None,
        };
        if !repo.git_dir.join("HEAD").exists() {
            std::fs::create_dir_all(&self.root)?;
            let mut cmd = Command::new("git");
            cmd.args(["init", "--bare", "-q"]).arg(&repo.git_dir);
            let out = run(cmd, None)?;
            if !out.ok {
                bail!("git init: {}", out.stderr.trim());
            }
        }
        let exclude = repo.git_dir.join("info").join("exclude");
        if std::fs::read_to_string(&exclude).ok().as_deref() != Some(EXCLUDE) {
            std::fs::create_dir_all(exclude.parent().expect("has parent"))?;
            std::fs::write(&exclude, EXCLUDE)?;
        }
        let alternates = repo.git_dir.join("objects").join("info").join("alternates");
        let known = std::fs::read_to_string(&alternates).unwrap_or_default();
        let stores = stores(target, &known);
        if stores != known {
            std::fs::create_dir_all(alternates.parent().expect("has parent"))?;
            std::fs::write(&alternates, stores)?;
        }
        Ok(repo)
    }

    /// The shadow repository with folder `n` of the target as its work tree.
    fn folder_repo(&self, target: &Target, n: usize) -> Result<Repo> {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};
        let main = self.repo(target)?;
        let folder = &target.folders[n];
        let mut hash = DefaultHasher::new();
        folder.hash(&mut hash);
        let name = format!("bunshn-index-{}-{:016x}", target.thread_id, hash.finish());
        Ok(Repo {
            index: main.git_dir.join(name),
            work_tree: PathBuf::from(folder),
            git_dir: main.git_dir,
            quiet: main.quiet,
            limit: None,
        })
    }

    /// The project's shadow repository if it has one, for work that needs no work tree.
    fn existing(&self, project_id: &str, thread_id: &str) -> Option<Repo> {
        let git_dir = self.root.join(format!("{project_id}.git"));
        if !git_dir.join("HEAD").exists() {
            return None;
        }
        Some(Repo {
            index: git_dir.join(format!("bunshn-index-{thread_id}")),
            work_tree: git_dir.clone(),
            quiet: crate::git::Quiet::of(&git_dir).ok()?,
            git_dir,
            limit: None,
        })
    }

    /// Drop a deleted thread's checkpoint refs and private indexes. Its files go with the next
    /// [`Self::maintain`], which is due from now on.
    pub fn forget_thread(&self, project_id: &str, thread_id: &str) -> Result<()> {
        let locks = self.locks_of(project_id);
        let _guard = locks.alone();
        let Some(repo) = self.existing(project_id, thread_id) else {
            return Ok(());
        };
        let _ = std::fs::remove_file(repo.git_dir.join(MAINTAINED));
        repo.unlock();
        let refs = repo.ok(&[
            "for-each-ref",
            "--format=%(refname)",
            &format!("refs/bunshn/{thread_id}/"),
        ])?;
        let delete: String = refs.lines().map(|r| format!("delete {r}\n")).collect();
        if !delete.is_empty() {
            let out = repo.git(&["update-ref", "--stdin"], Some(delete.as_bytes()))?;
            if !out.ok {
                bail!("git update-ref: {}", out.stderr.trim());
            }
        }
        let index = format!("bunshn-index-{thread_id}");
        let of_folder = format!("{index}-");
        for e in std::fs::read_dir(&repo.git_dir)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == index || name.starts_with(&of_folder) {
                std::fs::remove_file(e.path())?;
            }
        }
        Ok(())
    }

    /// Delete a removed project's shadow repository.
    pub fn forget_project(&self, project_id: &str) -> Result<()> {
        let locks = self.locks_of(project_id);
        let _guard = locks.alone();
        let git_dir = self.root.join(format!("{project_id}.git"));
        match std::fs::remove_dir_all(git_dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// At most once a day per project, and after a thread's deletion, while no turn runs in it
    /// (`busy`): copy the objects borrowed
    /// from the user's repository into the shadow one (after a rebase and the user's own gc, old
    /// checkpoints would lose blobs), pack loose objects and the per-turn refs, and drop what no
    /// snapshot needs. Slow on a big repository; run after a turn. It stops when somebody waits for the
    /// project, and starts anew after a later turn. After a week without, it runs to its end.
    pub fn maintain(&self, project_id: &str, busy: bool) {
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        let locks = self.locks_of(project_id);
        // It does not wait: a late snapshot can take minutes, and all others would wait behind this.
        let Some(_guard) = taken(locks.project.try_write()) else {
            return;
        };
        // The project may have been removed since the turn ended.
        let Some(repo) = self.existing(project_id, "none") else {
            return;
        };
        let mark = repo.git_dir.join(MAINTAINED);
        let last = std::fs::metadata(&mark).and_then(|m| m.modified()).ok();
        // A time to come is from a clock that was wrong.
        let last = last.filter(|t| t.elapsed().is_ok());
        let age = last.and_then(|t| t.elapsed().ok());
        // It stays due. Without a time the week begins.
        let stay_due = || {
            let due = last.unwrap_or_else(|| std::time::SystemTime::now() - DAY);
            let mut file = std::fs::File::options();
            let file = file.write(true).create(true).truncate(false).open(&mark);
            let _ = file.and_then(|f| f.set_modified(due));
        };
        let overdue = age.is_some_and(|age| age > 7 * DAY);
        if age.is_some_and(|age| age < DAY) {
            return;
        }
        if busy && !overdue {
            return stay_due();
        }
        // Also if it fails: not again after every turn.
        let _ = std::fs::write(&mark, b"");
        repo.unlock();
        if let Err(e) = repo.unchain() {
            return eprintln!("checkpoint: {e:#}");
        }
        // Without `-l`, `repack` copies objects from the alternates in too.
        for args in [
            &["repack", "-a", "-d", "-q"][..],
            &["prune", "--expire=now"],
            &["pack-refs", "--all"],
        ] {
            // The last one is short, and leaves locks when it is killed.
            let last = args[0] == "pack-refs";
            let way = || !overdue && !last && locks.waiting.load(Ordering::SeqCst) > 0;
            match run_unless(repo.cmd(args), Duration::from_secs(600), &way) {
                Err(_) if way() => {
                    repo.unlock();
                    return stay_due();
                }
                Ok(out) if out.ok => {}
                Ok(out) => return eprintln!("checkpoint: git {}: {}", args[0], out.stderr.trim()),
                Err(e) => return eprintln!("checkpoint: git {}: {e:#}", args[0]),
            }
        }
    }

    /// Record the work tree as a commit under `refs/bunshn/<thread>/<turn>/<which>`. One that comes
    /// after `limit.by` has its ref all the same: without it `maintain` would drop files that the
    /// index names.
    pub fn snapshot(
        &self,
        target: &Target,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        which: &str,
        limit: Limit,
    ) -> Result<String> {
        let done = self.record(target, thread_id, turn_id, which, limit);
        if !limit.late.is_zero() && Instant::now() >= limit.end() && done.is_err() {
            let locks = self.locks_of(&target.project_id);
            let mut gave_up = locks.gave_up.lock().unwrap_or_else(|p| p.into_inner());
            gave_up.insert(target.path.clone(), Instant::now());
        }
        done
    }

    fn record(
        &self,
        target: &Target,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        which: &str,
        limit: Limit,
    ) -> Result<String> {
        let locks = self.locks_of(&target.project_id);
        let mut shared = locks.shared(limit.by)?;
        if !self.is_ready(target) {
            drop(shared);
            let alone = locks.alone_by(limit.by)?;
            self.repo(target)?;
            drop(alone);
            shared = locks.shared(limit.by)?;
        }
        // The thread's index is one snapshot's at a time. Only a late one keeps it for long.
        let index = locks.index(&target.thread_id);
        let _mine = lock_by(limit.by, || index.try_lock())?;
        let _shared = shared;
        let limited = |repo: Repo| Repo {
            limit: Some((limit, locks.clone())),
            ..repo
        };
        let repo = limited(self.repo(target)?);
        let mut message = format!("bunshn {} {} {which}", thread_id.0, turn_id.0);
        let folders = (0..target.folders.len())
            .map(|n| self.folder_repo(target, n).map(limited))
            .collect::<Result<Vec<_>>>()?;
        // All at once: each has an index and refs of its own, and the turn waits for them.
        let (tree, taken) = std::thread::scope(|s| {
            let message = &message;
            let start = |(n, repo): (usize, Repo)| {
                let reference = format!("refs/bunshn/{}/{}/{which}-{n}", thread_id.0, turn_id.0);
                s.spawn(move || {
                    let (tree, unread) = repo.write_tree(true)?;
                    let commit = repo.commit(&tree, &format!("{message}{}", unread.lines()))?;
                    repo.ok(&["update-ref", &reference, &commit])?;
                    anyhow::Ok(commit)
                })
            };
            let running: Vec<_> = folders.into_iter().enumerate().map(start).collect();
            let tree = repo.write_tree(true);
            let taken: Vec<_> = running.into_iter().map(|r| r.join()).collect();
            (tree, taken)
        });
        let (tree, unread) = tree?;
        message += &unread.lines();
        for (folder, taken) in target.folders.iter().zip(taken) {
            // One that fails must not cost the others their snapshot.
            match taken.unwrap_or_else(|_| Err(anyhow::anyhow!("the snapshot panicked"))) {
                Ok(commit) => message += &format!("\n{FOLDER}{commit} {folder}"),
                // A rewind would pass over what the turn did there.
                Err(e) if e.is::<TimedOut>() => return Err(e),
                Err(e) => eprintln!("checkpoint: {folder}: {e:#}"),
            }
        }
        let commit = repo.commit(&tree, &message)?;
        let reference = format!("refs/bunshn/{}/{}/{which}", thread_id.0, turn_id.0);
        repo.ok(&["update-ref", &reference, &commit])?;
        Ok(commit)
    }

    /// Structured diff from the first of the snapshots `from` to `to`. A folder that joined the
    /// project later starts at the first snapshot that has it; its files have full paths.
    pub fn diff(&self, target: &Target, from: &[String], to: &str) -> Result<Vec<FileDiff>> {
        let repo = self.repo(target)?;
        let first = from.first().context("no snapshot")?;
        let mut budget = MAX_TOTAL_BYTES;
        let mut files = Self::diff_read(&repo, first, to, &mut budget)?;
        let mut folders: Vec<_> = repo.folders_of(to)?.into_iter().collect();
        folders.sort();
        for (folder, to) in folders {
            let Some(from) = Self::first_with(&repo, from, &folder)? else {
                continue;
            };
            let full = |p: String| format!("{}/{p}", crate::files::slashed(&folder));
            let more = Self::diff_read(&repo, &from, &to, &mut budget)?;
            files.extend(more.into_iter().map(|f| FileDiff {
                path: full(f.path),
                old_path: f.old_path.map(full),
                ..f
            }));
        }
        Ok(files)
    }

    /// How many files, added and removed lines [`Self::diff`] would show, without making it.
    fn count(
        &self,
        target: &Target,
        from: &str,
        to: &str,
        limit: Limit,
    ) -> Result<(u32, u32, u32)> {
        let mut repo = self.repo(target)?;
        repo.limit = Some((limit, self.locks_of(&target.project_id)));
        let mut pairs = vec![(from.to_owned(), to.to_owned())];
        for (folder, to) in repo.folders_of(to)? {
            pairs.extend(Self::first_with(&repo, &[from.to_owned()], &folder)?.map(|f| (f, to)));
        }
        let mut all = (0, 0, 0);
        for (from, to) in pairs {
            // As in [`Self::diff_read`].
            let (before, after) = (repo.unread_in(&[&from])?.0, repo.unread_in(&[&to])?.0);
            let mut unseen = std::collections::HashSet::new();
            let mut renames = "-M";
            if !before.0.is_empty() || !after.0.is_empty() {
                renames = "--no-renames";
                let args = ["diff", renames, "--name-status", "-z", &from, &to];
                let out = repo.git(&args, None)?;
                if !out.ok {
                    bail!("git diff: {}", out.stderr.trim());
                }
                let mut parts = out.stdout.split(|b| *b == 0);
                while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
                    let name = String::from_utf8_lossy(path);
                    if (status == b"A" && before.covers(&name))
                        || (status == b"D" && after.covers(&name))
                    {
                        unseen.insert(path.to_vec());
                    }
                }
            }
            let args = [
                "diff",
                renames,
                "--numstat",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
            ];
            let out = repo.git(&[&args[..], &[&from, &to]].concat(), None)?;
            if !out.ok {
                bail!("git diff: {}", out.stderr.trim());
            }
            // `added TAB removed TAB path`; of a renamed file the path is empty, and its two names
            // follow. A binary file has `-` for its numbers.
            let mut parts = out.stdout.split(|b| *b == 0);
            while let Some(entry) = parts.next().filter(|e| !e.is_empty()) {
                let mut fields = entry.splitn(3, |b| *b == b'\t');
                let mut number = || {
                    let text = std::str::from_utf8(fields.next().unwrap_or_default());
                    text.unwrap_or_default().parse().unwrap_or(0)
                };
                let (added, removed): (u32, u32) = (number(), number());
                match fields.next() {
                    Some(path) if unseen.contains(path) => continue,
                    Some(path) if !path.is_empty() => {}
                    _ => drop(parts.nth(1)),
                }
                all = (all.0 + 1, all.1 + added, all.2 + removed);
            }
        }
        Ok(all)
    }

    /// The first snapshot of `folder` among those that belong to `commits`.
    fn first_with(repo: &Repo, commits: &[String], folder: &str) -> Result<Option<String>> {
        for c in commits {
            if let Some(found) = repo.folders_of(c)?.remove(folder) {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// [`Self::diff_trees`] without what only seems added or deleted, as one of the two could not
    /// read it.
    fn diff_read(repo: &Repo, from: &str, to: &str, budget: &mut usize) -> Result<Vec<FileDiff>> {
        let (before, after) = (repo.unread_in(&[from])?.0, repo.unread_in(&[to])?.0);
        // A rename would hide which of its two files was not read.
        let all = before.0.is_empty() && after.0.is_empty();
        let renames = if all { "-M" } else { "--no-renames" };
        let mut files = Self::diff_trees(repo, from, to, renames, budget)?;
        files.retain(|f| match f.status {
            FileStatus::Added => !before.covers(&f.path),
            FileStatus::Deleted => !after.covers(&f.path),
            _ => true,
        });
        Ok(files)
    }

    fn diff_trees(
        repo: &Repo,
        from: &str,
        to: &str,
        renames: &str,
        budget: &mut usize,
    ) -> Result<Vec<FileDiff>> {
        let names = repo.git(&["diff", renames, "--name-status", "-z", from, to], None)?;
        if !names.ok {
            bail!("git diff: {}", names.stderr.trim());
        }
        let patch = repo.git(
            &[
                "diff",
                renames,
                "-U3",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                from,
                to,
            ],
            None,
        )?;
        if !patch.ok {
            bail!("git diff: {}", patch.stderr.trim());
        }
        Ok(parse_diff(
            &names.stdout,
            &String::from_utf8_lossy(&patch.stdout),
            budget,
        ))
    }

    /// Restore `path` to its state in the first of the snapshots `from` ([`Self::diff`]); delete it if it did not exist there. What is
    /// discarded is kept, see `Repo::keep`.
    pub fn revert_file(
        &self,
        target: &Target,
        thread_id: &ThreadId,
        from: &[String],
        path: &str,
    ) -> Result<()> {
        let folder = target.folder_of(path);
        let path = clean_path(folder.as_ref().map_or(path, |(_, rel)| rel))?;
        let locks = self.locks_of(&target.project_id);
        let _guard = locks.alone();
        let first = from.first().context("no snapshot")?;
        let (n, repo, commit) = match folder {
            None => (0, self.repo(target)?, first.clone()),
            Some((n, _)) => {
                let repo = self.folder_repo(target, n)?;
                let commit = Self::first_with(&repo, from, &target.folders[n])?;
                (n + 1, repo, commit.context("no snapshot of this folder")?)
            }
        };
        // Not `cat-file -e`: that also fails when the commit cannot be read. Under another case,
        // where that is the same file, it was there too: it is not deleted then.
        let then = repo.name_in(&commit, &path)?;
        let was = then.is_some();
        let path = then.unwrap_or(path);
        let (unread, noted) = repo.unread_in(&[&commit])?;
        readable(&unread, &path)?;
        if !was && !noted {
            bail!(
                "the checkpoint does not note which files it left out, so {path} may have been \
                 there and is not deleted"
            );
        }
        if !was
            && (was_ignored(&unread.ignored().collect(), &path)
                || !repo
                    .ignored_in(&commit, &[path.clone().into_bytes()])?
                    .is_empty())
        {
            bail!("{path} was ignored then, so it may have been there and is not deleted");
        }
        if !was
            && !repo
                .not_ours(&commit, &[path.clone().into_bytes()])?
                .is_empty()
        {
            bail!("{path} may have been there under another name, so it is not deleted");
        }
        if was && in_the_way(&repo.work_tree, &path, &Default::default()) {
            bail!("something else is where {path} was, so nothing is restored over it");
        }
        not_through_link(&repo.work_tree, &path)?;
        let (now, unread) = repo.keep(thread_id, n)?;
        readable(&unread, &path)?;
        // What is there may differ in case: a revert of the one file may write over it.
        if repo.unkept(&now, &path, |_| true)? {
            bail!("{path} is not in a checkpoint as it is now, so it is left as it is");
        }
        if !was {
            remove_file(&repo.work_tree, &path)?;
        } else {
            repo.ok(&["checkout", &commit, "--", &path])?;
            // Done by now: a name too many in the index is no reason to say it failed.
            if let Err(e) = repo.forget_other_names(&[path.into_bytes()]) {
                eprintln!("checkpoint: {e:#}");
            }
        }
        Ok(())
    }

    /// Undo `hunk` of the diff from the first of the snapshots `from` to `to`, keeping what changed
    /// in the file since. Refused where both touch the same lines. `path` and `old_path` as in
    /// [`Self::diff`]. What is discarded is kept, see `Repo::keep`.
    #[allow(clippy::too_many_arguments)]
    pub fn revert_hunk(
        &self,
        target: &Target,
        thread_id: &ThreadId,
        from: &[String],
        to: &str,
        path: &str,
        old_path: &str,
        hunk: &Hunk,
    ) -> Result<()> {
        let folder = target.folder_of(path);
        let inside = |path: &str| {
            let of = target.folder_of(path);
            if of.as_ref().map(|(n, _)| *n) != folder.as_ref().map(|(n, _)| *n) {
                bail!("{path} is in another folder");
            }
            clean_path(of.as_ref().map_or(path, |(_, rel)| rel))
        };
        let (rel, old_rel) = (inside(path)?, inside(old_path)?);
        let locks = self.locks_of(&target.project_id);
        let _guard = locks.alone();
        let first = from.first().context("no snapshot")?;
        let (n, repo, from, to) = match &folder {
            None => (0, self.repo(target)?, first.clone(), to.to_owned()),
            Some((n, _)) => {
                let name = &target.folders[*n];
                let repo = self.folder_repo(target, *n)?;
                let from = Self::first_with(&repo, from, name)?;
                let to = repo.folders_of(to)?.remove(name);
                let (from, to) = from.zip(to).context("no snapshot of this folder")?;
                (n + 1, repo, from, to)
            }
        };
        let at = |commit: &str, path: &str| -> Result<Option<Vec<u8>>> {
            let tree = ["ls-tree", "--full-tree", "--name-only", commit, "--", path];
            if repo.ok(&tree)?.is_empty() {
                return Ok(None);
            }
            let blob = format!("{commit}:{path}");
            review::whole(repo.git(&["cat-file", "blob", &blob], None)?).map(Some)
        };
        let (unread, noted) = repo.unread_in(&[&from, &to])?;
        readable(&unread, &rel)?;
        readable(&unread, &old_rel)?;
        let (old, new) = (at(&from, &old_rel)?, at(&to, &rel)?);
        let now = review::read(&repo.work_tree, &rel)?;
        if now.is_some() != new.is_some() {
            bail!("the file was added or deleted again since; revert the whole file instead");
        }
        let text = review::undo(
            now.as_deref().unwrap_or_default(),
            old.as_deref().unwrap_or_default(),
            new.as_deref().unwrap_or_default(),
            hunk,
        )?;
        if old.is_none()
            && !repo
                .not_ours(&from, &[rel.clone().into_bytes()])?
                .is_empty()
        {
            bail!("{rel} may have been there under another name, so it is not deleted");
        }
        if old.is_none() && !noted {
            bail!("the checkpoint may have missed {rel}, so it is not deleted");
        }
        if old.is_none()
            && (was_ignored(&unread.ignored().collect(), &rel)
                || !repo
                    .ignored_in(&from, &[rel.clone().into_bytes()])?
                    .is_empty())
        {
            bail!("{rel} was ignored then, so it may have been there and is not deleted");
        }
        readable(&repo.keep(thread_id, n)?.1, &rel)?;
        match now {
            Some(now) => review::write(&repo.work_tree, &rel, &now, &text, old.is_none()),
            // A deleted file is one hunk. This way it comes back with its mode.
            None if in_the_way(&repo.work_tree, &rel, &Default::default()) => {
                bail!("something else is where {rel} was, so nothing is restored over it")
            }
            None => repo.ok(&["checkout", &from, "--", &rel]).map(drop),
        }
    }

    /// Keep the thread's work tree as it is, about to be changed, see `Repo::keep`.
    pub fn keep(&self, target: &Target, thread_id: &ThreadId) -> Result<()> {
        let locks = self.locks_of(&target.project_id);
        let _guard = locks.alone();
        self.repo(target)?.keep(thread_id, 0).map(drop)
    }

    /// [`Self::keep`], and `paths` for certain, also those that git ignores: an error if one of
    /// them could not be read. The work tree may be another than the thread's own.
    pub fn keep_these(
        &self,
        target: &Target,
        thread_id: &ThreadId,
        paths: &[String],
    ) -> Result<()> {
        let locks = self.locks_of(&target.project_id);
        let _guard = locks.alone();
        let repo = self.repo(target)?;
        repo.write_tree(false)?;
        if !paths.is_empty() {
            let args = ["add", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"];
            let names: String = paths.iter().map(|p| format!("{p}\0")).collect();
            let added = repo.git(&args, Some(names.as_bytes()))?;
            if !added.ok {
                bail!("git add: {}", added.stderr.trim());
            }
        }
        repo.keep(thread_id, 0).map(drop)
    }

    /// The files that changed between each two snapshots (before, after) of the project, in the
    /// same order. Not those of its other folders.
    pub fn changed_between(
        &self,
        project_id: &str,
        pairs: &[(&str, &str)],
    ) -> Result<Vec<Vec<String>>> {
        let mut all = vec![Vec::new(); pairs.len()];
        let Some(repo) = self.existing(project_id, "none") else {
            return Ok(all);
        };
        let ask: String = (pairs.iter())
            .map(|(before, after)| format!("{after} {before}\n"))
            .collect();
        let args = [
            "diff-tree",
            "--stdin",
            "-r",
            "-z",
            "--no-renames",
            "--name-only",
        ];
        let out = repo.git(&args, Some(ask.as_bytes()))?;
        if !out.ok {
            bail!("git diff-tree: {}", out.stderr.trim());
        }
        // The files of a pair come after its `after`.
        let mut of = None;
        for name in crate::git::paths(&out.stdout) {
            match pairs.iter().position(|(_, after)| *after == name) {
                Some(n) => of = Some(n),
                None => {
                    if let Some(n) = of {
                        all[n].push(name);
                    }
                }
            }
        }
        Ok(all)
    }

    /// Restore to `commit` the files the thread's `turns` (before, after; no after = up to now)
    /// changed: they are restored or deleted. Other files, changed by the user or by other
    /// threads in the same checkout, and ignored files are not touched. Refused, with nothing
    /// changed, if a turn in `beside` changed one of them too: snapshots do not tell whose work a
    /// file holds. The state being discarded is kept, see `Repo::keep`. In a folder that joined the
    /// project later, back to the first of `turns` that has it.
    ///
    /// What one of these snapshots, or the one of now, could not read is left as it is, and by a
    /// snapshot from before that was noted nothing is deleted. Returns a note that names those
    /// files, for the user.
    pub fn rewind(
        &self,
        target: &Target,
        thread_id: &ThreadId,
        commit: &str,
        turns: &[(String, Option<String>)],
        beside: &[Beside],
    ) -> Result<Option<String>> {
        let locks = self.locks_of(&target.project_id);
        let _guard = locks.alone();
        let repo = self.repo(target)?;
        // All are kept before any is changed.
        let mut all = Vec::new();
        for (n, folder) in target.folders.iter().enumerate() {
            let mut mine = Vec::new();
            for (before, after) in turns {
                let Some(before) = repo.folders_of(before)?.remove(folder) else {
                    continue;
                };
                let after = match after {
                    None => None,
                    Some(after) => match repo.folders_of(after)?.remove(folder) {
                        None => continue,
                        found => found,
                    },
                };
                mine.push((before, after));
            }
            if let Some((commit, _)) = mine.first().cloned() {
                let mut others = Vec::new();
                for b in beside {
                    let Some(before) = repo.folders_of(&b.before)?.remove(folder) else {
                        continue;
                    };
                    let after = match &b.after {
                        None => None,
                        Some(after) => repo.folders_of(after)?.remove(folder),
                    };
                    others.push((b.who.as_str(), before, after));
                }
                let repo = self.folder_repo(target, n)?;
                let now = repo.keep(thread_id, n + 1)?;
                let mut undoing = Self::undoing(repo, now, commit, &mine, &others)?;
                undoing.prefix = format!("{}/", crate::files::slashed(folder));
                all.push(undoing);
            }
        }
        let others: Vec<_> = (beside.iter().filter(|b| b.same_tree))
            .map(|b| (b.who.as_str(), b.before.clone(), b.after.clone()))
            .collect();
        let now = repo.keep(thread_id, 0)?;
        all.push(Self::undoing(repo, now, commit.to_owned(), turns, &others)?);
        let busy: Vec<_> = (all.iter())
            .flat_map(|u| {
                let paths = u.restore.iter().chain(&u.delete);
                let paths = paths.map(|p| String::from_utf8_lossy(p));
                let busy = paths.filter(|p| held_open(&u.repo.work_tree.join(&**p)));
                busy.map(|p| format!("{}{p}", u.prefix))
            })
            .collect();
        if let Some(first) = busy.first() {
            let more = match busy.len() - 1 {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            bail!(
                "{first}{more} is open in another program, so nothing was rewound. Close it there \
                 and rewind again"
            );
        }
        let (failed, spared) = Self::undo(&all);
        let full = |of: fn(&Undoing) -> Vec<&String>| -> Vec<String> {
            let each = all.iter();
            each.flat_map(|u| of(u).into_iter().map(|p| format!("{}{p}", u.prefix)))
                .collect()
        };
        let named = |why: &str, paths: Vec<String>| {
            let more = match paths.len().saturating_sub(20) {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            let names: Vec<_> = paths.iter().take(20).map(String::as_str).collect();
            (!paths.is_empty()).then(|| format!("{why}: {}{more}.", names.join(", ")))
        };
        let notes = [
            named(
                "Rewind left these files as they are, because a checkpoint could not read them or does \
                 not hold them as they are now",
                full(|u| u.unread.iter().collect()),
            ),
            named(
                "Rewind did not delete these files: the checkpoint does not note which files it \
                 left out, so they may have been there",
                full(|u| u.kept.iter().collect()),
            ),
            named(
                "Rewind did not go through these links to other folders, so what is behind them \
                 is as it was",
                full(|u| u.links.iter().collect()),
            ),
            named(
                "Rewind could not change these files, which may be open in another program",
                failed,
            ),
            named(
                "Rewind deleted nothing, as not every file could be brought back and these may \
                 be the only copy",
                spared,
            ),
        ];
        let notes: Vec<_> = notes.into_iter().flatten().collect();
        Ok((!notes.is_empty()).then(|| notes.join("\n")))
    }

    /// What to do to undo `turns`. An error if that would also undo what `others` (who,
    /// before, after) did, or reach into another folder.
    fn undoing(
        repo: Repo,
        (now_tree, mut unread): (String, Unread),
        commit: String,
        turns: &[(String, Option<String>)],
        others: &[(&str, String, Option<String>)],
    ) -> Result<Undoing> {
        let name_status = |from: &str, to: &str| -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
            let diff = repo.git(
                &[
                    "diff-tree",
                    "-r",
                    "-z",
                    "--no-renames",
                    "--name-status",
                    from,
                    to,
                ],
                None,
            )?;
            if !diff.ok {
                bail!("git diff-tree: {}", diff.stderr.trim());
            }
            let mut tokens = diff.stdout.split(|b| *b == 0).filter(|t| !t.is_empty());
            let mut out = Vec::new();
            while let (Some(status), Some(path)) = (tokens.next(), tokens.next()) {
                out.push((status.to_vec(), path.to_vec()));
            }
            Ok(out)
        };
        let now_tree = now_tree.as_str();
        let (then, noted) = repo.unread_in(&[&commit])?;
        let theirs = others.iter().map(|(_, b, a)| (b, a));
        let all = turns.iter().map(|(b, a)| (b, a)).chain(theirs);
        let taken = all.flat_map(|(b, a)| [Some(b), a.as_ref()]);
        let taken: Vec<_> = taken.flatten().map(String::as_str).collect();
        let (seen, _) = repo.unread_in(&taken)?;
        let ignored: HashSet<_> = then.ignored().chain(seen.ignored()).collect();
        unread.0.extend(seen.0);
        unread.0.extend(then.0.iter().cloned());
        let mut blocked = false;
        let mut mine = std::collections::HashSet::new();
        for (before, after) in turns {
            let after = after.as_deref().unwrap_or(now_tree);
            mine.extend(name_status(before, after)?.into_iter().map(|(_, p)| p));
        }
        let (mut restore, mut delete) = (Vec::new(), Vec::new());
        // To be restored, and not in the snapshot of now.
        let mut absent = std::collections::HashSet::new();
        let mut left = Vec::new();
        for (status, path) in name_status(now_tree, &commit)? {
            // Also one that no turn seems to have changed: the user is told.
            let name = String::from_utf8_lossy(&path);
            if unread.covers(&name) {
                // Not where it was unread then: there is nothing to bring back.
                blocked |= !status.starts_with(b"D") && mine.contains(&path) && !then.covers(&name);
                left.push(name.into_owned());
                continue;
            }
            if !mine.contains(&path) {
                continue;
            }
            // The diff runs now -> target, so `D` means "exists now, not then".
            if status.starts_with(b"D") {
                delete.push(path);
            } else {
                if status.starts_with(b"A") {
                    absent.insert(path.clone());
                }
                restore.push(path);
            }
        }
        // Git on Windows takes a junction for a folder, and lists what is behind it.
        let mut links = BTreeSet::new();
        delete.retain(|p| {
            let link = link_above(&repo.work_tree, &String::from_utf8_lossy(p));
            link.map(|l| links.insert(l)).is_none()
        });
        // A file that was ignored then, such as a `.env`, was there without being in the snapshot.
        if !delete.is_empty() {
            let by_rules = repo.ignored_in(&commit, &delete)?;
            let others = repo.not_ours(&commit, &delete)?;
            delete.retain(|p| {
                let name = String::from_utf8_lossy(p);
                let keep =
                    by_rules.contains(p) || others.contains(p) || was_ignored(&ignored, &name);
                if keep {
                    left.push(name.into_owned());
                }
                !keep
            });
        }
        let mut kept = Vec::new();
        if !noted {
            let names = delete.drain(..);
            kept.extend(names.map(|p| String::from_utf8_lossy(&p).into_owned()));
        }
        let gone = delete
            .iter()
            .map(|p| String::from_utf8_lossy(p).into_owned());
        let gone: std::collections::HashSet<_> = gone.collect();
        let mut back = Vec::new();
        for path in restore {
            let name = String::from_utf8_lossy(&path).into_owned();
            // Before `unkept`, which would look through the link. One that is deleted here makes
            // way: git replaces it.
            let link = link_above(&repo.work_tree, &name);
            if let Some(link) = link.as_ref().filter(|l| !gone.contains(*l)) {
                links.insert(link.clone());
                blocked = true;
                continue;
            }
            if in_the_way(&repo.work_tree, &name, &gone) {
                // A repository further down is a link in the snapshot: it has no old text.
                let args = ["ls-tree", "--full-tree", "--format=%(objecttype)"];
                let of = [&args[..], &[&commit, "--", &name]].concat();
                blocked |= repo.ok(&of)? != "commit";
                left.push(name);
                continue;
            }
            if link.is_none()
                && absent.contains(&path)
                && repo.unkept(now_tree, &name, |n| gone.contains(n))?
            {
                left.push(name);
                blocked = true;
            } else {
                back.push(path);
            }
        }
        let restore = back;
        for (who, before, after) in others {
            let after = after.as_deref().unwrap_or(now_tree);
            let theirs = name_status(before, after)?.into_iter().map(|(_, p)| p);
            let name = |p: &[u8]| fold(&String::from_utf8_lossy(p));
            let theirs: HashSet<_> = theirs.map(|p| name(&p)).collect();
            let mut both = restore.iter().chain(&delete);
            let mut both = both.by_ref().filter(|p| theirs.contains(&name(p)));
            if let Some(first) = both.next() {
                let more = match both.count() {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                bail!(
                    "{who} worked here too since then, and {}{more} may hold its changes; \
                     nothing was rewound. Revert files one by one instead",
                    String::from_utf8_lossy(first)
                );
            }
        }
        Ok(Undoing {
            unread: left,
            kept,
            links,
            prefix: String::new(),
            blocked,
            repo,
            commit,
            restore,
            delete,
        })
    }

    /// Does what it can. Returns the files it could not restore or delete, and those it did not
    /// delete because not all could be restored.
    fn undo(all: &[Undoing]) -> (Vec<String>, Vec<String>) {
        let (mut failed, mut spared) = (Vec::new(), Vec::new());
        let mut blocked = all.iter().any(|u| u.blocked);
        let named = |u: &Undoing, paths: Vec<String>| -> Vec<String> {
            paths.iter().map(|p| format!("{}{p}", u.prefix)).collect()
        };
        // First, everywhere, what removes nothing. Restoring over a folder, or where one has to
        // be, deletes what is there.
        let split = |u: &Undoing| -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
            let nothing = HashSet::new();
            let over = |p: &Vec<u8>| {
                let name = String::from_utf8_lossy(p);
                in_the_way(&u.repo.work_tree, &name, &nothing)
            };
            u.restore.iter().cloned().partition(|p| !over(p))
        };
        let split: Vec<_> = all.iter().map(split).collect();
        for (u, (plain, _)) in all.iter().zip(&split) {
            let mut not = Vec::new();
            u.repo.restore(&u.commit, plain, &mut not);
            blocked |= !not.is_empty();
            failed.extend(named(u, not));
        }
        for (u, (_, over)) in all.iter().zip(&split) {
            let mut not = Vec::new();
            if blocked {
                let names = over.iter().map(|p| String::from_utf8_lossy(p).into_owned());
                not.extend(names);
            } else {
                u.repo.restore(&u.commit, over, &mut not);
                blocked |= !not.is_empty();
            }
            failed.extend(named(u, not));
        }
        for u in all {
            let root = &u.repo.work_tree;
            let (mut not, mut kept) = (Vec::new(), Vec::new());
            for path in &u.delete {
                let path = String::from_utf8_lossy(path);
                // A file that a folder has just been restored over is gone.
                let at = std::fs::symlink_metadata(root.join(&*path));
                if at.is_ok_and(|m| m.is_dir()) {
                    continue;
                }
                // Nor is one that was just restored under a name in another case.
                let mut back = u.restore.iter().map(|p| String::from_utf8_lossy(p));
                if back.any(|p| same_file(root, &p, &path)) {
                    continue;
                }
                if blocked && std::fs::symlink_metadata(root.join(&*path)).is_err() {
                    // Gone with a folder that a failed restore had begun to replace.
                    not.push(path.into_owned());
                } else if blocked {
                    kept.push(path.into_owned());
                } else if let Err(e) = remove_file(root, &path) {
                    eprintln!("checkpoint: {e:#}");
                    not.push(path.into_owned());
                }
            }
            failed.extend(named(u, not));
            spared.extend(named(u, kept));
            if let Err(e) = u.repo.forget_other_names(&u.restore) {
                eprintln!("checkpoint: {e:#}");
            }
        }
        (failed, spared)
    }
}

/// Whether a program has `path` open in a way that lets nobody replace or delete it.
#[cfg(windows)]
fn held_open(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const SHARING_VIOLATION: i32 = 32;
    /// A link itself, not what it leads to; and a folder can be opened.
    const AS_IT_IS: u32 = 0x0020_0000 | 0x0200_0000;
    let mut open = std::fs::File::options();
    open.access_mode(DELETE).custom_flags(AS_IT_IS);
    open.open(path)
        .is_err_and(|e| e.raw_os_error() == Some(SHARING_VIOLATION))
}

/// Elsewhere an open file can be replaced.
#[cfg(not(windows))]
fn held_open(_: &Path) -> bool {
    false
}

/// Whether two names that differ in case only are one file here.
fn same_file(root: &Path, a: &str, b: &str) -> bool {
    let real = |p: &str| std::fs::canonicalize(root.join(p)).ok();
    a.to_lowercase() == b.to_lowercase() && real(a).is_some_and(|r| Some(r) == real(b))
}

/// Whether restoring the file `path` would remove a file that is not in `gone` anyway: one in a
/// folder at its place, or one where a folder of it has to be. Git does that without asking, also
/// to files that no snapshot holds.
fn in_the_way(root: &Path, path: &str, gone: &HashSet<String>) -> bool {
    let kind = |p: &str| std::fs::symlink_metadata(root.join(p)).map(|m| m.file_type());
    let mut above = path.match_indices('/').map(|(at, _)| &path[..at]);
    if above.any(|a| !gone.contains(a) && kind(a).is_ok_and(|t| !t.is_dir())) {
        return true;
    }
    // Git takes a junction for the folder it leads to, and empties that.
    if cfg!(windows) && kind(path).is_ok_and(|t| t.is_symlink()) && root.join(path).is_dir() {
        return true;
    }
    let mut folders = Vec::new();
    if kind(path).is_ok_and(|t| t.is_dir()) {
        folders.push(path.to_owned());
    }
    while let Some(folder) = folders.pop() {
        // One that cannot be looked into may hold anything.
        let Ok(entries) = std::fs::read_dir(root.join(&folder)) else {
            return true;
        };
        for entry in entries {
            let Ok((entry, kind)) = entry.and_then(|e| Ok((e.file_name(), e.file_type()?))) else {
                return true;
            };
            let name = format!("{folder}/{}", entry.to_string_lossy());
            if kind.is_dir() {
                folders.push(name);
            } else if !gone.contains(&name) {
                return true;
            }
        }
    }
    false
}

/// An error if a snapshot could not read `path`.
fn readable(unread: &Unread, path: &str) -> Result<()> {
    if unread.covers(path) {
        bail!("{path} could not be read for a checkpoint, so it is left as it is");
    }
    Ok(())
}

/// The outermost link below `root` that `rel` is behind.
fn link_above(root: &Path, rel: &str) -> Option<String> {
    let is_link = |p: &str| std::fs::symlink_metadata(root.join(p)).is_ok_and(|m| m.is_symlink());
    let mut above = rel.match_indices('/').map(|(at, _)| &rel[..at]);
    above.find(|a| is_link(a)).map(str::to_owned)
}

/// An error if `rel` is behind a link below `root`: it is a file of another folder then. Git goes
/// through a junction on Windows, and so would a delete.
pub(crate) fn not_through_link(root: &Path, rel: &str) -> Result<()> {
    let is_link = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink());
    let above = Path::new(rel).ancestors().skip(1);
    let mut above = above.filter(|a| !a.as_os_str().is_empty());
    if let Some(link) = above.find(|a| is_link(&root.join(a))) {
        bail!(
            "{} is a link to another folder now, so {rel} is left as it is",
            link.display()
        );
    }
    Ok(())
}

/// Delete a project file and any directories it leaves empty (never the project root).
pub(crate) fn remove_file(root: &Path, rel: &str) -> Result<()> {
    not_through_link(root, rel)?;
    let full = root.join(rel);
    let removed = std::fs::remove_file(&full).or_else(|e| {
        // Windows removes a link to a folder as a folder: the link only, not what it leads to.
        match std::fs::symlink_metadata(&full) {
            Ok(m) if cfg!(windows) && m.is_symlink() => std::fs::remove_dir(&full),
            _ => Err(e),
        }
    });
    match removed {
        Ok(()) => {}
        // The second: a file stands where its folder was.
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(());
        }
        Err(e) => return Err(e).with_context(|| format!("deleting {rel}")),
    }
    let mut dir = full.parent();
    while let Some(d) = dir {
        if d == root || std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
    Ok(())
}

/// Combine `git diff --name-status -z` with the unified patch of the same range (same order).
pub(crate) fn parse_diff(name_status: &[u8], patch: &str, budget: &mut usize) -> Vec<FileDiff> {
    let mut files = Vec::new();
    let mut tokens = name_status
        .split(|b| *b == 0)
        .filter(|t| !t.is_empty())
        .map(|t| String::from_utf8_lossy(t).into_owned());
    while let Some(status) = tokens.next() {
        let (status, old_path, path) = match status.as_bytes()[0] {
            b'R' | b'C' => {
                let (Some(old), Some(new)) = (tokens.next(), tokens.next()) else {
                    break;
                };
                (FileStatus::Renamed, Some(old), new)
            }
            c => {
                let Some(path) = tokens.next() else { break };
                let status = match c {
                    b'A' => FileStatus::Added,
                    b'D' => FileStatus::Deleted,
                    _ => FileStatus::Modified,
                };
                (status, None, path)
            }
        };
        files.push(FileDiff {
            path,
            old_path,
            status,
            additions: 0,
            deletions: 0,
            binary: false,
            truncated: false,
            hunks: Vec::new(),
        });
    }

    let sections = split_sections(patch);
    if sections.len() != files.len() {
        eprintln!(
            "checkpoint: {} files but {} patch sections; dropping hunks",
            files.len(),
            sections.len()
        );
        return files;
    }
    for (file, section) in files.iter_mut().zip(sections) {
        fill_file(file, section, budget);
    }
    files
}

/// The patch split at its `diff --git` lines (a content line always starts with ` `, `+`, `-`).
fn split_sections(patch: &str) -> Vec<Vec<&str>> {
    let mut sections: Vec<Vec<&str>> = Vec::new();
    for line in patch.split('\n') {
        if line.starts_with("diff --git ") {
            sections.push(Vec::new());
        } else if let Some(s) = sections.last_mut() {
            s.push(line);
        }
    }
    sections
}

fn fill_file(file: &mut FileDiff, lines: Vec<&str>, budget: &mut usize) {
    let mut kept = 0;
    let (mut old_no, mut new_no) = (0u32, 0u32);
    let mut in_hunk = false;
    for raw in lines {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix("@@ ") {
            let (old_start, new_start) = parse_hunk_header(rest);
            (old_no, new_no) = (old_start, new_start);
            in_hunk = true;
            if !file.truncated {
                file.hunks.push(Hunk {
                    header: line.to_owned(),
                    old_start,
                    new_start,
                    lines: Vec::new(),
                });
            }
            continue;
        }
        if !in_hunk {
            if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                file.binary = true;
            }
            continue;
        }
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (DiffLineKind::Add, &line[1..]),
            Some(b'-') => (DiffLineKind::Del, &line[1..]),
            Some(b' ') => (DiffLineKind::Context, &line[1..]),
            // "\ No newline at end of file" and the empty tail after the last newline.
            _ => continue,
        };
        let (old_line, new_line) = match kind {
            DiffLineKind::Add => (None, Some(new_no)),
            DiffLineKind::Del => (Some(old_no), None),
            DiffLineKind::Context => (Some(old_no), Some(new_no)),
        };
        match kind {
            DiffLineKind::Add => {
                file.additions += 1;
                new_no += 1;
            }
            DiffLineKind::Del => {
                file.deletions += 1;
                old_no += 1;
            }
            DiffLineKind::Context => {
                old_no += 1;
                new_no += 1;
            }
        }
        if file.truncated {
            continue;
        }
        let cost = text.len() + 32;
        if kept >= MAX_FILE_LINES || cost > *budget {
            file.truncated = true;
            continue;
        }
        *budget -= cost;
        kept += 1;
        if let Some(h) = file.hunks.last_mut() {
            h.lines.push(DiffLine {
                kind,
                old_line,
                new_line,
                text: text.to_owned(),
            });
        }
    }
    // Drop a trailing hunk emptied by truncation.
    while file.hunks.last().is_some_and(|h| h.lines.is_empty()) && file.truncated {
        file.hunks.pop();
    }
}

/// `-a[,b] +c[,d] @@ ...` to (a, c); a missing count is irrelevant here.
fn parse_hunk_header(rest: &str) -> (u32, u32) {
    let num = |s: &str| {
        s.trim_start_matches(['-', '+'])
            .split(',')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    let mut parts = rest.split(' ');
    let old = parts.next().map_or(0, num);
    let new = parts.next().map_or(0, num);
    (old, new)
}

// ---- store-facing operations (run on a blocking thread) ----

/// Resolve a project's snapshot target and the commits bounding `scope`.
pub struct Range {
    pub target: Target,
    /// The oldest first; see [`Checkpoints::diff`].
    pub from: Vec<String>,
    pub to: String,
}

fn range(
    store: &Mutex<Store>,
    thread_id: &ThreadId,
    scope: &DiffScope,
) -> Result<Range, ProtoError> {
    lock(store).range(thread_id, scope)
}

/// The thread's checkout, for a scope that git knows and not the checkpoints.
fn checkout(
    store: &Mutex<Store>,
    thread_id: &ThreadId,
    scope: &DiffScope,
) -> Result<Option<Target>, ProtoError> {
    if matches!(scope, DiffScope::Stash(_)) {
        return Err(bad(
            "a stash can only be looked at here; bring it back first",
        ));
    }
    if !matches!(scope, DiffScope::Uncommitted | DiffScope::Base(_)) {
        return Ok(None);
    }
    let target = lock(store).ctx(thread_id)?.target();
    if !crate::git::is_repo(&target.path) {
        return Err(bad("this project is not a git repository"));
    }
    Ok(Some(target))
}

fn refused(e: anyhow::Error) -> ProtoError {
    bad(format!("{e:#}"))
}

pub fn get_diff(
    store: &Mutex<Store>,
    cp: &Checkpoints,
    thread_id: &ThreadId,
    scope: &DiffScope,
) -> Result<Response, ProtoError> {
    if let DiffScope::Stash(id) = scope {
        return crate::branches::diff(store, thread_id, id).map(Response::Diff);
    }
    if let Some(target) = checkout(store, thread_id, scope)? {
        let files = review::diff(&target.path, scope).map_err(refused)?;
        return Ok(Response::Diff(files));
    }
    let r = range(store, thread_id, scope)?;
    let mut files = cp.diff(&r.target, &r.from, &r.to).map_err(internal)?;
    if *scope == DiffScope::Thread {
        let brought = crate::branches::brought(store, cp, thread_id, &r.target);
        let brought = brought.map_err(internal)?;
        files.retain(|f| {
            !brought.contains(&f.path) || f.old_path.as_ref().is_some_and(|p| !brought.contains(p))
        });
    }
    Ok(Response::Diff(files))
}

pub fn revert_file(
    store: &Mutex<Store>,
    cp: &Checkpoints,
    thread_id: &ThreadId,
    scope: &DiffScope,
    path: &str,
) -> Result<Response, ProtoError> {
    if let Some(target) = checkout(store, thread_id, scope)? {
        let rel = clean_path(path).map_err(|e| bad(e.to_string()))?;
        return held(store, thread_id, || {
            cp.keep(&target, thread_id).map_err(internal)?;
            review::revert_file(&target.path, scope, &rel).map_err(refused)
        })
        .and_then(|()| reverted(store, thread_id, rel));
    }
    let r = range(store, thread_id, scope)?;
    let folder = r.target.folder_of(path);
    let rel = clean_path(folder.as_ref().map_or(path, |(_, rel)| rel));
    let rel = rel.map_err(|e| bad(e.to_string()))?;
    let clean = match folder {
        None => rel,
        Some((n, _)) => format!("{}/{rel}", crate::files::slashed(&r.target.folders[n])),
    };
    held(store, thread_id, || {
        same_branch(store, thread_id, scope)?;
        cp.revert_file(&r.target, thread_id, &r.from, &clean)
            .map_err(internal)
    })?;
    reverted(store, thread_id, clean)
}

/// Do `work` on the thread's files, not under a running agent, which could be editing them.
fn held(
    store: &Mutex<Store>,
    thread_id: &ThreadId,
    work: impl FnOnce() -> Result<(), ProtoError>,
) -> Result<(), ProtoError> {
    lock(store).hold(thread_id)?;
    let done = work();
    lock(store).release(thread_id);
    done
}

/// [`Store::check_branch`] for a scope of the checkpoints. Only while the checkout is held: a
/// switch could come in between.
fn same_branch(
    store: &Mutex<Store>,
    thread_id: &ThreadId,
    scope: &DiffScope,
) -> Result<(), ProtoError> {
    let undo = match scope {
        DiffScope::Turn(id) => Undo::Only(id),
        _ => Undo::All,
    };
    check_branch(store, thread_id, undo)
}

fn check_branch(
    store: &Mutex<Store>,
    thread_id: &ThreadId,
    undo: Undo<'_>,
) -> Result<(), ProtoError> {
    let checkout = lock(store).ctx(thread_id)?.cwd;
    let now = crate::git::current_branch(Path::new(&checkout));
    lock(store).check_branch(thread_id, undo, now.as_deref())
}

fn reverted(
    store: &Mutex<Store>,
    thread_id: &ThreadId,
    path: String,
) -> Result<Response, ProtoError> {
    let event = Event::FilesReverted {
        thread_id: thread_id.clone(),
        paths: vec![path],
    };
    lock(store).emit(thread_id, None, vec![event])?;
    Ok(Response::Ok)
}

pub fn revert_hunk(
    store: &Mutex<Store>,
    cp: &Checkpoints,
    thread_id: &ThreadId,
    scope: &DiffScope,
    path: &str,
    old_path: &str,
    hunk: &Hunk,
) -> Result<Response, ProtoError> {
    if let Some(target) = checkout(store, thread_id, scope)? {
        let clean = |p| clean_path(p).map_err(|e| bad(e.to_string()));
        let (rel, old_rel) = (clean(path)?, clean(old_path)?);
        held(store, thread_id, || {
            cp.keep(&target, thread_id).map_err(internal)?;
            review::revert_hunk(&target.path, scope, &rel, &old_rel, hunk).map_err(refused)
        })?;
        return Ok(Response::Ok);
    }
    let r = range(store, thread_id, scope)?;
    held(store, thread_id, || {
        same_branch(store, thread_id, scope)?;
        cp.revert_hunk(&r.target, thread_id, &r.from, &r.to, path, old_path, hunk)
            .map_err(refused)
    })?;
    Ok(Response::Ok)
}

pub fn rewind(
    store: &Mutex<Store>,
    cp: &Checkpoints,
    thread_id: &ThreadId,
    turn_id: &TurnId,
) -> Result<Response, ProtoError> {
    held(store, thread_id, || {
        let (target, commit, turns) = lock(store).rewind_target(thread_id, turn_id)?;
        check_branch(store, thread_id, Undo::From(turn_id))?;
        let beside = lock(store).worked_beside(thread_id, turn_id)?;
        let left = cp
            .rewind(&target, thread_id, &commit, &turns, &beside)
            .map_err(refused)?;
        let mut store = lock(store);
        store.finish_rewind(thread_id, turn_id)?;
        left.map_or(Ok(()), |note| store.note(thread_id, note))
    })?;
    Ok(Response::Ok)
}

/// Snapshot the work tree as it is before the turn, whose agent starts at `by` at the latest. A
/// failure is logged and the turn runs without a checkpoint, as it does if this takes longer: the
/// agent may have changed files by then.
pub fn snapshot_before(store: &Mutex<Store>, ctx: &ThreadCtx, turn_id: &TurnId, by: Instant) {
    // It only reads: what changes in the folder meanwhile is its parent's work.
    if ctx.thread.origin == Some(bunshn_protocol::ThreadOrigin::Side) {
        return;
    }
    let cp = lock(store).checkpoints();
    let branch = crate::git::current_branch(Path::new(&ctx.cwd));
    let target = ctx.target();
    let late = cp.late(&target);
    let limit = Limit { by, late };
    match cp.snapshot(&target, &ctx.thread.id, turn_id, "before", limit) {
        Ok(_) if Instant::now() >= by => {
            eprintln!("checkpoint: before snapshot came too late; the turn has no checkpoint");
        }
        Ok(commit) => lock(store).set_turn_before(turn_id, &commit, branch.as_deref()),
        Err(e) => eprintln!("checkpoint: before snapshot failed: {e:#}"),
    }
}

/// The snapshots after the turns that the last server left open. Now, as their agents ended with
/// it: with none, a rewind would take the turn for what changed up to then.
pub fn recover(store: &Mutex<Store>) {
    let (cut_off, cp) = {
        let mut s = lock(store);
        (std::mem::take(&mut s.cut_off), s.checkpoints())
    };
    for (thread_id, turn_id) in cut_off {
        let (target, before) = {
            let s = lock(store);
            let target = s.ctx(&thread_id).ok().map(|c| c.target());
            (target, s.turn_before(&turn_id).flatten())
        };
        let Some((target, before)) = target.zip(before) else {
            continue;
        };
        match snapshot_after(&cp, &target, &thread_id, &turn_id, &before, GIT_TIMEOUT) {
            Ok((after, stats)) => {
                if let Err(e) = lock(store).set_turn_after(&thread_id, &turn_id, &after, stats) {
                    eprintln!("checkpoint: recording a cut-off turn: {}", e.message);
                }
            }
            Err(e) => eprintln!("checkpoint: after a cut-off turn: {e:#}"),
        }
    }
}

/// Snapshot the work tree as it is after the turn. Also the files changed, lines added and lines
/// removed since `before`: a turn that wrongly says it changed none would be passed over by a rewind.
fn snapshot_after(
    cp: &Checkpoints,
    target: &Target,
    thread_id: &ThreadId,
    turn_id: &TurnId,
    before: &str,
    time: Duration,
) -> Result<(String, (u32, u32, u32))> {
    let limit = Limit::within(time);
    let after = cp.snapshot(target, thread_id, turn_id, "after", limit)?;
    let stats = cp.count(target, before, &after, limit)?;
    Ok((after, stats))
}

/// Persist provider events for a thread. A `TurnCompleted` among them is held back until the
/// turn's after-snapshot is taken (off the caller's thread), so the thread stays Working until
/// the checkpoint exists, and `TurnCheckpointed` follows it in the log.
pub fn emit(
    store: &Arc<Mutex<Store>>,
    thread_id: &ThreadId,
    status: Option<ThreadStatus>,
    mut events: Vec<Event>,
) -> Result<(), ProtoError> {
    let Some(at) = events
        .iter()
        .position(|e| matches!(e, Event::TurnCompleted { .. }))
    else {
        let worked = |e: &Event| matches!(e, Event::ToolCallFinished { .. });
        let worked = events.iter().any(worked);
        lock(store).emit(thread_id, status, events)?;
        if worked {
            // It may have solved a conflict.
            crate::merge::refresh_later(store, thread_id);
        }
        return Ok(());
    };
    let tail = events.split_off(at);
    if !events.is_empty() {
        lock(store).emit(thread_id, None, events)?;
    }
    lock(store).clocks.over(thread_id);
    let (store, thread_id) = (store.clone(), thread_id.clone());
    std::thread::spawn(move || finish_turn(&store, &thread_id, status, tail));
    Ok(())
}

/// End a turn that never got going: the harness did not start, or refused the prompt.
pub fn fail_turn(store: &Arc<Mutex<Store>>, thread_id: &ThreadId, turn_id: TurnId, error: String) {
    let ended = Event::TurnCompleted {
        thread_id: thread_id.clone(),
        turn_id,
        ok: false,
        error: Some(error),
        usage: None,
    };
    if let Err(e) = emit(store, thread_id, Some(ThreadStatus::Idle), vec![ended]) {
        eprintln!("checkpoint: recording a failed turn: {}", e.message);
    }
}

fn finish_turn(
    store: &Arc<Mutex<Store>>,
    thread_id: &ThreadId,
    status: Option<ThreadStatus>,
    tail: Vec<Event>,
) {
    let Some(Event::TurnCompleted {
        turn_id, ok, usage, ..
    }) = tail.first().cloned()
    else {
        return;
    };
    let (cp, target, before) = {
        let s = lock(store);
        let info = s
            .ctx(thread_id)
            .ok()
            .map(|c| c.target())
            .zip(s.turn_before(&turn_id));
        match info {
            Some((target, before)) => (Some(s.checkpoints()), Some(target), before),
            None => (None, None, None),
        }
    };
    let mut after = None;
    let mut stats = (0, 0, 0);
    if let (Some(cp), Some(target), Some(before)) = (&cp, &target, &before) {
        match snapshot_after(cp, target, thread_id, &turn_id, before, AFTER_LIMIT) {
            Ok((commit, counted)) => {
                stats = counted;
                after = Some(commit);
            }
            Err(e) => eprintln!("checkpoint: after snapshot failed: {e:#}"),
        }
    }
    let error = tail.iter().find_map(|e| match e {
        Event::TurnCompleted { error, .. } => error.clone(),
        _ => None,
    });
    let mut s = lock(store);
    if let Err(e) = s.finish_turn(
        thread_id,
        &turn_id,
        ok,
        after.as_deref(),
        stats,
        usage.as_ref(),
        status,
        tail,
    ) {
        eprintln!("checkpoint: recording turn: {}", e.message);
    }
    // After a usage limit it may go on by itself (`Core::turn_ended`); with questions open, it is
    // not over before the user has dealt with them (`Core::declined`).
    if s.limit_stop(thread_id).is_none() && !s.asks(thread_id) {
        s.report_to_parent(thread_id, ok, error.as_deref());
    }
    drop(s);
    crate::workspace::refresh_quiet(store, thread_id);
    if let (Some(cp), Some(target)) = (&cp, &target) {
        let busy = lock(store).works_in(&target.project_id);
        cp.maintain(&target.project_id, busy);
    }
}

#[cfg(test)]
mod tests {
    use std::slice::from_ref;

    use super::*;
    use crate::temp::temp_dir as tmp;

    #[test]
    fn curl_is_not_looked_up_in_path() {
        assert!(Path::new(system_curl().unwrap().get_program()).is_absolute());
    }

    fn try_snap(cp: &Checkpoints, t: &Target, which: &str, limit: Limit) -> Result<String> {
        let turn = TurnId(which.into());
        cp.snapshot(t, &ThreadId("th".into()), &turn, which, limit)
    }

    fn snap(cp: &Checkpoints, t: &Target, which: &str) -> String {
        try_snap(cp, t, which, Limit::within(GIT_TIMEOUT)).unwrap()
    }

    /// Every new `.slow` file keeps a snapshot in the repository `shadow` busy for `secs`.
    fn slow_files(shadow: &Path, secs: u32) {
        write(shadow, "info/attributes", "*.slow filter=slow\n");
        let config = shadow.join("config");
        let had = std::fs::read_to_string(&config).unwrap();
        let slow = format!("[filter \"slow\"]\n\tclean = \"sleep {secs}; cat\"\n");
        std::fs::write(config, had + &slow).unwrap();
    }

    fn names(cp: &Checkpoints, t: &Target, commit: &str) -> Vec<String> {
        let list = cp.repo(t).unwrap();
        let list = list.ok(&["ls-tree", "-r", "--name-only", commit]).unwrap();
        list.lines().map(str::to_owned).collect()
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// A `core.hooksPath` of the user's that is relative points into the project, whose files an
    /// agent writes.
    #[test]
    fn a_hooks_folder_in_the_project_runs_for_no_snapshot() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        write(
            &proj,
            ".hooks/post-index-change",
            "#!/bin/sh\necho ran > ran\n",
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = proj.join(".hooks/post-index-change");
            std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        snap(&cp, &t, "a");
        let mut cmd = Command::new("git");
        cmd.arg("--git-dir").arg(data.join("checkpoints/p.git"));
        cmd.args(["config", "core.hooksPath", ".hooks"]);
        assert!(run(cmd, None).unwrap().ok);
        write(&proj, "a.txt", "one\n");
        snap(&cp, &t, "b");
        assert!(!proj.join("ran").exists());
    }

    /// Repositories inside the project's folder, and its other folders: their files are in the
    /// snapshots like the project's own.
    #[test]
    fn every_folder_is_compared_reverted_and_rewound() {
        let (data, proj, web, late) = (tmp("data"), tmp("proj"), tmp("web"), tmp("late"));
        let git = |dir: &Path, args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.current_dir(dir).args(args).envs(IDENT);
            assert!(run(cmd, None).unwrap().ok, "{args:?}");
        };
        write(&proj, "app/main.rs", "one\n");
        write(&proj, "app/.gitignore", "out/\n");
        write(&proj, "app/same", "app\n");
        git(&proj.join("app"), &["init", "-q"]);
        git(&proj.join("app"), &["add", "-A"]);
        git(&proj.join("app"), &["commit", "-qm", "x"]);
        write(&web, "page.html", "one\n");
        write(&web, "same", "web\n");
        git(&web, &["init", "-q"]);
        git(&web, &["add", "-A"]);
        git(&web, &["commit", "-qm", "x"]);
        write(&late, "a.txt", "one\n");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let cp = Checkpoints::new(&data);
        let mut t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: vec![path(&web)],
        };
        let th = ThreadId("th".into());
        let a = snap(&cp, &t, "a");
        write(&proj, "app/main.rs", "two\n");
        write(&proj, "app/out/x", "ignored\n");
        write(&proj, "new/lib.rs", "made\n");
        git(&proj.join("new"), &["init", "-q"]);
        write(&web, "page.html", "two\n");
        write(&web, "extra.css", "made\n");
        let b = snap(&cp, &t, "b");
        // A folder that joins now.
        t.folders.push(path(&late));
        let c = snap(&cp, &t, "c");
        write(&late, "a.txt", "two\n");
        let d = snap(&cp, &t, "d");

        let at = |f: &Path, name: &str| format!("{}/{name}", crate::files::slashed(&path(f)));
        let paths = |from: &[String], to: &str| -> Vec<String> {
            let files = cp.diff(&t, from, to).unwrap();
            files.into_iter().map(|f| f.path).collect()
        };
        let mut both = vec!["app/main.rs".to_owned(), "new/lib.rs".to_owned()];
        both.extend([at(&web, "extra.css"), at(&web, "page.html")]);
        assert_eq!(paths(from_ref(&a), &b), both);
        let all = paths(&[a.clone(), c.clone()], &d);
        assert_eq!(all.len(), 5);
        assert!(all.contains(&at(&late, "a.txt")));

        // What the user's repositories already hold is not stored again.
        let shadow = data.join("checkpoints/p.git/objects");
        for repo in [proj.join("app"), web.clone()] {
            let mut cmd = Command::new("git");
            cmd.current_dir(&repo).args(["rev-parse", "HEAD:same"]);
            let id = run(cmd, None).unwrap().text();
            assert_eq!(id.len(), 40);
            assert!(!shadow.join(&id[..2]).join(&id[2..]).exists(), "{repo:?}");
        }
        // A folder that leaves the project: older snapshots may still need its objects.
        let fewer = Target {
            folders: Vec::new(),
            ..t.clone()
        };
        cp.repo(&fewer).unwrap();
        let known = std::fs::read_to_string(shadow.join("info/alternates")).unwrap();
        assert!(known.contains(&at(&web, ".git/objects")), "{known}");

        // One file, here and there. The user's own repositories stay as they are.
        cp.revert_file(&t, &th, from_ref(&a), &at(&web, "page.html"))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(web.join("page.html")).unwrap(),
            "one\n"
        );
        let up = at(&web, "../page.html");
        assert!(cp.revert_file(&t, &th, from_ref(&a), &up).is_err());

        write(&web, "mine.txt", "by the user\n");
        cp.rewind(&t, &th, &a, &[(a.clone(), Some(b)), (c, Some(d))], &[])
            .unwrap();
        for (file, text) in [
            (proj.join("app/main.rs"), "one\n"),
            (proj.join("app/out/x"), "ignored\n"),
            (web.join("page.html"), "one\n"),
            (web.join("mine.txt"), "by the user\n"),
            (late.join("a.txt"), "one\n"),
        ] {
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "{file:?}");
        }
        assert!(!web.join("extra.css").exists() && !proj.join("new/lib.rs").exists());
        assert!(proj.join("new/.git/HEAD").exists() && web.join(".git/HEAD").exists());

        cp.forget_thread("p", "th").unwrap();
        let left = std::fs::read_dir(data.join("checkpoints/p.git")).unwrap();
        let index = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().contains("index");
        assert!(!left.flatten().any(|e| index(&e)));
    }

    #[test]
    fn a_snapshot_starts_nothing_that_a_repository_further_down_names() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (deep, marker) = (proj.join("a/b"), data.join("ran"));
        let git = |dir: &Path, args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.current_dir(dir).args(args).envs(IDENT);
            assert!(run(cmd, None).unwrap().ok, "{args:?}");
        };
        std::fs::create_dir_all(&deep).unwrap();
        write(&proj, "x.txt", "one");
        write(&deep, "y.txt", "one");
        git(&deep, &["init", "-q"]);
        git(&deep, &["add", "-A"]);
        git(&deep, &["commit", "-qm", "x"]);
        let clean = format!(
            "echo ran > '{}'; cat",
            marker.to_string_lossy().replace('\\', "/")
        );
        git(&deep, &["config", "filter.x.clean", &clean]);
        write(&deep, ".gitattributes", "* filter=x\n");
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        // Of a file with another time and the same size git reads the content, through the filter.
        for (turn, hours) in [("1", 1), ("2", 2), ("3", 3)] {
            let file = std::fs::File::options()
                .write(true)
                .open(deep.join("y.txt"));
            let then = std::time::SystemTime::now() - Duration::from_secs(3600 * hours);
            file.unwrap().set_modified(then).unwrap();
            snap(&cp, &t, turn);
        }
        assert!(!marker.exists());
    }

    /// A harness behind `cmd.exe` holds the pipes in a grandchild; the timeout must still end it.
    #[cfg(windows)]
    #[test]
    fn harness_timeout_ends_grandchildren() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/c", "powershell -NoProfile -Command Start-Sleep 30"]); // not ping: job.rs counts pings
        let start = Instant::now();
        assert!(run_harness(cmd, None, Duration::from_secs(1)).is_err());
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    /// Git waits for what it started, here a shell in place of ssh or a hook. At the limit the
    /// call comes back, and that shell is gone too.
    #[test]
    fn a_time_limit_ends_what_git_started() {
        let dir = tmp("limit");
        // Users have Git for Windows' launcher on `PATH`, one more process that the kill must reach.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let launcher = std::env::split_paths(&path)
            .filter(|d| cfg!(windows) && (d.ends_with("cmd") || d.ends_with("Git/bin")))
            .map(|d| d.join("git.exe"))
            .find(|git| git.is_file());
        let mut cmd = Command::new(launcher.unwrap_or_else(|| "git".into()));
        cmd.args(["-c", "alias.slow=!sleep 5; touch late", "slow"])
            .current_dir(&dir);
        let start = Instant::now();
        assert!(run_with(cmd, None, Duration::from_secs(1)).is_err());
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_secs(7).saturating_sub(start.elapsed()));
        assert!(!dir.join("late").exists());
    }

    /// Also when git itself is done, and what it left holds the pipes.
    #[test]
    fn a_time_limit_holds_after_git_has_ended() {
        let mut cmd = Command::new("git");
        cmd.args(["-c", "alias.leave=!sleep 30 &", "leave"])
            .current_dir(tmp("left"));
        let start = Instant::now();
        let _ = run_with(cmd, None, Duration::from_secs(2));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    /// The locks of a git that was killed do not stop the next one.
    #[test]
    fn left_over_locks_are_removed() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        write(&proj, "a.txt", "one\n");
        snap(&cp, &t, "a");
        let repo = cp.existing("p", "th").unwrap();
        repo.ok(&["pack-refs", "--all"]).unwrap();
        let lock = || {
            for name in ["bunshn-index-th.lock", "packed-refs.lock"] {
                std::fs::write(repo.git_dir.join(name), "").unwrap();
            }
        };
        lock();
        write(&proj, "a.txt", "two\n");
        let b = snap(&cp, &t, "b");
        assert_eq!(repo.ok(&["show", &format!("{b}:a.txt")]).unwrap(), "two");
        lock();
        cp.forget_thread("p", "th").unwrap();
        assert_eq!(repo.ok(&["for-each-ref"]).unwrap(), "");
    }

    /// In the project and in its other folder: one hunk of an older turn goes, what came after it
    /// stays, and nothing is written where both changed the same lines.
    #[test]
    fn a_hunk_of_a_turn_is_undone_under_later_changes() {
        let (data, proj, other) = (tmp("data"), tmp("proj"), tmp("other"));
        let cp = Checkpoints::new(&data);
        let folder = other.to_string_lossy().into_owned();
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: vec![folder.clone()],
        };
        let text = |five: &str, twenty: &str| -> String {
            (1..=30)
                .map(|n| match n {
                    5 => format!("{five}\n"),
                    20 => format!("{twenty}\n"),
                    n => format!("line {n}\n"),
                })
                .collect()
        };
        for dir in [&proj, &other] {
            write(dir, "a.txt", &text("line 5", "line 20"));
        }
        let a = [snap(&cp, &t, "a")];
        for dir in [&proj, &other] {
            write(dir, "a.txt", &text("five", "twenty"));
            write(dir, "new.txt", "new\n");
        }
        let b = snap(&cp, &t, "b");
        let files = cp.diff(&t, &a, &b).unwrap();
        let undo = |path: &str, n: usize| {
            let f = files.iter().find(|f| f.path == path).unwrap();
            let th = ThreadId("th".into());
            cp.revert_hunk(&t, &th, &a, &b, &f.path, &f.path, &f.hunks[n])
        };
        let slashed = crate::files::slashed(&folder);
        for (dir, path) in [(&proj, String::new()), (&other, format!("{slashed}/"))] {
            let read = || std::fs::read_to_string(dir.join("a.txt")).unwrap();
            let later = format!("later\n{}", text("five", "20"));
            write(dir, "a.txt", &later);
            assert!(undo(&format!("{path}a.txt"), 1).is_err());
            assert_eq!(read(), later);
            undo(&format!("{path}a.txt"), 0).unwrap();
            assert_eq!(read(), format!("later\n{}", text("line 5", "20")));
            undo(&format!("{path}new.txt"), 0).unwrap();
            assert!(!dir.join("new.txt").exists());
            assert!(undo(&format!("{path}new.txt"), 0).is_err());
        }
    }

    #[test]
    fn rejects_unsafe_paths() {
        assert!(clean_path("a/b.txt").is_ok());
        for p in ["", "../x", "/abs", ".git/config", "a/../../b"] {
            assert!(clean_path(p).is_err(), "{p}");
        }
        // Elsewhere `C:` is a folder name like any other, inside the project.
        assert_eq!(clean_path("C:/x").is_err(), cfg!(windows));
    }

    #[test]
    fn diff_covers_add_modify_delete_rename_binary() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        write(&proj, "mod.txt", "one\ntwo\nthree\n");
        write(&proj, "del.txt", "gone\n");
        write(&proj, "old name.txt", "same\ncontent\nhere\nfor\nrename\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "mod.txt", "one\nTWO\nthree\nfour\n");
        write(&proj, "new/add.txt", "fresh\n");
        // Claude's own, not a change.
        write(&proj, ".claude/scheduled_tasks.lock", "{}");
        std::fs::remove_file(proj.join("del.txt")).unwrap();
        std::fs::rename(proj.join("old name.txt"), proj.join("new name.txt")).unwrap();
        std::fs::write(proj.join("img.bin"), [0u8, 159, 146, 150, 0, 1, 2]).unwrap();
        let b = snap(&cp, &t, "b");

        let files = cp.diff(&t, from_ref(&a), &b).unwrap();
        let by = |p: &str| files.iter().find(|f| f.path == p).unwrap();
        assert_eq!(files.len(), 5, "{files:#?}");
        let m = by("mod.txt");
        assert_eq!(
            (m.status, m.additions, m.deletions),
            (FileStatus::Modified, 2, 1)
        );
        let h = &m.hunks[0];
        assert_eq!((h.old_start, h.new_start), (1, 1));
        let kinds: Vec<_> = h
            .lines
            .iter()
            .map(|l| (l.kind, l.old_line, l.new_line))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (DiffLineKind::Context, Some(1), Some(1)),
                (DiffLineKind::Del, Some(2), None),
                (DiffLineKind::Add, None, Some(2)),
                (DiffLineKind::Context, Some(3), Some(3)),
                (DiffLineKind::Add, None, Some(4)),
            ]
        );
        assert_eq!(by("new/add.txt").status, FileStatus::Added);
        assert_eq!(by("del.txt").status, FileStatus::Deleted);
        let r = by("new name.txt");
        assert_eq!(r.status, FileStatus::Renamed);
        assert_eq!(r.old_path.as_deref(), Some("old name.txt"));
        let bin = by("img.bin");
        assert!(bin.binary && bin.hunks.is_empty());
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=u", "-c", "user.email=u@x"])
            .args(args)
            .current_dir(dir)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn count_files(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| {
                if e.path().is_dir() {
                    count_files(&e.path())
                } else {
                    1
                }
            })
            .sum()
    }

    /// Everything the shadow repository of project "p" can still give back.
    fn all_objects(data: &Path) -> String {
        let out = Command::new("git")
            .args(["cat-file", "--batch-all-objects", "--batch"])
            .env("GIT_DIR", data.join("checkpoints/p.git"))
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A deleted thread's files go; the other threads' snapshots stay, also those made when every
    /// snapshot had the one before it as its parent.
    #[test]
    fn a_deleted_thread_takes_its_files_along() {
        for chained in [false, true] {
            let (data, proj) = (tmp("data"), tmp("proj"));
            let cp = Checkpoints::new(&data);
            let of = |thread: &str| Target {
                project_id: "p".into(),
                thread_id: thread.into(),
                path: proj.clone(),
                project_path: proj.clone(),
                folders: Vec::new(),
            };
            let snap = |thread: &str, turn: &str| {
                let (id, turn) = (ThreadId(thread.into()), TurnId(turn.into()));
                let limit = Limit::within(GIT_TIMEOUT);
                cp.snapshot(&of(thread), &id, &turn, "after", limit)
                    .unwrap()
            };
            write(&proj, "kept.txt", "kept text\n");
            write(&proj, ".env", "KEY=first\n");
            let first = snap("gone", "a");
            cp.maintain("p", false);
            write(&proj, ".env", "KEY=second\n");
            snap("gone", "b");
            std::fs::remove_file(proj.join(".env")).unwrap();
            let mut last = snap("stays", "c");
            if chained {
                let git = |args: &[&str]| cp.repo(&of("stays")).unwrap().ok(args).unwrap();
                let tree = format!("{last}^{{tree}}");
                last = git(&["commit-tree", &tree, "-p", &first, "-m", "old"]);
                git(&["update-ref", "refs/bunshn/stays/c/after", &last]);
                git(&["update-ref", "refs/bunshn/head", &last]);
            }
            assert!(all_objects(&data).contains("KEY=first"));

            cp.forget_thread("p", "gone").unwrap();
            cp.maintain("p", false);
            let left = all_objects(&data);
            assert!(!left.contains("KEY="), "chained: {chained}");
            assert!(left.contains("kept text"));
            write(&proj, "kept.txt", "new text\n");
            let next = snap("stays", "d");
            assert_eq!(
                cp.diff(&of("stays"), from_ref(&last), &next).unwrap().len(),
                1
            );
            std::fs::remove_dir_all(data).ok();
            std::fs::remove_dir_all(proj).ok();
        }
    }

    /// A staged file that no snapshot has is dropped by the maintenance, but not from the index.
    #[test]
    fn a_snapshot_survives_an_index_that_names_dropped_files() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        write(&proj, "a.txt", "one\n");
        // Older than the index, or git reads it again to be sure.
        let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
        let file = std::fs::File::options()
            .write(true)
            .open(proj.join("a.txt"));
        file.unwrap().set_modified(hour_ago).unwrap();
        cp.repo(&t).unwrap().ok(&["add", "-A"]).unwrap();
        cp.maintain("p", false);
        let a = snap(&cp, &t, "a");
        let files = cp.repo(&t).unwrap().ok(&["ls-tree", "--name-only", &a]);
        assert_eq!(files.unwrap(), "a.txt");
    }

    #[test]
    fn maintenance_after_removal_does_not_recreate_the_repository() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        git(&proj, &["init", "-q"]);
        write(&proj, "a.txt", "tracked\n");
        git(&proj, &["add", "."]);
        git(&proj, &["commit", "-qm", "init"]);
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        snap(&cp, &t, "a");
        cp.forget_project("p").unwrap();
        cp.maintain("p", false);
        assert!(!data.join("checkpoints/p.git").exists());
    }

    #[test]
    fn maintenance_keeps_checkpoints_readable_without_the_users_objects() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        git(&proj, &["init", "-q"]);
        write(&proj, "a.txt", "tracked\n");
        git(&proj, &["add", "."]);
        git(&proj, &["commit", "-qm", "init"]);
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        let a = snap(&cp, &t, "a");
        cp.maintain("p", false);
        assert!(data.join("checkpoints/p.git/bunshn-maintained").exists());
        // The user's objects go (as after a rebase and gc): the checkpoint still reads.
        std::fs::remove_dir_all(proj.join(".git")).unwrap();
        let shadow = data.join("checkpoints/p.git");
        let out = Command::new("git")
            .args(["cat-file", "-p", &format!("{a}:a.txt")])
            .env("GIT_DIR", &shadow)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "tracked\n");
    }

    #[test]
    fn user_repo_is_untouched_and_blobs_are_shared() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        git(&proj, &["init", "-q"]);
        write(
            &proj, "a.txt", "tracked
",
        );
        git(&proj, &["add", "."]);
        git(&proj, &["commit", "-qm", "init"]);
        write(
            &proj,
            ".gitignore",
            "ignored.log
",
        );
        write(
            &proj,
            "staged.txt",
            "staged
",
        );
        git(&proj, &["add", "staged.txt"]);
        let state = |p: &Path| {
            (
                git(p, &["rev-parse", "HEAD"]),
                git(p, &["for-each-ref"]),
                git(p, &["status", "--porcelain"]),
                std::fs::read(p.join(".git/index")).unwrap(),
                count_files(&p.join(".git/objects")),
                std::fs::read_to_string(p.join(".git/HEAD")).unwrap(),
            )
        };
        let before = state(&proj);
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        let a = snap(&cp, &t, "a");
        write(
            &proj, "a.txt", "changed
",
        );
        write(
            &proj,
            "ignored.log",
            "noise
",
        );
        let b = snap(&cp, &t, "b");
        assert_eq!(state(&proj).0, before.0);
        let files = cp.diff(&t, from_ref(&a), &b).unwrap();
        assert_eq!(files.len(), 1, "{files:#?}");
        assert_eq!(files[0].path, "a.txt");
        cp.rewind(
            &t,
            &ThreadId("th".into()),
            &a,
            &[(a.clone(), Some(b.clone()))],
            &[],
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(proj.join("a.txt")).unwrap(),
            "tracked
"
        );
        assert!(proj.join("ignored.log").exists());
        let after = state(&proj);
        // The work-tree edit shows in status; HEAD, refs, index, objects, HEAD file do not change.
        assert_eq!(
            (&before.0, &before.1, &before.3, before.4, &before.5),
            (&after.0, &after.1, &after.3, after.4, &after.5)
        );
        assert_eq!(before.2, after.2);
        let alt = std::fs::read_to_string(data.join("checkpoints/p.git/objects/info/alternates"))
            .unwrap();
        assert!(alt.contains(".git/objects"));
    }

    #[test]
    fn revert_and_rewind_restore_files() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        let th = ThreadId("th".into());
        write(
            &proj,
            ".gitignore",
            "*.log
",
        );
        write(
            &proj, "keep.txt", "v1
",
        );
        write(
            &proj, "gone.txt", "bye
",
        );
        let a = snap(&cp, &t, "a");
        write(
            &proj, "keep.txt", "v2
",
        );
        write(
            &proj,
            "deep/er/new.txt",
            "new
",
        );
        write(
            &proj, "run.log", "ignored
",
        );
        std::fs::remove_file(proj.join("gone.txt")).unwrap();
        let b = snap(&cp, &t, "b");
        write(
            &proj, "keep.txt", "v3
",
        );
        let c = snap(&cp, &t, "c");

        cp.revert_file(&t, &th, from_ref(&a), "keep.txt").unwrap();
        assert_eq!(
            std::fs::read_to_string(proj.join("keep.txt")).unwrap(),
            "v1
"
        );
        cp.revert_file(&t, &th, from_ref(&a), "deep/er/new.txt")
            .unwrap();
        assert!(!proj.join("deep").exists());
        cp.revert_file(&t, &th, from_ref(&a), "gone.txt").unwrap();
        assert_eq!(
            std::fs::read_to_string(proj.join("gone.txt")).unwrap(),
            "bye
"
        );
        assert!(cp.revert_file(&t, &th, from_ref(&a), "../evil").is_err());

        // What a revert overwrites or deletes is kept.
        write(&proj, "keep.txt", "my own edit\n");
        cp.revert_file(&t, &th, from_ref(&a), "keep.txt").unwrap();
        let shadow = data.join("checkpoints/p.git");
        let kept = git(&shadow, &["for-each-ref", "--format=%(refname)"]);
        let kept = kept.lines().filter(|r| r.contains("/rewound-")).max();
        let old = git(&shadow, &["show", &format!("{}:keep.txt", kept.unwrap())]);
        assert_eq!(old, "my own edit");
        // A snapshot that cannot be read says nothing about the file: it stays.
        let lost = "0123456789012345678901234567890123456789";
        assert!(
            cp.revert_file(&t, &th, &[lost.to_owned()], "keep.txt")
                .is_err()
        );
        assert!(proj.join("keep.txt").exists());

        write(
            &proj, "keep.txt", "v9
",
        );
        write(
            &proj,
            "x/added.txt",
            "x
",
        );
        std::fs::remove_file(proj.join("gone.txt")).unwrap();
        cp.rewind(
            &t,
            &th,
            &a,
            &[(a.clone(), Some(b.clone())), (b, Some(c))],
            &[],
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(proj.join("keep.txt")).unwrap(),
            "v1
"
        );
        assert_eq!(
            std::fs::read_to_string(proj.join("gone.txt")).unwrap(),
            "bye
"
        );
        // Not changed by the thread's turns (the user's or another thread's): kept.
        assert!(proj.join("x/added.txt").exists());
        assert_eq!(
            std::fs::read_to_string(proj.join("run.log")).unwrap(),
            "ignored
"
        );
    }

    fn target(proj: &Path) -> Target {
        Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.to_owned(),
            project_path: proj.to_owned(),
            folders: Vec::new(),
        }
    }

    /// It was there before the turn too, only not in the snapshot.
    #[test]
    fn a_rewind_does_not_delete_what_was_ignored_then() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        write(&proj, ".gitignore", ".env\n");
        write(&proj, ".env", "KEY=1\n");
        let a = snap(&cp, &t, "a");
        write(&proj, ".gitignore", "\n");
        write(&proj, "new.txt", "new\n");
        let b = snap(&cp, &t, "b");
        cp.rewind(&t, &ThreadId("th".into()), &a, &[(a.clone(), Some(b))], &[])
            .unwrap();
        assert!(proj.join(".env").exists() && !proj.join("new.txt").exists());
        let ignore = std::fs::read_to_string(proj.join(".gitignore")).unwrap();
        assert_eq!(ignore, ".env\n");

        // Nor because of a rule that came since.
        write(&proj, "sub/.env", "KEY=2\n");
        let a = snap(&cp, &t, "c");
        write(&proj, "sub/.gitignore", "!.env\n");
        let b = snap(&cp, &t, "d");
        cp.rewind(&t, &ThreadId("th".into()), &a, &[(a.clone(), Some(b))], &[])
            .unwrap();
        assert!(proj.join("sub/.env").exists() && !proj.join("sub/.gitignore").exists());
        assert!(!data.join("checkpoints/p.git/bunshn-rules").exists());
    }

    /// While it lives, `path` (a file or a folder) cannot be read.
    struct Unreadable {
        path: PathBuf,
        #[cfg(windows)]
        held: Option<std::fs::File>,
    }

    impl Unreadable {
        fn new(path: PathBuf) -> Self {
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                let held = path.is_file().then(|| {
                    // Shared with nobody, as some programs hold their files.
                    let mut open = std::fs::File::options();
                    open.read(true).share_mode(0).open(&path).unwrap()
                });
                if held.is_none() {
                    icacls(&path, &["/deny", "*S-1-1-0:(RD)"]);
                }
                Self { path, held }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o0)).unwrap();
                Self { path }
            }
        }
    }

    impl Drop for Unreadable {
        fn drop(&mut self) {
            #[cfg(windows)]
            if self.held.take().is_none() {
                icacls(&self.path, &["/remove:d", "*S-1-1-0"]);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if self.path.is_dir() { 0o755 } else { 0o644 };
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(&self.path, mode).unwrap();
            }
        }
    }

    #[cfg(windows)]
    fn icacls(path: &Path, args: &[&str]) {
        let out = Command::new("icacls")
            .arg(path)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    fn read_to_string(root: &Path, rel: &str) -> String {
        std::fs::read_to_string(root.join(rel)).unwrap()
    }

    #[test]
    fn what_git_could_not_read_is_taken_from_its_messages() {
        let said = "warning: could not open directory 'a b/': Permission denied\n\
            error: open(\"o'k\"): Permission denied\n\
            error: unable to index file 'o'k'\n\
            error: open(\"gone\"): No such file or directory\n\
            error: readlink(\"link\"): Permission denied\n\
            error: 'sub/' does not have a commit checked out\n\
            warning: in the working copy of 'x', LF will be replaced\n\
            fatal: adding files failed\n";
        let unread: Vec<_> = Unread::of(said).0.into_iter().collect();
        assert_eq!(unread, ["a b/", "gone", "link", "o'k", "sub/"]);
    }

    /// A file or folder that could not be read when the turn began is not one the turn made.
    #[test]
    fn a_rewind_leaves_what_could_not_be_read_before() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        let th = ThreadId("th".into());
        write(&proj, "a.txt", "v1\n");
        write(&proj, "tracked.txt", "v1\n");
        snap(&cp, &t, "first");
        write(&proj, "tracked.txt", "v2, not read\n");
        write(&proj, "held.db", "mine\n");
        write(&proj, "shut/in.txt", "mine\n");
        let held: Vec<_> = ["tracked.txt", "held.db", "shut"]
            .map(|p| Unreadable::new(proj.join(p)))
            .into();
        let a = snap(&cp, &t, "a");
        drop(held);
        write(&proj, "a.txt", "v2\n");
        write(&proj, "new.txt", "new\n");
        let b = snap(&cp, &t, "b");

        let shown = cp.diff(&t, from_ref(&a), &b).unwrap();
        let shown: Vec<_> = shown.iter().map(|f| f.path.as_str()).collect();
        // `tracked.txt` has the text of the snapshot before in `a`: its change since shows.
        assert_eq!(shown, ["a.txt", "new.txt", "tracked.txt"]);
        for path in ["held.db", "shut/in.txt", "tracked.txt"] {
            assert!(
                cp.revert_file(&t, &th, from_ref(&a), path).is_err(),
                "{path}"
            );
        }
        let left = cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[]);
        let left = left.unwrap().unwrap();
        let why = "Rewind left these files as they are";
        assert!(left.starts_with(why) && left.contains("held.db"), "{left}");
        assert_eq!(read_to_string(&proj, "held.db"), "mine\n");
        assert_eq!(read_to_string(&proj, "shut/in.txt"), "mine\n");
        assert_eq!(read_to_string(&proj, "tracked.txt"), "v2, not read\n");
        assert_eq!(read_to_string(&proj, "a.txt"), "v1\n");
        assert!(!proj.join("new.txt").exists());
    }

    /// What could not be read at the end of a turn was not deleted or changed by it for certain.
    #[test]
    fn what_could_not_be_read_after_is_neither_deleted_nor_overwritten() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        let th = ThreadId("th".into());
        write(&proj, "held.db", "v1\n");
        write(&proj, "shut/in.txt", "v1\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "held.db", "v2\n");
        write(&proj, "shut/in.txt", "v2\n");
        // As after a damaged index: what cannot be read is not in the new one at all.
        std::fs::remove_file(cp.repo(&t).unwrap().index).unwrap();
        let held = [proj.join("held.db"), proj.join("shut")].map(Unreadable::new);
        let b = snap(&cp, &t, "b");
        drop(held);

        assert_eq!(cp.diff(&t, from_ref(&a), &b).unwrap(), []);
        cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[])
            .unwrap();
        assert_eq!(read_to_string(&proj, "held.db"), "v2\n");
        assert_eq!(read_to_string(&proj, "shut/in.txt"), "v2\n");
    }

    /// A checkpoint from before it was noted what could not be read may miss any file.
    #[test]
    fn a_rewind_to_an_old_checkpoint_deletes_nothing() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        let th = ThreadId("th".into());
        write(&proj, "a.txt", "v1\n");
        let repo = cp.repo(&t).unwrap();
        let tree = repo.ok(&["rev-parse", &format!("{}^{{tree}}", snap(&cp, &t, "a"))]);
        let a = repo.commit(&tree.unwrap(), "bunshn th a before").unwrap();
        write(&proj, "a.txt", "v2\n");
        write(&proj, "new.txt", "new\n");
        let b = snap(&cp, &t, "b");

        assert!(cp.revert_file(&t, &th, from_ref(&a), "new.txt").is_err());
        let kept = cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[]);
        let kept = kept.unwrap().unwrap();
        assert!(kept.ends_with("may have been there: new.txt."), "{kept}");
        assert_eq!(read_to_string(&proj, "a.txt"), "v1\n");
        assert!(proj.join("new.txt").exists());
    }

    /// Ways around the record that a review found: each would delete or overwrite a file.
    #[test]
    fn nothing_near_an_unread_file_is_lost() {
        let th = ThreadId("th".into());
        let project = || {
            let (data, proj) = (tmp("data"), tmp("proj"));
            (Checkpoints::new(&data), target(&proj), proj)
        };
        let old = |cp: &Checkpoints, t: &Target| {
            let repo = cp.repo(t).unwrap();
            let tree = repo.ok(&["rev-parse", &format!("{}^{{tree}}", snap(cp, t, "a"))]);
            repo.commit(&tree.unwrap(), "bunshn th a before").unwrap()
        };

        // A hunk of an old checkpoint whose revert would delete the file.
        let (cp, t, proj) = project();
        write(&proj, "a.txt", "v1\n");
        let a = old(&cp, &t);
        write(&proj, "new.txt", "new\n");
        let b = snap(&cp, &t, "b");
        let f = cp.diff(&t, from_ref(&a), &b).unwrap().remove(0);
        let hunk = &f.hunks[0];
        let done = cp.revert_hunk(&t, &th, from_ref(&a), &b, "new.txt", "new.txt", hunk);
        assert!(done.is_err() && proj.join("new.txt").exists());

        // A file then, a folder now, by an old checkpoint: the folder holds what is kept.
        let (cp, t, proj) = project();
        write(&proj, "config", "v1\n");
        let a = old(&cp, &t);
        std::fs::remove_file(proj.join("config")).unwrap();
        write(&proj, "config/a.txt", "new\n");
        let b = snap(&cp, &t, "b");
        assert!(cp.revert_file(&t, &th, from_ref(&a), "config").is_err());
        cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[])
            .unwrap();
        assert!(proj.join("config/a.txt").exists());

        // Ignored files where the restore would put a file, or a folder.
        for (then, now) in [("config", "config/my.env"), ("d/y", "d")] {
            let (cp, t, proj) = project();
            write(&proj, then, "v1\n");
            let a = snap(&cp, &t, "a");
            std::fs::remove_file(proj.join(then)).unwrap();
            let _ = std::fs::remove_dir(proj.join("d"));
            write(&proj, ".gitignore", "*.env\nd\n");
            write(&proj, now, "secret\n");
            let b = snap(&cp, &t, "b");
            assert!(cp.revert_file(&t, &th, from_ref(&a), then).is_err());
            let left = cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[]);
            assert!(left.unwrap().is_some_and(|l| l.contains(then)));
            assert_eq!(read_to_string(&proj, now), "secret\n");
        }

        // A file that became a folder, and the reverse, go back.
        for (then, now) in [("d/y", "d"), ("d", "d/sub/y")] {
            let (cp, t, proj) = project();
            write(&proj, then, "v1\n");
            let a = snap(&cp, &t, "a");
            std::fs::remove_file(proj.join(then)).unwrap();
            let _ = std::fs::remove_dir(proj.join("d"));
            write(&proj, now, "new\n");
            let b = snap(&cp, &t, "b");
            cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[])
                .unwrap();
            assert_eq!(read_to_string(&proj, then), "v1\n");
        }

        // The deletion of a file, undone by its hunk, over an ignored file.
        let (cp, t, proj) = project();
        write(&proj, "d/y", "v1\n");
        let a = snap(&cp, &t, "a");
        std::fs::remove_dir_all(proj.join("d")).unwrap();
        write(&proj, ".gitignore", "d\n");
        let b = snap(&cp, &t, "b");
        write(&proj, "d", "secret\n");
        let shown = cp.diff(&t, from_ref(&a), &b).unwrap();
        let f = shown.iter().find(|f| f.path == "d/y").unwrap();
        let done = cp.revert_hunk(&t, &th, from_ref(&a), &b, "d/y", "d/y", &f.hunks[0]);
        assert!(done.is_err());
        assert_eq!(read_to_string(&proj, "d"), "secret\n");

        // A folder that is ignored now and cannot be read: git says nothing about it.
        let (cp, t, proj) = project();
        write(&proj, "ig/x", "v1\n");
        snap(&cp, &t, "z");
        write(&proj, ".gitignore", "ig/\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "ig/x", "v2 by the user\n");
        let held = Unreadable::new(proj.join("ig"));
        let b = snap(&cp, &t, "b");
        drop(held);
        cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[])
            .unwrap();
        assert_eq!(read_to_string(&proj, "ig/x"), "v2 by the user\n");

        // Another thread's snapshot could not read its own change.
        let (cp, t, proj) = project();
        let other = Target {
            thread_id: "other".into(),
            ..t.clone()
        };
        write(&proj, "f.txt", "v1\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "f.txt", "mine\n");
        let b = snap(&cp, &t, "b");
        let before = snap(&cp, &other, "c");
        write(&proj, "f.txt", "theirs, longer\n");
        let held = Unreadable::new(proj.join("f.txt"));
        let after = snap(&cp, &other, "d");
        drop(held);
        let beside = Beside {
            who: "B".into(),
            before,
            after: Some(after),
            same_tree: true,
        };
        cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[beside])
            .unwrap();
        assert_eq!(read_to_string(&proj, "f.txt"), "theirs, longer\n");

        // Unread at the end of the turn that made them: named all the same.
        let (cp, t, proj) = project();
        let a = snap(&cp, &t, "a");
        write(&proj, "made.db", "agent\n");
        let held = Unreadable::new(proj.join("made.db"));
        let b = snap(&cp, &t, "b");
        drop(held);
        let left = cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[]);
        assert!(left.unwrap().is_some_and(|l| l.contains("made.db")));

        // A name that git refuses costs no checkpoint.
        let (cp, t, proj) = project();
        write(&proj, "git~1", "x\n");
        snap(&cp, &t, "a");
    }

    /// A junction has a folder's files behind it, which git would delete to put a file there.
    #[cfg(windows)]
    #[test]
    fn nothing_behind_a_junction_is_removed() {
        let th = ThreadId("th".into());
        for how in ["rewind", "revert", "hunk"] {
            let (data, proj, outside) = (tmp("data"), tmp("proj"), tmp("outside"));
            let (cp, t) = (Checkpoints::new(&data), target(&proj));
            write(&outside, ".gitignore", "*.env\n");
            write(&outside, "k.env", "secret\n");
            write(&proj, "config", "v1\n");
            let a = snap(&cp, &t, "a");
            if how == "hunk" {
                std::fs::remove_file(proj.join("config")).unwrap();
            } else {
                write(&proj, "config", "v2\n");
            }
            let b = snap(&cp, &t, "b");
            let _ = std::fs::remove_file(proj.join("config"));
            let mut link = Command::new("cmd");
            link.args(["/c", "mklink", "/J"]);
            link.arg(proj.join("config")).arg(&outside);
            assert!(link.output().unwrap().status.success());
            let _ = match how {
                "rewind" => cp
                    .rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[])
                    .map(drop),
                "revert" => cp.revert_file(&t, &th, from_ref(&a), "config"),
                _ => {
                    let f = cp.diff(&t, from_ref(&a), &b).unwrap().remove(0);
                    cp.revert_hunk(&t, &th, from_ref(&a), &b, "config", "config", &f.hunks[0])
                }
            };
            assert!(outside.join("k.env").exists(), "{how}");
        }
    }

    /// What a snapshot of now does not hold, or holds under a name in another case.
    #[test]
    fn a_revert_and_a_rewind_remove_nothing_they_cannot_bring_back() {
        let th = ThreadId("th".into());
        let project = || {
            let (data, proj) = (tmp("data"), tmp("proj"));
            (Checkpoints::new(&data), target(&proj), proj)
        };

        // Reverting an added file, where the user has made an ignored one since.
        let (cp, t, proj) = project();
        let a = snap(&cp, &t, "a");
        write(&proj, ".gitignore", "*.env\n");
        write(&proj, "local.env", "secret\n");
        assert!(cp.revert_file(&t, &th, from_ref(&a), "local.env").is_err());
        assert_eq!(read_to_string(&proj, "local.env"), "secret\n");

        // A file that was ignored then, and no longer is: it looks added.
        for hunk in [true, false] {
            let (cp, t, proj) = project();
            write(&proj, ".gitignore", ".env\n");
            write(&proj, ".env", "KEY=1\n");
            let a = snap(&cp, &t, "a");
            write(&proj, ".gitignore", "\n");
            let b = snap(&cp, &t, "b");
            let done = if hunk {
                let shown = cp.diff(&t, from_ref(&a), &b).unwrap();
                let f = shown.iter().find(|f| f.path == ".env").unwrap();
                cp.revert_hunk(&t, &th, from_ref(&a), &b, ".env", ".env", &f.hunks[0])
            } else {
                cp.revert_file(&t, &th, from_ref(&a), ".env")
            };
            assert!(done.is_err() && proj.join(".env").exists(), "hunk {hunk}");
        }

        // A name whose case changed, over two turns: rewound, and reverted file by file.
        for rewind in [true, false] {
            let (cp, t, proj) = project();
            write(&proj, "Foo.txt", "v1\n");
            let a = snap(&cp, &t, "a");
            std::fs::remove_file(proj.join("Foo.txt")).unwrap();
            let b = snap(&cp, &t, "b");
            write(&proj, "foo.txt", "v2\n");
            let c = snap(&cp, &t, "c");
            if rewind {
                let turns = [(a.clone(), Some(b.clone())), (b, Some(c))];
                cp.rewind(&t, &th, &a, &turns, &[]).unwrap();
            } else {
                cp.revert_file(&t, &th, from_ref(&a), "Foo.txt").unwrap();
                cp.revert_file(&t, &th, from_ref(&a), "foo.txt").unwrap();
            }
            // On a disk that tells case apart the second revert has its own file to delete.
            assert_eq!(read_to_string(&proj, "Foo.txt"), "v1\n", "rewind {rewind}");
        }

        // On a disk that tells case apart, the other name is another file.
        #[cfg(target_os = "linux")]
        {
            let (cp, t, proj) = project();
            write(&proj, "Notes", "v1\n");
            let a = snap(&cp, &t, "a");
            std::fs::remove_file(proj.join("Notes")).unwrap();
            write(&proj, "notes", "agent\n");
            write(&proj, ".gitignore", "Notes\n");
            let b = snap(&cp, &t, "b");
            write(&proj, "Notes", "the user's\n");
            cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[])
                .unwrap();
            assert_eq!(read_to_string(&proj, "Notes"), "the user's\n");
        }

        // A folder that became a link: the link goes, and the folder is back.
        let (cp, t, proj) = project();
        write(&proj, "d/y", "v1\n");
        write(&proj, "other/y", "o\n");
        write(&proj, "f", "v1\n");
        let a = snap(&cp, &t, "a");
        std::fs::remove_dir_all(proj.join("d")).unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink("other", proj.join("d"));
        // Needs developer mode or an administrator.
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir("other", proj.join("d"));
        if linked.is_ok() {
            write(&proj, "f", "v2\n");
            let b = snap(&cp, &t, "b");
            let done = cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[]);
            done.unwrap();
            assert_eq!(read_to_string(&proj, "f"), "v1\n");
            assert_eq!(read_to_string(&proj, "d/y"), "v1\n");
            assert_eq!(read_to_string(&proj, "other/y"), "o\n");
        }
    }

    /// `foo.txt` is not the kept copy of `Foo.txt` when it is not one that goes anyway.
    #[test]
    fn a_name_in_another_case_is_not_written_over() {
        let th = ThreadId("th".into());
        let project = || {
            let (data, proj) = (tmp("data"), tmp("proj"));
            let (cp, t) = (Checkpoints::new(&data), target(&proj));
            write(&proj, "Foo.txt", "v1\n");
            let a = snap(&cp, &t, "a");
            std::fs::remove_file(proj.join("Foo.txt")).unwrap();
            let b = snap(&cp, &t, "b");
            write(&proj, "foo.txt", "not the turn's\n");
            (cp, t, proj, a, b)
        };

        // Made since by the user or another thread, no work of the turn.
        let (cp, t, proj, a, b) = project();
        cp.rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[])
            .unwrap();
        assert_eq!(read_to_string(&proj, "foo.txt"), "not the turn's\n");

        // Writable, but not readable: no snapshot has what it holds.
        #[cfg(windows)]
        for how in ["rewind", "Foo.txt", "foo.txt"] {
            let (cp, t, proj, a, b) = project();
            icacls(&proj.join("foo.txt"), &["/deny", "*S-1-1-0:(RD)"]);
            let _ = match how {
                "rewind" => cp
                    .rewind(&t, &th, &a, &[(a.clone(), Some(b))], &[])
                    .map(drop),
                path => cp.revert_file(&t, &th, from_ref(&a), path),
            };
            icacls(&proj.join("foo.txt"), &["/remove:d", "*S-1-1-0"]);
            assert_eq!(
                read_to_string(&proj, "foo.txt"),
                "not the turn's\n",
                "{how}"
            );
        }
    }

    /// What the user did after a turn was cut off is not that turn's work, be it before the server
    /// was back or after.
    #[test]
    fn a_rewind_of_a_cut_off_turn_keeps_later_edits() {
        use bunshn_protocol::Request;
        for next_turn in [false, true] {
            let (data, proj) = (tmp("data"), tmp("proj"));
            let db = data.join("t.db");
            let mut s = Store::open(&db).unwrap();
            let path = proj.to_string_lossy().into_owned();
            let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            let id = p.default_thread_id;
            let store = Mutex::new(s);
            let (ctx, turn) = lock(&store).begin_turn(&id, "go").unwrap();
            snapshot_before(&store, &ctx, &turn, Instant::now() + GIT_TIMEOUT);
            write(&proj, "agent.txt", "x\n");
            drop(store);

            let store = Mutex::new(Store::open(&db).unwrap());
            if next_turn {
                // As in a database from before `recover`: only the next turn tells.
                lock(&store).cut_off.clear();
                let (ctx, turn) = lock(&store).begin_turn(&id, "more").unwrap();
                snapshot_before(&store, &ctx, &turn, Instant::now() + GIT_TIMEOUT);
                let end = Event::TurnCompleted {
                    thread_id: id.clone(),
                    turn_id: turn.clone(),
                    ok: true,
                    error: None,
                    usage: None,
                };
                let idle = Some(ThreadStatus::Idle);
                let done = lock(&store).finish_turn(
                    &id,
                    &turn,
                    true,
                    None,
                    (0, 0, 0),
                    None,
                    idle,
                    vec![end],
                );
                done.unwrap();
                let cp = lock(&store).checkpoints();
                let limit = Limit::within(GIT_TIMEOUT);
                let after = cp.snapshot(&ctx.target(), &id, &turn, "after", limit);
                let after = after.unwrap();
                let set = lock(&store).set_turn_after(&id, &turn, &after, (0, 0, 0));
                set.unwrap();
                // Too late for the turn before.
                let first = lock(&store).turns(&id).unwrap()[0].turn_id.clone();
                let set = lock(&store).set_turn_after(&id, &first, &after, (0, 0, 0));
                set.unwrap();
                assert!(!lock(&store).turns(&id).unwrap()[0].has_checkpoint);
            } else {
                recover(&store);
                assert!(lock(&store).turns(&id).unwrap()[0].has_checkpoint);
            }
            write(&proj, "user.txt", "mine\n");
            let cp = lock(&store).checkpoints();
            rewind(&store, &cp, &id, &turn).unwrap();
            assert!(!proj.join("agent.txt").exists());
            assert!(proj.join("user.txt").exists(), "next turn: {next_turn}");
        }
    }

    /// A folder that became a link has the files of another folder.
    #[test]
    fn a_revert_and_a_rewind_stay_out_of_a_linked_folder() {
        let (data, proj, outside) = (tmp("data"), tmp("proj"), tmp("outside"));
        let (cp, t, th) = (
            Checkpoints::new(&data),
            target(&proj),
            ThreadId("th".into()),
        );
        write(&proj, "old/x", "was\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "new/x", "made\n");
        write(&proj, "old/x", "changed\n");
        let b = snap(&cp, &t, "b");
        write(&outside, "x", "not ours\n");
        for dir in ["old", "new"] {
            std::fs::remove_dir_all(proj.join(dir)).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&outside, proj.join(dir)).unwrap();
            #[cfg(windows)]
            assert!(
                Command::new("cmd")
                    .args(["/c", "mklink", "/J"])
                    .arg(proj.join(dir))
                    .arg(&outside)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        for path in ["old/x", "new/x"] {
            assert!(cp.revert_file(&t, &th, from_ref(&a), path).is_err());
        }
        let _ = cp.rewind(&t, &th, &a, &[(a.clone(), Some(b)), (a.clone(), None)], &[]);
        let left = std::fs::read_to_string(outside.join("x")).unwrap();
        assert_eq!(left, "not ours\n");
    }

    #[test]
    fn revert_treats_brackets_literally() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        write(&proj, "[id].tsx", "old\n");
        write(&proj, "i.tsx", "old\n");
        let th = ThreadId("th".into());
        let a = snap(&cp, &t, "a");
        write(&proj, "[id].tsx", "new\n");
        write(&proj, "i.tsx", "mine\n");
        cp.revert_file(&t, &th, from_ref(&a), "[id].tsx").unwrap();
        let read = |p: &str| std::fs::read_to_string(proj.join(p)).unwrap();
        assert_eq!(read("[id].tsx"), "old\n");
        assert_eq!(read("i.tsx"), "mine\n");
    }

    #[test]
    fn long_diffs_are_truncated() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let cp = Checkpoints::new(&data);
        let t = Target {
            project_id: "p".into(),
            thread_id: "th".into(),
            path: proj.clone(),
            project_path: proj.clone(),
            folders: Vec::new(),
        };
        let a = snap(&cp, &t, "a");
        let big: String = (0..5000).map(|i| format!("line {i}\n")).collect();
        write(&proj, "big.txt", &big);
        let b = snap(&cp, &t, "b");
        let files = cp.diff(&t, from_ref(&a), &b).unwrap();
        let f = &files[0];
        assert!(f.truncated);
        assert_eq!(f.additions, 5000);
        assert_eq!(
            f.hunks.iter().map(|h| h.lines.len()).sum::<usize>(),
            MAX_FILE_LINES
        );
    }

    #[test]
    fn a_snapshot_waits_for_no_other_threads() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        write(&proj, "a.txt", "one\n");
        let cp = Checkpoints::new(&data);
        let t = target(&proj);
        snap(&cp, &t, "a");
        let locks = cp.locks_of("p");
        let _others = locks.shared(Instant::now()).unwrap();
        let _index = locks.index("other");
        let _busy = _index.lock().unwrap();
        snap(&cp, &t, "b");
    }

    #[test]
    fn a_late_snapshot_is_no_before_but_makes_the_next_one_fast() {
        use bunshn_protocol::Request;
        let (data, proj) = (tmp("data"), tmp("proj"));
        write(&proj, "a.txt", "one\n");
        let mut s = Store::open(&data.join("t.db")).unwrap();
        let path = proj.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let id = p.default_thread_id;
        let (ctx, turn) = s.begin_turn(&id, "go").unwrap();
        let store = Mutex::new(s);
        let cp = lock(&store).checkpoints();
        slow_files(&cp.repo(&ctx.target()).unwrap().git_dir, 4);
        write(&proj, "b.slow", "two\n");
        let begun = Instant::now();
        snapshot_before(&store, &ctx, &turn, begun + Duration::from_secs(1));
        assert!(begun.elapsed() >= Duration::from_secs(4), "it was slow");
        assert_eq!(lock(&store).turn_before(&turn), Some(None));

        // The index is warm: git does not read the file again, which would fail now.
        let config = cp.repo(&ctx.target()).unwrap().git_dir.join("config");
        let had = std::fs::read_to_string(&config).unwrap();
        let fails = "[filter \"slow\"]\n\tclean = false\n\trequired\n";
        std::fs::write(config, had + fails).unwrap();
        let limit = Limit::within(GIT_TIMEOUT);
        let next = cp.snapshot(&ctx.target(), &id, &TurnId("next".into()), "before", limit);
        assert_eq!(
            names(&cp, &ctx.target(), &next.unwrap()),
            ["a.txt", "b.slow"]
        );
    }

    #[test]
    fn a_late_snapshot_makes_way_and_shares_its_index_with_none() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        write(&proj, "a.txt", "one\n");
        snap(&cp, &t, "a");
        slow_files(&data.join("checkpoints/p.git"), 20);
        write(&proj, "b.slow", "two\n");
        let limit = Limit {
            by: Instant::now() + Duration::from_secs(1),
            late: WARM_LIMIT,
        };
        std::thread::scope(|s| {
            let late = s.spawn(|| try_snap(&cp, &t, "late", limit));
            let locks = cp.locks_of("p");
            let index = locks.index("th");
            while taken(index.try_lock()).is_some() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let begun = Instant::now();
            let second = try_snap(&cp, &t, "second", Limit::within(Duration::from_secs(2)));
            assert!(second.unwrap_err().is::<TimedOut>());
            // Tidying does not wait for it, a rewind ends it.
            cp.maintain("p", false);
            drop(locks.alone());
            assert!(begun.elapsed() < Duration::from_secs(10));
            assert!(late.join().unwrap().unwrap_err().is::<TimedOut>());
        });
    }

    /// Else every message would start another long read of a folder that is too big for one.
    #[test]
    fn a_folder_that_took_too_long_is_left_alone_for_a_while() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        write(&proj, "a.txt", "one\n");
        snap(&cp, &t, "a");
        assert_eq!(cp.late(&t), WARM_LIMIT);
        slow_files(&data.join("checkpoints/p.git"), 20);
        write(&proj, "b.slow", "two\n");
        // Too late for its turn, but no long read was given up.
        let short = Limit::within(Duration::from_secs(1));
        assert!(try_snap(&cp, &t, "b", short).is_err());
        assert_eq!(cp.late(&t), WARM_LIMIT);
        let late = Duration::from_secs(1);
        assert!(try_snap(&cp, &t, "c", Limit { late, ..short }).is_err());
        assert_eq!(cp.late(&t), Duration::ZERO);
        // A worktree of the same project is another folder.
        let path = proj.join("other");
        assert_eq!(cp.late(&Target { path, ..t }), WARM_LIMIT);
    }

    #[test]
    fn a_timeout_keeps_the_index() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        write(&proj, "a.txt", "one\n");
        snap(&cp, &t, "a");
        let index = data.join("checkpoints/p.git/bunshn-index-th");
        let had = std::fs::read(&index).unwrap();
        slow_files(&data.join("checkpoints/p.git"), 20);
        write(&proj, "b.slow", "two\n");
        let slow = try_snap(&cp, &t, "b", Limit::within(Duration::from_secs(2)));
        assert!(slow.unwrap_err().is::<TimedOut>());
        assert!(std::fs::read(&index).unwrap() == had);
        std::fs::remove_file(data.join("checkpoints/p.git/info/attributes")).unwrap();
        // The git that was killed left its lock.
        assert_eq!(names(&cp, &t, &snap(&cp, &t, "c")), ["a.txt", "b.slow"]);
    }

    /// Git writes a tree without some of the files from an index that lost its end.
    #[test]
    fn a_damaged_index_leaves_no_file_out() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        for n in 10..70 {
            write(&proj, &format!("f{n}"), &format!("{n}\n"));
        }
        let all = names(&cp, &t, &snap(&cp, &t, "a"));
        assert_eq!(all.len(), 60);
        let index = data.join("checkpoints/p.git/bunshn-index-th");
        let whole = std::fs::read(&index).unwrap();
        let len = whole.len();
        for cut in [0, 10, 500, len / 2, len - 30, len - 1] {
            std::fs::write(&index, &whole[..cut]).unwrap();
            std::fs::write(index.with_extension("lock"), &whole[..len / 3]).unwrap();
            assert_eq!(names(&cp, &t, &snap(&cp, &t, "b")), all, "cut at {cut}");
        }
    }

    #[test]
    fn tidying_makes_way() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        write(&proj, "a.txt", "one\n");
        let cp = Checkpoints::new(&data);
        snap(&cp, &target(&proj), "a");
        let git_dir = data.join("checkpoints/p.git");
        let (mark, packs) = (git_dir.join(MAINTAINED), git_dir.join("objects/pack"));
        let packed = || std::fs::read_dir(&packs).unwrap().count() > 0;
        let aged = |days: u64| {
            let then = std::time::SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
            let file = std::fs::File::options().write(true).open(&mark).unwrap();
            file.set_modified(then).unwrap();
        };
        let age = || {
            let at = std::fs::metadata(&mark).unwrap().modified().unwrap();
            at.elapsed().unwrap().as_secs() / (24 * 60 * 60)
        };
        // Not while a turn runs. It is due as soon as none does.
        cp.maintain("p", true);
        assert_eq!(age(), 1);
        std::fs::remove_file(&mark).unwrap();
        cp.maintain("p", true);
        assert!(!packed());
        // Nor while somebody waits; it stays due.
        std::fs::remove_file(&mark).unwrap();
        std::fs::write(packs.join("tmp_pack_x"), "a part").unwrap();
        let locks = cp.locks_of("p");
        locks.waiting.fetch_add(1, Ordering::SeqCst);
        cp.maintain("p", false);
        assert!(!packed() && age() == 1);
        locks.waiting.fetch_sub(1, Ordering::SeqCst);
        // The clock was wrong, and a git was killed.
        let file = std::fs::File::options().write(true).open(&mark).unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(9999);
        file.set_modified(later).unwrap();
        std::fs::write(git_dir.join("packed-refs.new"), "").unwrap();
        cp.maintain("p", false);
        assert!(packed() && git_dir.join("packed-refs").exists());
        // After a week it does it all the same.
        write(&proj, "a.txt", "two\n");
        snap(&cp, &target(&proj), "b");
        let before = std::fs::read_dir(&packs)
            .unwrap()
            .flatten()
            .map(|e| e.file_name());
        let before: Vec<_> = before.collect();
        aged(8);
        locks.waiting.fetch_add(1, Ordering::SeqCst);
        cp.maintain("p", true);
        let after = std::fs::read_dir(&packs)
            .unwrap()
            .flatten()
            .map(|e| e.file_name());
        assert_ne!(before, after.collect::<Vec<_>>());
    }

    #[test]
    fn a_turn_counts_what_its_diff_shows() {
        let (data, proj, more) = (tmp("data"), tmp("proj"), tmp("more"));
        let text = "a line\n".repeat(20);
        for (file, text) in [
            ("old.txt", &*text),
            ("gone.txt", "x\ny\n"),
            ("b.bin", "\0a"),
        ] {
            write(&proj, file, text);
        }
        write(&more, "m.txt", "one\n");
        let cp = Checkpoints::new(&data);
        let mut t = target(&proj);
        t.folders = vec![more.to_string_lossy().into_owned()];
        let a = snap(&cp, &t, "a");
        std::fs::remove_file(proj.join("old.txt")).unwrap();
        std::fs::remove_file(proj.join("gone.txt")).unwrap();
        write(&proj, "new name.txt", &format!("{text}more\n"));
        write(&proj, "b.bin", "\0b");
        write(&proj, "\u{e4}.txt", "no end");
        write(&more, "m.txt", "two\nthree\n");
        let b = snap(&cp, &t, "b");
        let files = cp.diff(&t, std::slice::from_ref(&a), &b).unwrap();
        assert!(files.iter().any(|f| f.old_path.is_some()));
        let sum = |of: fn(&FileDiff) -> u32| files.iter().map(of).sum::<u32>();
        let shown = (
            files.len() as u32,
            sum(|f| f.additions),
            sum(|f| f.deletions),
        );
        let limit = Limit::within(GIT_TIMEOUT);
        assert_eq!(cp.count(&t, &a, &b, limit).unwrap(), shown);
        assert_eq!(shown, (5, 4, 3));
    }

    fn run_rewind(cp: &Checkpoints, t: &Target, a: &str, b: &str) -> Option<String> {
        let turns = [(a.to_owned(), Some(b.to_owned()))];
        cp.rewind(t, &ThreadId("th".into()), a, &turns, &[])
            .unwrap()
    }

    /// Its own rules are in no snapshot: they say what was there, unseen.
    #[test]
    fn a_rewind_keeps_what_was_ignored_by_rules_no_snapshot_has() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        write(&proj, "venv/.gitignore", "*\n");
        write(&proj, "venv/lib/a", "mine\n");
        write(&proj, "venv/b", "mine\n");
        write(&proj, "src/.gitignore", ".gitignore\n*.env\n");
        write(&proj, "src/my.env", "mine\n");
        write(&proj, "src/main.rs", "v1\n");
        let a = snap(&cp, &t, "a");
        std::fs::remove_file(proj.join("venv/.gitignore")).unwrap();
        std::fs::remove_file(proj.join("src/.gitignore")).unwrap();
        write(&proj, "src/new.rs", "made\n");
        let b = snap(&cp, &t, "b");
        for path in ["venv/b", "venv/lib/a", "src/my.env"] {
            let done = cp.revert_file(&t, &ThreadId("th".into()), from_ref(&a), path);
            assert!(done.is_err(), "{path}");
        }
        let left = run_rewind(&cp, &t, &a, &b).unwrap();
        for path in ["venv/b", "venv/lib/a", "src/my.env"] {
            assert_eq!(read_to_string(&proj, path), "mine\n");
            assert!(left.contains(path), "{left}");
        }
        // Beside them, what the turn made still goes.
        assert!(!proj.join("src/new.rs").exists());
    }

    /// Each thread's index keeps the case it first saw.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn another_threads_change_under_a_name_in_another_case_stays() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        let other = Target {
            thread_id: "other".into(),
            ..t.clone()
        };
        write(&proj, "Foo.txt", "v1\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "Foo.txt", "mine\n");
        let b = snap(&cp, &t, "b");
        std::fs::rename(proj.join("Foo.txt"), proj.join("foo.txt")).unwrap();
        let before = snap(&cp, &other, "c");
        write(&proj, "foo.txt", "theirs\n");
        let beside = Beside {
            who: "B".into(),
            before,
            after: Some(snap(&cp, &other, "d")),
            same_tree: true,
        };
        let turns = [(a.clone(), Some(b))];
        let done = cp.rewind(&t, &ThreadId("th".into()), &a, &turns, &[beside]);
        assert!(done.is_err(), "{done:?}");
        assert_eq!(read_to_string(&proj, "foo.txt"), "theirs\n");
    }

    /// Open in a program that lets others read it, but not replace or delete it. Here the copy
    /// the turn made is the only one of the old text.
    #[cfg(windows)]
    #[test]
    fn a_rewind_changes_nothing_while_a_file_of_it_is_held_open() {
        use std::os::windows::fs::OpenOptionsExt;
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        write(&proj, "conf", "mine\n");
        write(&proj, "z.txt", "v1\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "conf.bak", "mine\n");
        write(&proj, "conf", "new\n");
        write(&proj, "z.txt", "v2\n");
        let b = snap(&cp, &t, "b");
        let turns = [(a.clone(), Some(b))];
        for held in ["conf", "conf.bak"] {
            let mut open = std::fs::File::options();
            let open = open.read(true).share_mode(1).open(proj.join(held)).unwrap();
            let done = cp.rewind(&t, &ThreadId("th".into()), &a, &turns, &[]);
            drop(open);
            let why = done.unwrap_err().to_string();
            assert!(why.starts_with(&format!("{held} is open")), "{why}");
            assert_eq!(read_to_string(&proj, "z.txt"), "v2\n");
            assert_eq!(read_to_string(&proj, "conf.bak"), "mine\n");
        }
    }

    /// What only shows when it is tried: a program that runs.
    #[cfg(windows)]
    #[test]
    fn a_rewind_that_cannot_bring_all_back_deletes_nothing() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let ping = std::fs::read(system.join("System32/ping.exe")).unwrap();
        write(&proj, "run.exe", "not a program yet\n");
        write(&proj, "z.txt", "v1\n");
        let a = snap(&cp, &t, "a");
        std::fs::write(proj.join("run.exe"), ping).unwrap();
        write(&proj, "z.txt", "v2\n");
        write(&proj, "made.txt", "made\n");
        let b = snap(&cp, &t, "b");
        let mut running = Command::new(proj.join("run.exe"));
        running
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null());
        let mut running = running.spawn().unwrap();
        let turns = [(a.clone(), Some(b))];
        let done = cp.rewind(&t, &ThreadId("th".into()), &a, &turns, &[]);
        let _ = running.kill();
        let _ = running.wait();
        let left = done.unwrap().unwrap();
        assert!(left.contains("in another program: run.exe."), "{left}");
        assert!(left.contains("only copy: made.txt."), "{left}");
        assert_eq!(read_to_string(&proj, "z.txt"), "v1\n");
        assert!(proj.join("made.txt").exists());
    }

    /// The file the turn moved is the only copy while its old place is a link.
    #[test]
    fn a_rewind_does_not_delete_what_stands_for_a_file_behind_a_link() {
        for edited in [false, true] {
            let (data, proj) = (tmp("data"), tmp("proj"));
            let (cp, t) = (Checkpoints::new(&data), target(&proj));
            write(&proj, "d/y", "mine\n");
            let a = snap(&cp, &t, "a");
            std::fs::rename(proj.join("d"), proj.join("e")).unwrap();
            if edited {
                write(&proj, "e/y", "edited\n");
            }
            junction(&proj.join("d"), &proj.join("e"));
            let b = snap(&cp, &t, "b");
            let done = cp.revert_file(&t, &ThreadId("th".into()), from_ref(&a), "e/y");
            // Elsewhere the link is an entry, and gives way to the folder.
            if cfg!(windows) {
                assert!(done.is_err() || edited);
                assert!(run_rewind(&cp, &t, &a, &b).is_some());
                assert!(proj.join("e/y").exists(), "edited {edited}");
            }
        }
    }

    /// A repository's own files are not the turn's, though no snapshot has them.
    #[test]
    fn a_rewind_keeps_the_files_of_repositories() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        // Right inside, all ignored by its own rules.
        write(&proj, "app/.gitignore", "*\n");
        write(&proj, "app/s/x", "mine\n");
        git(&proj.join("app"), &["init", "-q"]);
        // Further down, which the snapshot holds only as a link.
        write(&proj, "a/b/f", "v1\n");
        git(&proj.join("a/b"), &["init", "-q"]);
        git(&proj.join("a/b"), &["add", "-A"]);
        git(&proj.join("a/b"), &["commit", "-qm", "x"]);
        write(&proj, "a/b/not-committed", "mine\n");
        let a = snap(&cp, &t, "a");
        std::fs::remove_file(proj.join("app/.gitignore")).unwrap();
        std::fs::rename(proj.join("a/b/.git"), proj.join("a/.was")).unwrap();
        write(&proj, "a/.gitignore", ".was/\n");
        let b = snap(&cp, &t, "b");
        run_rewind(&cp, &t, &a, &b);
        for file in ["app/s/x", "a/b/f", "a/b/not-committed"] {
            assert!(proj.join(file).exists(), "{file}");
        }
    }

    /// Neither a commit in a repository further down nor an empty new one is a reason to keep
    /// what a turn made.
    #[test]
    fn repositories_do_not_keep_what_a_turn_made() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        let commit = |dir: &Path| {
            git(dir, &["add", "-A"]);
            git(dir, &["commit", "-qm", "x"]);
        };
        write(&proj, "a/b/f", "v1\n");
        git(&proj.join("a/b"), &["init", "-q"]);
        commit(&proj.join("a/b"));
        std::fs::create_dir_all(proj.join("app/src")).unwrap();
        git(&proj.join("app"), &["init", "-q"]);
        let a = snap(&cp, &t, "a");
        write(&proj, "a/b/f", "v2\n");
        commit(&proj.join("a/b"));
        write(&proj, "made", "x\n");
        write(&proj, "app/src/made", "x\n");
        let b = snap(&cp, &t, "b");
        run_rewind(&cp, &t, &a, &b);
        assert!(!proj.join("made").exists() && !proj.join("app/src/made").exists());
    }

    /// Makes `link` lead to the folder `to`: a junction on Windows, which needs no rights.
    fn junction(link: &Path, to: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        #[cfg(windows)]
        {
            let mut cmd = Command::new("cmd");
            cmd.args(["/c", "mklink", "/J"]).arg(link).arg(to);
            assert!(cmd.output().unwrap().status.success());
        }
    }

    #[test]
    fn a_turn_that_made_a_link_is_rewound_without_going_through_it() {
        let (data, proj, outside) = (tmp("data"), tmp("proj"), tmp("outside"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        write(&outside, "k", "not ours\n");
        write(&proj, "a.txt", "v1\n");
        write(&proj, "src/in", "v1\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "a.txt", "v2\n");
        junction(&proj.join("out"), &outside);
        junction(&proj.join("again"), &proj.join("src"));
        let b = snap(&cp, &t, "b");
        let left = run_rewind(&cp, &t, &a, &b);
        assert_eq!(read_to_string(&proj, "a.txt"), "v1\n");
        assert_eq!(read_to_string(&outside, "k"), "not ours\n");
        assert_eq!(read_to_string(&proj, "src/in"), "v1\n");
        // Git on Windows takes a junction for a folder, elsewhere a link is an entry of its own.
        if cfg!(windows) {
            let left = left.unwrap();
            assert!(left.contains(": again, out."), "{left}");
        }
    }

    /// Windows may also have a link to a folder that is not a junction. Needs developer mode.
    #[cfg(windows)]
    #[test]
    fn a_turn_that_made_a_folder_symlink_is_rewound() {
        let (data, proj, outside) = (tmp("data"), tmp("proj"), tmp("outside"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        write(&outside, "k", "not ours\n");
        write(&proj, "a.txt", "v1\n");
        let a = snap(&cp, &t, "a");
        write(&proj, "a.txt", "v2\n");
        if std::os::windows::fs::symlink_dir(&outside, proj.join("out")).is_err() {
            return;
        }
        let b = snap(&cp, &t, "b");
        run_rewind(&cp, &t, &a, &b);
        assert_eq!(read_to_string(&proj, "a.txt"), "v1\n");
        assert_eq!(read_to_string(&outside, "k"), "not ours\n");
    }

    /// The index must not keep both names.
    #[test]
    fn a_rename_that_was_rewound_shows_the_file_once() {
        let (data, proj) = (tmp("data"), tmp("proj"));
        let (cp, t) = (Checkpoints::new(&data), target(&proj));
        let th = ThreadId("th".into());
        for (n, by_file) in [false, true].into_iter().enumerate() {
            let (old, new) = (format!("Foo{n}"), format!("foo{n}"));
            write(&proj, &old, "v1\n");
            let a = snap(&cp, &t, "a");
            std::fs::rename(proj.join(&old), proj.join(&new)).unwrap();
            // As a fresh index sees it: git keeps the old name otherwise.
            std::fs::remove_file(cp.repo(&t).unwrap().index).unwrap();
            let b = snap(&cp, &t, "b");
            if by_file {
                cp.revert_file(&t, &th, from_ref(&a), &old).unwrap();
                cp.revert_file(&t, &th, from_ref(&a), &new).unwrap();
            } else {
                run_rewind(&cp, &t, &a, &b);
            }
            write(&proj, &old, "v3\n");
            let c = snap(&cp, &t, "c");
            let all = names(&cp, &t, &c);
            let of = all.iter().filter(|f| f.eq_ignore_ascii_case(&old));
            assert_eq!(of.count(), 1, "by file {by_file}: {all:?}");
        }
    }

    #[test]
    fn a_snapshot_reads_the_whole_list_of_links_or_stops() {
        let dir = crate::temp::temp_dir("links");
        let git_dir = dir.join("shadow.git");
        std::fs::create_dir_all(&dir).unwrap();
        let init = ["init", "-q", "--bare", "shadow.git"];
        assert!(crate::git::run_git(&dir, &init, GIT_TIMEOUT).unwrap().ok);
        let repo = Repo {
            index: git_dir.join("index"),
            work_tree: dir.clone(),
            quiet: crate::git::Quiet::unasked(&dir).unwrap(),
            git_dir,
            limit: None,
        };
        let long = "p/".repeat(2000);
        let entries: String = (0..4500)
            .map(|n| format!("100644 {} 0\t{long}{n}\0", "1".repeat(40)))
            .collect();
        let args = ["update-index", "-z", "--index-info"];
        assert!(repo.git(&args, Some(entries.as_bytes())).unwrap().ok);
        assert!(repo.leave_nested().is_err());
    }
}
