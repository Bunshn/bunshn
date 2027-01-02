//! Stashes: all uncommitted changes of a checkout, put away and brought back byte for byte.
//!
//! They live in a small git repository per project, `<data>/stashes/<project>.git`, that borrows
//! nothing: a stash outlives its thread's checkpoints, its worktree, its branch and the user's own
//! `git gc`. Git's own stash list is never used, as all worktrees share it.
//!
//! Files are kept as they are on disk, without git's line ending or other filters. Nothing is
//! deleted before its copy was read back, and nothing is written over a file that has changed.
//! Both [`Vault::clear`] and [`Vault::restore`] can be run again after they were cut off.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

use anyhow::{Context, Result, bail};
use bunshn_protocol::{DirtyFile, DirtyStatus, FileDiff};
use serde::{Deserialize, Serialize};

use crate::{
    checkpoint::{IDENT, MAX_OUTPUT, MAX_TOTAL_BYTES, Output, parse_diff, remove_file, run_with},
    git::{self, LOCAL, Quiet},
    merge::Copies,
};

const LINK: &str = "120000";
const NO_ID: &str = "0000000000000000000000000000000000000000";

/// A file in git: its mode and the id of its content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Side {
    mode: String,
    id: String,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    path: String,
    /// In the last commit and in the index, as git has them.
    head: Option<Side>,
    index: Option<Side>,
    /// On disk; the id is of the bytes there. `None` for a deleted file.
    work: Option<Side>,
    /// The bytes the file of the last commit has on disk.
    base: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    /// The commit it was taken on.
    commit: String,
    entries: Vec<Entry>,
    /// Only some of the changed files were asked for.
    #[serde(default)]
    some: bool,
}

/// How [`Vault::restore`] ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Back {
    Done,
    /// Nothing was touched.
    Conflicts(Vec<String>),
}

/// A file of a stash after [`Vault::lay_out`].
pub struct Laid {
    pub path: String,
    /// The places to solve; 0 when all of it is back.
    pub places: u32,
    /// There are no lines to choose from: the checkout's own version stays until one is chosen.
    pub whole: bool,
}

pub struct Vault {
    git_dir: PathBuf,
    quiet: OnceLock<Quiet>,
}

/// One at a time: a deletion clears up what nothing refers to.
static AT_WORK: Mutex<()> = Mutex::new(());

/// A folder that goes with it.
struct Scratch(PathBuf);

impl Scratch {
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn plain(path: &Path) -> String {
    let p = path.to_string_lossy();
    p.strip_prefix(r"\\?\").unwrap_or(&p).replace('\\', "/")
}

pub(crate) fn done(out: Output, what: &str) -> Result<Output> {
    if !out.ok {
        bail!("git {what}: {}", out.stderr.trim());
    }
    // What is longer was cut off.
    if out.stdout.len() >= MAX_OUTPUT {
        bail!("git {what}: too many files");
    }
    Ok(out)
}

/// Git in the user's repository, without its hooks.
fn user(cwd: &Path, args: &[&str], index: Option<&Path>, stdin: Option<&[u8]>) -> Result<Output> {
    let quiet = Quiet::of(cwd)?;
    let mut cmd = git::command(cwd, &[&quiet.args()[..], args].concat());
    quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    done(run_with(cmd, stdin, LOCAL)?, args[0])
}

/// The top folder of the checkout `cwd` is in: git names files from there.
pub fn top(cwd: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(git::ok(
        cwd,
        &["rev-parse", "--show-toplevel"],
    )?))
}

/// What a stash of the checkout would hold. An untracked repository inside it is not part of
/// that, and stays where it is; one that git links to and that has changes is an error if
/// `strict`, as nothing here could keep them.
fn changes(root: &Path, strict: bool) -> Result<Vec<Entry>> {
    crate::git_trust::check_inside(root)?;
    let args = [
        "status",
        "--porcelain=v2",
        "-z",
        "--untracked-files=all",
        "--no-renames",
        "--ignore-submodules=none",
    ];
    let out = user(root, &args, None, None)?;
    let mut entries = Vec::new();
    for line in out.stdout.split(|b| *b == 0).filter(|l| !l.is_empty()) {
        let Ok(line) = std::str::from_utf8(line) else {
            let name = String::from_utf8_lossy(line);
            bail!("a file's name is not readable text: {name}");
        };
        let entry = if let Some(path) = line.strip_prefix("? ") {
            if path.ends_with('/') {
                continue;
            }
            Entry {
                path: path.to_owned(),
                head: None,
                index: None,
                work: Some(Side {
                    mode: "100644".to_owned(),
                    id: String::new(),
                }),
                base: None,
            }
        } else if line.starts_with("1 ") {
            // 1 XY sub mH mI mW hH hI path
            let f: Vec<&str> = line.splitn(9, ' ').collect();
            let [_, _, sub, mh, mi, mw, hh, hi, path] = f[..] else {
                bail!("git status: {line}");
            };
            if sub.starts_with('S') {
                if !strict {
                    continue;
                }
                bail!("the repository {path} inside this one has changes; commit them first");
            }
            let side = |mode: &str, id: &str| {
                let there = mode != "000000" && !id.bytes().all(|b| b == b'0');
                there.then(|| Side {
                    mode: mode.to_owned(),
                    id: id.to_owned(),
                })
            };
            Entry {
                path: path.to_owned(),
                head: side(mh, hh),
                index: side(mi, hi),
                work: (mw != "000000").then(|| Side {
                    mode: mw.to_owned(),
                    id: String::new(),
                }),
                base: None,
            }
        } else if line.starts_with("u ") {
            bail!("a merge has left conflicts here; solve them first");
        } else {
            continue;
        };
        if entry.path.contains('\n') {
            bail!("a file's name has a line break in it: {}", entry.path);
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// The changed files, as a stash of the checkout would have them.
pub fn changed(root: &Path) -> Result<Vec<DirtyFile>> {
    let file = |e: Entry| DirtyFile {
        status: match (&e.head, &e.index, &e.work) {
            (_, _, None) => DirtyStatus::Deleted,
            (None, None, _) => DirtyStatus::Untracked,
            (None, ..) => DirtyStatus::Added,
            _ => DirtyStatus::Modified,
        },
        staged: e.index != e.head,
        path: e.path,
    };
    Ok(changes(root, false)?.into_iter().map(file).collect())
}

/// `paths` as the commit or tree `of` has them.
fn in_tree(root: &Path, of: &str, paths: &[&str]) -> Result<HashMap<String, Side>> {
    let mut found = HashMap::new();
    let mut rest = paths;
    while !rest.is_empty() {
        // A command line holds 32 KB on Windows.
        let mut size = 0;
        let fits = |p: &&&str| {
            size += p.len() + 3;
            size < 20_000
        };
        let n = rest.iter().take_while(fits).count().max(1);
        let args = [&["ls-tree", "-z", "--full-tree", of, "--"][..], &rest[..n]].concat();
        let out = user(root, &args, None, None)?;
        for line in out.stdout.split(|b| *b == 0).filter(|l| !l.is_empty()) {
            let line = String::from_utf8_lossy(line);
            let Some((meta, path)) = line.split_once('\t') else {
                continue;
            };
            let mut meta = meta.split(' ');
            let (Some(mode), Some(_), Some(id)) = (meta.next(), meta.next(), meta.next()) else {
                continue;
            };
            let side = Side {
                mode: mode.to_owned(),
                id: id.to_owned(),
            };
            found.insert(path.to_owned(), side);
        }
        rest = &rest[n..];
    }
    Ok(found)
}

fn index_lines<'a>(sides: impl Iterator<Item = (&'a str, Option<&'a Side>)>) -> Vec<u8> {
    let line = |(path, side): (&str, Option<&Side>)| match side {
        Some(s) => format!("{} {}\t{path}\0", s.mode, s.id),
        None => format!("0 {NO_ID}\t{path}\0"),
    };
    sides.map(line).collect::<String>().into_bytes()
}

const INDEX_INFO: [&str; 4] = ["update-index", "--add", "-z", "--index-info"];

/// Put a file with the bytes of `from` at `to`.
pub(crate) fn put(from: &Path, to: &Path, mode: &str) -> Result<()> {
    let parent = to.parent().context("no folder")?;
    std::fs::create_dir_all(parent)?;
    let was_link = std::fs::symlink_metadata(to).is_ok_and(|m| m.is_symlink());
    if was_link || mode == LINK {
        let _ = std::fs::remove_file(to);
    }
    if mode == LINK {
        let target = std::fs::read(from)?;
        if link(&target, to).is_ok() {
            return Ok(());
        }
    }
    // Not `fs::copy`, which would bring the permissions along too.
    let mut out = std::fs::File::create(to)?;
    std::io::copy(&mut std::fs::File::open(from)?, &mut out)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perm = out.metadata()?.permissions();
        let run = if mode == "100755" {
            perm.mode() | ((perm.mode() & 0o444) >> 2)
        } else {
            perm.mode() & !0o111
        };
        perm.set_mode(run);
        out.set_permissions(perm)?;
    }
    out.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn link(target: &[u8], at: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), at)
}

/// Without the right to make links git keeps them as files that hold the target, and so does
/// this when it fails.
#[cfg(windows)]
fn link(target: &[u8], at: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(String::from_utf8_lossy(target).as_ref(), at)
}

/// What tells that a file was written to: when, its size, and whether it is a file. `None` where
/// there is nothing.
type Stamp = Option<(SystemTime, u64, bool)>;

fn stamp(path: &Path) -> Stamp {
    let m = std::fs::symlink_metadata(path).ok()?;
    let at = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    Some((at, m.len(), m.is_file()))
}

fn stamps<'a>(root: &Path, paths: &[&'a str]) -> HashMap<&'a str, Stamp> {
    paths.iter().map(|p| (*p, stamp(&root.join(p)))).collect()
}

/// Whether nobody wrote to the file since `was`. The user's editor does not wait for us.
fn untouched(root: &Path, path: &str, was: Stamp) -> bool {
    let now = stamp(&root.join(path));
    // A folder that stood there is empty by now, or gone.
    now == was || (now.is_none() && was.is_some_and(|s| !s.2))
}

/// Whether anything but `leaving` is in the folder `dir` of `root`.
fn holds_more(root: &Path, dir: &str, leaving: &HashSet<&str>) -> bool {
    let Ok(list) = std::fs::read_dir(root.join(dir)) else {
        return true;
    };
    list.flatten().any(|e| {
        let path = format!("{dir}/{}", e.file_name().to_string_lossy());
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            holds_more(root, &path, leaving)
        } else {
            !leaving.contains(path.as_str())
        }
    })
}

impl Vault {
    pub fn new(data_dir: &Path, project_id: &str) -> Self {
        let dir = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_owned());
        Self {
            git_dir: dir.join("stashes").join(format!("{project_id}.git")),
            quiet: OnceLock::new(),
        }
    }

    fn scratch(&self) -> Result<Scratch> {
        let dir = Scratch(self.git_dir.join(format!("tmp-{}", uuid::Uuid::now_v7())));
        std::fs::create_dir_all(&dir.0)?;
        Ok(dir)
    }

    #[allow(clippy::disallowed_methods)]
    fn cmd(&self, cwd: &Path, args: &[&str], index: Option<&Path>) -> Result<Command> {
        let quiet = match self.quiet.get() {
            Some(quiet) => quiet,
            None => {
                let quiet = Quiet::of(&self.git_dir)?;
                self.quiet.get_or_init(|| quiet)
            }
        };
        let mut cmd = Command::new("git");
        for set in [
            "core.autocrlf=false",
            "core.quotepath=false",
            "core.longpaths=true",
            "core.fsync=all",
            "gc.auto=0",
        ] {
            cmd.args(["-c", set]);
        }
        cmd.args(quiet.args())
            .args(args)
            .current_dir(cwd)
            .env("GIT_DIR", &self.git_dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .envs(IDENT);
        quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
        if let Some(index) = index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        Ok(cmd)
    }

    fn git(&self, args: &[&str], index: Option<&Path>, stdin: Option<&[u8]>) -> Result<String> {
        let out = run_with(self.cmd(&self.git_dir, args, index)?, stdin, LOCAL)?;
        Ok(done(out, args[0])?.text())
    }

    #[allow(clippy::disallowed_methods)]
    fn init(&self) -> Result<()> {
        if self.git_dir.join("HEAD").exists() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.git_dir)?;
        let mut cmd = Command::new("git");
        // No template: it could bring hooks.
        cmd.args(["init", "--bare", "-q", "--template="])
            .arg(&self.git_dir);
        done(run_with(cmd, None, LOCAL)?, "init").map(drop)
    }

    /// The ids of the bytes of `paths` below `dir`, in the same order; with `keep` they are stored
    /// too. `None` where there is no file.
    fn ids(&self, dir: &Path, paths: &[&str], keep: bool) -> Result<Vec<Option<String>>> {
        let mut args = vec!["hash-object", "--no-filters"];
        if keep {
            args.push("-w");
        }
        let mut ids = vec![None; paths.len()];
        let mut files = Vec::new();
        for (n, path) in paths.iter().enumerate() {
            let full = dir.join(path);
            match std::fs::symlink_metadata(&full) {
                Ok(m) if m.is_symlink() => {
                    let target = std::fs::read_link(&full)?;
                    let target = target.to_string_lossy();
                    let one = [&args[..], &["--stdin"]].concat();
                    ids[n] = Some(self.git(&one, None, Some(target.as_bytes()))?);
                }
                Ok(m) if m.is_file() => files.push(n),
                _ => {}
            }
        }
        if files.is_empty() {
            return Ok(ids);
        }
        args.push("--stdin-paths");
        // A name that begins with a quote would be taken as quoted.
        let names: String = files.iter().map(|n| format!("./{}\n", paths[*n])).collect();
        let out = run_with(self.cmd(dir, &args, None)?, Some(names.as_bytes()), LOCAL)?;
        let out = done(out, "hash-object")?.text();
        let got: Vec<&str> = out.lines().collect();
        if got.len() != files.len() {
            bail!("git hash-object: a file has gone");
        }
        for (n, id) in files.into_iter().zip(got) {
            ids[n] = Some(id.to_owned());
        }
        Ok(ids)
    }

    /// Write each blob to its file. All in one go, and none is held in memory.
    fn extract(&self, blobs: &[(&str, PathBuf)]) -> Result<()> {
        if blobs.is_empty() {
            return Ok(());
        }
        let mut cmd = self.cmd(&self.git_dir, &["cat-file", "--batch"], None)?;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let flags = crate::job::console_flags(cmd.get_program());
            cmd.creation_flags(flags);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().context("no pipe")?;
        let ask: String = blobs.iter().map(|(id, _)| format!("{id}\n")).collect();
        let asking = std::thread::spawn(move || stdin.write_all(ask.as_bytes()));
        let mut out = BufReader::new(child.stdout.take().context("no pipe")?);
        let mut read = || -> Result<()> {
            for (id, file) in blobs {
                let mut head = String::new();
                out.read_line(&mut head)?;
                let size = head.trim_end().strip_prefix(&format!("{id} blob "));
                let size: u64 = size
                    .and_then(|s| s.parse().ok())
                    .with_context(|| format!("the stash cannot be read: {}", head.trim()))?;
                std::fs::create_dir_all(file.parent().context("no folder")?)?;
                let mut to = std::fs::File::create(file)?;
                if std::io::copy(&mut (&mut out).take(size), &mut to)? != size {
                    bail!("the stash cannot be read: it ends early");
                }
                out.read_exact(&mut [0])?;
            }
            Ok(())
        };
        let res = read();
        if res.is_err() {
            let _ = child.kill();
        }
        let _ = child.wait();
        let _ = asking.join();
        res
    }

    fn manifest(&self, id: &str) -> Result<Manifest> {
        let out = self.git(
            &["cat-file", "blob", &format!("refs/stashes/{id}:manifest")],
            None,
            None,
        )?;
        Ok(serde_json::from_str(&out)?)
    }

    #[cfg(test)]
    pub fn save(&self, id: &str, cwd: &Path) -> Result<Option<u32>> {
        self.save_of(id, cwd, None)
    }

    /// Copy every uncommitted change of the checkout, or `only` these files, into the vault as
    /// `id`, and read it back. Nothing is changed in the checkout. How many files, `None` if there
    /// are none.
    pub fn save_of(
        &self,
        id: &str,
        cwd: &Path,
        only: Option<&BTreeSet<String>>,
    ) -> Result<Option<u32>> {
        let _one = AT_WORK.lock().unwrap_or_else(|p| p.into_inner());
        let root = top(cwd)?;
        let commit = git::ok(&root, &["rev-parse", "--verify", "HEAD^{commit}"])
            .context("there is no commit yet to stash on")?;
        let mut entries = changes(&root, true)?;
        if let Some(only) = only {
            entries.retain(|e| only.contains(&e.path));
        }
        if entries.is_empty() {
            return Ok(None);
        }
        self.init()?;
        let tmp = self.scratch()?;

        // On disk.
        let paths: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let ids = self.ids(&root, &paths, true)?;
        for (e, id) in entries.iter_mut().zip(ids) {
            match (&mut e.work, id) {
                (Some(work), Some(id)) => {
                    work.id = id;
                    let full = root.join(&e.path);
                    if std::fs::symlink_metadata(&full)?.is_symlink() {
                        work.mode = LINK.to_owned();
                    }
                    #[cfg(unix)]
                    if e.head.is_none() && e.index.is_none() && work.mode != LINK {
                        use std::os::unix::fs::PermissionsExt;
                        if std::fs::metadata(&full)?.permissions().mode() & 0o100 != 0 {
                            work.mode = "100755".to_owned();
                        }
                    }
                }
                (None, None) => {}
                _ => bail!("{} changed meanwhile; try again", e.path),
            }
        }

        // As the last commit has them, with the bytes they get on disk.
        let known: Vec<&str> = (entries.iter())
            .filter(|e| e.head.is_some())
            .map(|e| e.path.as_str())
            .collect();
        if !known.is_empty() {
            let index = tmp.path("head");
            user(&root, &["read-tree", "HEAD"], Some(&index), None)?;
            let prefix = format!("--prefix={}/", plain(&tmp.path("base")));
            let names: String = known.iter().map(|p| format!("{p}\0")).collect();
            let args = ["checkout-index", "-q", "-f", &prefix, "-z", "--stdin"];
            user(&root, &args, Some(&index), Some(names.as_bytes()))?;
            let ids = self.ids(&tmp.path("base"), &known, true)?;
            let ids: HashMap<String, Option<String>> =
                known.iter().map(|p| (*p).to_owned()).zip(ids).collect();
            for e in &mut entries {
                e.base = ids.get(&e.path).cloned().flatten();
                if e.head.is_some() && e.base.is_none() {
                    bail!("git did not give {} as it was committed", e.path);
                }
            }
        }

        // What is staged: git's own objects, copied over.
        let staged: String = (entries.iter())
            .filter_map(|e| e.index.as_ref().filter(|i| Some(*i) != e.head.as_ref()))
            .map(|i| format!("{}\n", i.id))
            .collect();
        if !staged.is_empty() {
            let packs = self.git_dir.join("objects").join("pack");
            std::fs::create_dir_all(&packs)?;
            let to = plain(&packs.join("pack"));
            let args = ["pack-objects", "-q", &to];
            user(&root, &args, None, Some(staged.as_bytes()))?;
        }

        let tree = |name: &str, side: &dyn Fn(&Entry) -> Option<Side>| -> Result<String> {
            let index = tmp.path(name);
            let sides: Vec<(&str, Side)> = (entries.iter())
                .filter_map(|e| Some((e.path.as_str(), side(e)?)))
                .collect();
            let lines = index_lines(sides.iter().map(|(p, s)| (*p, Some(s))));
            self.git(&INDEX_INFO, Some(&index), Some(&lines))?;
            self.git(&["write-tree"], Some(&index), None)
        };
        let base = tree("t1", &|e| {
            Some(Side {
                mode: e.head.as_ref()?.mode.clone(),
                id: e.base.clone()?,
            })
        })?;
        let work = tree("t2", &|e| e.work.clone())?;
        let index = tree("t3", &|e| {
            e.index.clone().filter(|i| Some(i) != e.head.as_ref())
        })?;
        let files = entries.len() as u32;
        let manifest = serde_json::to_vec(&Manifest {
            commit,
            entries,
            some: only.is_some(),
        })?;
        let store = ["hash-object", "-w", "--stdin"];
        let manifest = self.git(&store, None, Some(&manifest))?;
        let all = format!(
            "040000 tree {base}\tbase\n040000 tree {index}\tindex\n\
             100644 blob {manifest}\tmanifest\n040000 tree {work}\twork\n"
        );
        let all = self.git(&["mktree"], None, Some(all.as_bytes()))?;
        let commit = self.git(&["commit-tree", &all, "-m", "stash"], None, None)?;
        // Reads all of it and checks each file against its id.
        self.git(
            &["fsck", "--no-dangling", "--no-progress", &commit],
            None,
            None,
        )
        .context("the stash could not be read back")?;
        let name = format!("refs/stashes/{id}");
        self.git(&["update-ref", &name, &commit], None, None)?;
        Ok(Some(files))
    }

    /// Take the changes of stash `id` out of the checkout it was just made of. `false`, with
    /// nothing touched, when a file has changed since.
    pub fn clear(&self, id: &str, cwd: &Path) -> Result<bool> {
        self.clear_after(id, cwd, || ())
    }

    /// `meanwhile` is what goes on after the files were compared: something, in a test.
    fn clear_after(&self, id: &str, cwd: &Path, meanwhile: impl FnOnce()) -> Result<bool> {
        let root = top(cwd)?;
        let manifest = self.manifest(id)?;
        let kept = &manifest.entries;
        let paths: Vec<&str> = kept.iter().map(|e| e.path.as_str()).collect();
        // Before anything is read of them.
        let stamps = stamps(&root, &paths);
        let same = self.as_kept(&manifest, &root)?;
        meanwhile();
        let mine = |e: &Entry| untouched(&root, &e.path, stamps[e.path.as_str()]);
        if !same || !kept.iter().all(mine) {
            return Ok(false);
        }
        let left = Self::reset(&root, &kept.iter().collect::<Vec<_>>(), mine)?;
        if !left.is_empty() {
            bail!("{} changed meanwhile", left.join(", "));
        }
        Ok(true)
    }

    /// Whether the changes of the checkout are those of stash `id`, byte for byte.
    pub fn is_in(&self, id: &str, cwd: &Path) -> Result<bool> {
        self.as_kept(&self.manifest(id)?, &top(cwd)?)
    }

    fn as_kept(&self, manifest: &Manifest, root: &Path) -> Result<bool> {
        let kept = &manifest.entries;
        let paths: Vec<&str> = kept.iter().map(|e| e.path.as_str()).collect();
        let mut now = changes(root, true)?;
        if manifest.some {
            now.retain(|e| paths.contains(&e.path.as_str()));
        }
        let ids = self.ids(root, &paths, false)?;
        let bare = |e: &Entry| (e.path.clone(), e.head.clone(), e.index.clone());
        Ok(now.iter().map(bare).eq(kept.iter().map(bare))
            && (kept.iter().zip(&ids)).all(|(e, id)| e.work.as_ref().map(|w| &w.id) == id.as_ref()))
    }

    /// Put `entries` back to how the last commit has them, each if it is still `mine` just before.
    /// Those that are not are left alone, and returned.
    fn reset(
        root: &Path,
        entries: &[&Entry],
        mine: impl Fn(&Entry) -> bool,
    ) -> Result<Vec<String>> {
        let mut left = Vec::new();
        let mut check = |e: &Entry| {
            let ok = mine(e);
            if !ok {
                left.push(e.path.clone());
            }
            ok
        };
        let (mut known, mut new): (Vec<&Entry>, Vec<&Entry>) =
            entries.iter().partition(|e| e.head.is_some());
        new.retain(|e| check(e));
        let staged: Vec<_> = new.iter().filter(|e| e.index.is_some()).collect();
        if !staged.is_empty() {
            let lines = index_lines(staged.iter().map(|e| (e.path.as_str(), None)));
            user(root, &INDEX_INFO, None, Some(&lines))?;
        }
        // First, as a new file can be where a folder was.
        for e in &new {
            if check(e) {
                remove_file(root, &e.path)?;
            }
        }
        known.retain(|e| check(e));
        if !known.is_empty() {
            let names: String = known.iter().map(|e| format!("{}\0", e.path)).collect();
            let args = [
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ];
            user(root, &args, None, Some(names.as_bytes()))?;
        }
        Ok(left)
    }

    /// Undo a [`Self::restore`] that stopped: `touched` are the files it wrote or deleted, each
    /// with its stamp after that, or without one if that was cut off. Before, all were as in
    /// `head`. What somebody wrote to since is left alone, and returned.
    fn take_back(
        root: &Path,
        head: &HashMap<String, Side>,
        touched: &[(&Entry, Option<Stamp>)],
    ) -> Result<Vec<String>> {
        let after: HashMap<&str, Option<Stamp>> = (touched.iter())
            .map(|(e, s)| (e.path.as_str(), *s))
            .collect();
        let undo: Vec<Entry> = (touched.iter())
            .map(|(e, _)| Entry {
                head: head.get(&e.path).cloned(),
                ..(*e).clone()
            })
            .collect();
        Self::reset(root, &undo.iter().collect::<Vec<_>>(), |e| {
            after[e.path.as_str()].is_none_or(|was| untouched(root, &e.path, was))
        })
    }

    /// Bring stash `id` back into the checkout. `begin` runs once it is clear that all of it can
    /// be, before the first file is written. The stash itself stays: see [`Self::forget`].
    #[allow(clippy::disallowed_methods)]
    pub fn restore(
        &self,
        id: &str,
        cwd: &Path,
        begin: impl FnOnce() -> Result<()>,
    ) -> Result<Back> {
        enum Do {
            Nothing,
            Delete,
            Write(PathBuf, String),
        }
        let _one = AT_WORK.lock().unwrap_or_else(|p| p.into_inner());
        let root = top(cwd)?;
        let kept = self.manifest(id)?.entries;
        let tmp = self.scratch()?;
        let paths: Vec<&str> = kept.iter().map(|e| e.path.as_str()).collect();
        // Before anything is read of them.
        let stamps = stamps(&root, &paths);
        let head = in_tree(&root, "HEAD", &paths)?;
        let now = self.ids(&root, &paths, false)?;
        let dirty: HashSet<String> = changes(&root, true)?.into_iter().map(|e| e.path).collect();

        // The new content of each, beside the checkout.
        let work = |n: usize| tmp.path(&format!("work-{n}"));
        let base = |n: usize| tmp.path(&format!("base-{n}"));
        let mut blobs = Vec::new();
        for (n, e) in kept.iter().enumerate() {
            blobs.extend(e.work.as_ref().map(|w| (w.id.as_str(), work(n))));
            if head.get(&e.path) != e.head.as_ref() {
                blobs.extend(e.base.as_deref().map(|b| (b, base(n))));
            }
        }
        self.extract(&blobs)?;

        let mut plan = Vec::new();
        let mut conflicts = Vec::new();
        for (n, e) in kept.iter().enumerate() {
            let head = head.get(&e.path);
            let back = e.work.as_ref().map(|w| &w.id) == now[n].as_ref();
            // A file that is there but unknown to git, an ignored one, is not clean either.
            let clean = !dirty.contains(&e.path) && head.is_some() == now[n].is_some();
            let act = if back {
                Some(Do::Nothing)
            } else if !clean {
                None
            } else if head == e.head.as_ref() {
                Some(match &e.work {
                    Some(w) => Do::Write(work(n), w.mode.clone()),
                    None => Do::Delete,
                })
            } else if let (Some(h), Some(was), Some(w)) = (head, &e.head, &e.work)
                && [h, was, w].iter().all(|s| s.mode != LINK)
            {
                let merged = tmp.path(&format!("merged-{n}"));
                std::fs::copy(root.join(&e.path), &merged)?;
                let mut cmd = Command::new("git");
                cmd.args(["merge-file", "-q"])
                    .args([&merged, &base(n), &work(n)])
                    .current_dir(&tmp.0);
                let mode = if w.mode == was.mode { h } else { w }.mode.clone();
                (run_with(cmd, None, LOCAL)?.ok).then_some(Do::Write(merged, mode))
            } else {
                None
            };
            match act {
                Some(act) => plan.push((e, act)),
                None => conflicts.push(e.path.clone()),
            }
        }
        // A folder where a file goes, or a file where a folder goes.
        let leaving: HashSet<&str> = (plan.iter())
            .filter(|(_, act)| matches!(act, Do::Delete))
            .map(|(e, _)| e.path.as_str())
            .collect();
        for (e, act) in &plan {
            if !matches!(act, Do::Write(..)) {
                continue;
            }
            let above = e.path.match_indices('/').map(|(at, _)| &e.path[..at]);
            let file_above = above.into_iter().any(|dir| {
                std::fs::symlink_metadata(root.join(dir)).is_ok_and(|m| !m.is_dir())
                    && !leaving.contains(dir)
            });
            let folder = std::fs::symlink_metadata(root.join(&e.path)).is_ok_and(|m| m.is_dir())
                && holds_more(&root, &e.path, &leaving);
            if file_above || folder {
                conflicts.push(e.path.clone());
            }
        }
        if !conflicts.is_empty() {
            conflicts.sort();
            return Ok(Back::Conflicts(conflicts));
        }

        begin()?;
        let mut touched: Vec<(&Entry, Option<Stamp>)> = Vec::new();
        let mut changed = None;
        let mut same = |e: &Entry| {
            if !untouched(&root, &e.path, stamps[e.path.as_str()]) {
                changed = Some(e.path.clone());
                bail!("{} changed meanwhile", e.path);
            }
            Ok(())
        };
        let mut write = || -> Result<()> {
            for (e, act) in &plan {
                if matches!(act, Do::Delete) {
                    same(e)?;
                    touched.push((*e, None));
                    remove_file(&root, &e.path)?;
                    touched.last_mut().expect("just added").1 = Some(None);
                }
            }
            for (e, act) in &plan {
                if let Do::Write(from, mode) = act {
                    same(e)?;
                    touched.push((*e, None));
                    let to = root.join(&e.path);
                    put(from, &to, mode).with_context(|| format!("writing {}", e.path))?;
                    touched.last_mut().expect("just added").1 = Some(stamp(&to));
                }
            }
            self.stage(&root, &kept, &head)
        };
        if let Err(e) = write() {
            let mut left = Self::take_back(&root, &head, &touched)
                .with_context(|| format!("{e:#}; and the files could not be put back"))?;
            return match changed {
                Some(path) => {
                    left.push(path);
                    left.sort();
                    left.dedup();
                    Ok(Back::Conflicts(left))
                }
                None if left.is_empty() => Err(e),
                None => Err(e.context(format!("{} changed meanwhile", left.join(", ")))),
            };
        }
        Ok(Back::Done)
    }

    /// Put stash `id` into the checkout with its conflicts marked, for the user to solve. What the
    /// files were is in `before` first; `begin` runs after that, before the first file is written.
    /// An error after `begin` leaves the files to [`Copies::put_back`].
    #[allow(clippy::disallowed_methods)]
    pub fn lay_out(
        &self,
        id: &str,
        cwd: &Path,
        label: &str,
        before: &Copies,
        begin: impl FnOnce() -> Result<()>,
    ) -> Result<Vec<Laid>> {
        enum Do {
            Nothing,
            Delete,
            Write(PathBuf, String),
        }
        let _one = AT_WORK.lock().unwrap_or_else(|p| p.into_inner());
        let root = top(cwd)?;
        let kept = self.manifest(id)?.entries;
        let tmp = self.scratch()?;
        let paths: Vec<&str> = kept.iter().map(|e| e.path.as_str()).collect();
        let stamps = stamps(&root, &paths);
        for e in &kept {
            let found = std::fs::symlink_metadata(root.join(&e.path)).ok();
            let odd = found.as_ref().is_some_and(|m| !m.is_file())
                || [&e.head, &e.work]
                    .into_iter()
                    .flatten()
                    .any(|s| s.mode == LINK);
            let above = e.path.match_indices('/').map(|(at, _)| &e.path[..at]);
            let blocked = above
                .into_iter()
                .any(|dir| std::fs::symlink_metadata(root.join(dir)).is_ok_and(|m| !m.is_dir()));
            if odd || blocked {
                bail!(
                    "{} is a link, or a folder is in its place; keep the stash as a branch",
                    e.path
                );
            }
        }
        let now = self.ids(&root, &paths, false)?;
        let file = |what: &str, n: usize| tmp.path(&format!("{what}-{n}"));
        let mut blobs = Vec::new();
        for (n, e) in kept.iter().enumerate() {
            blobs.extend(e.work.as_ref().map(|w| (w.id.as_str(), file("work", n))));
            match &e.base {
                Some(b) => blobs.push((b, file("base", n))),
                None => {
                    std::fs::write(file("base", n), "")?;
                }
            }
        }
        self.extract(&blobs)?;
        let mut plan = Vec::new();
        for (n, e) in kept.iter().enumerate() {
            let work = e.work.as_ref();
            let mut laid = Laid {
                path: e.path.clone(),
                places: 0,
                whole: false,
            };
            let act = if work.map(|w| &w.id) == now[n].as_ref() {
                Do::Nothing
            } else if now[n] == e.base {
                match work {
                    Some(w) => Do::Write(file("work", n), w.mode.clone()),
                    None => Do::Delete,
                }
            } else {
                let mine = file("merged", n);
                let text = |p: &Path| -> Result<bool> { Ok(!std::fs::read(p)?.contains(&0)) };
                match work {
                    Some(w) if now[n].is_some() => {
                        std::fs::copy(root.join(&e.path), &mine)?;
                        let sides = [mine.clone(), file("base", n), file("work", n)];
                        if sides
                            .iter()
                            .map(|p| text(p))
                            .collect::<Result<Vec<_>>>()?
                            .contains(&false)
                        {
                            (laid.places, laid.whole) = (1, true);
                            Do::Nothing
                        } else {
                            let mut cmd = Command::new("git");
                            cmd.args(["-c", "merge.conflictStyle=merge", "merge-file", "-q"])
                                .args(["-L", "HEAD", "-L", "base", "-L", label])
                                .args(&sides)
                                .current_dir(&tmp.0);
                            let ok = run_with(cmd, None, LOCAL)?.ok;
                            laid.places = crate::merge::places_left(&std::fs::read(&mine)?, label);
                            if ok != (laid.places == 0) {
                                bail!("git could not merge {}", e.path);
                            }
                            Do::Write(mine, w.mode.clone())
                        }
                    }
                    _ => {
                        (laid.places, laid.whole) = (1, true);
                        Do::Nothing
                    }
                }
            };
            plan.push((laid, act));
        }
        let paths: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        before.save(&root, &paths)?;
        begin()?;
        for (laid, act) in &plan {
            if !matches!(act, Do::Nothing)
                && !untouched(&root, &laid.path, stamps[laid.path.as_str()])
            {
                bail!("{} changed meanwhile", laid.path);
            }
            match act {
                Do::Nothing => {}
                Do::Delete => remove_file(&root, &laid.path)?,
                Do::Write(from, mode) => put(from, &root.join(&laid.path), mode)
                    .with_context(|| format!("writing {}", laid.path))?,
            }
        }
        Ok(plan.into_iter().map(|(laid, _)| laid).collect())
    }

    /// The size of `path` as stash `id` has it; `None` if it was deleted there.
    pub fn size_of(&self, id: &str, path: &str) -> Result<Option<u64>> {
        Ok(match &self.entry(id, path)?.work {
            Some(w) => Some(self.git(&["cat-file", "-s", &w.id], None, None)?.parse()?),
            None => None,
        })
    }

    fn entry(&self, id: &str, path: &str) -> Result<Entry> {
        let all = self.manifest(id)?.entries;
        let found = all.into_iter().find(|e| e.path == path);
        found.context("the stash has no such file")
    }

    /// Put `path` into the checkout as stash `id` has it, whatever is there.
    pub fn take(&self, id: &str, root: &Path, path: &str) -> Result<()> {
        let Some(work) = self.entry(id, path)?.work else {
            return remove_file(root, path);
        };
        let tmp = self.scratch()?;
        let from = tmp.path("file");
        self.extract(&[(&work.id, from.clone())])?;
        put(&from, &root.join(path), &work.mode)
    }

    /// Stage again what was staged, where the last commit still has the file as it was.
    fn stage(&self, root: &Path, kept: &[Entry], head: &HashMap<String, Side>) -> Result<()> {
        let staged: Vec<&Entry> = (kept.iter())
            .filter(|e| e.index != e.head && head.get(&e.path) == e.head.as_ref())
            .collect();
        if staged.is_empty() {
            return Ok(());
        }
        self.lend(root, &staged)?;
        let lines = index_lines(staged.iter().map(|e| (e.path.as_str(), e.index.as_ref())));
        user(root, &INDEX_INFO, None, Some(&lines)).map(drop)
    }

    /// Copy the staged versions of `staged` into the user's repository.
    fn lend(&self, root: &Path, staged: &[&Entry]) -> Result<()> {
        let ids: String = (staged.iter())
            .filter_map(|e| Some(format!("{}\n", e.index.as_ref()?.id)))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let objects = [
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ];
        let packs = PathBuf::from(git::ok(root, &objects)?).join("pack");
        std::fs::create_dir_all(&packs)?;
        let to = plain(&packs.join("pack"));
        self.git(&["pack-objects", "-q", &to], None, Some(ids.as_bytes()))
            .map(drop)
    }

    /// Make stash `id` a commit on a new branch `name`, or `name-2` and so on, from the commit it
    /// was taken on; what was staged comes in a commit before it where it was not the same. No
    /// checkout is touched. Returns the branch.
    pub fn to_branch(&self, id: &str, cwd: &Path, name: &str, from: &str) -> Result<String> {
        let _one = AT_WORK.lock().unwrap_or_else(|p| p.into_inner());
        let kept = self.manifest(id)?;
        let root = top(cwd)?;
        let there = |c: &str| git::ok(&root, &["rev-parse", "-q", "--verify", c]).ok();
        // Git may have cleared that commit away, long after its branch was deleted.
        let parent = there(&format!("{}^{{commit}}", kept.commit))
            .or_else(|| there("HEAD^{commit}"))
            .context("there is no commit to start the branch from")?;
        let tmp = self.scratch()?;
        let (index, files) = (tmp.path("index"), tmp.path("files"));
        std::fs::create_dir_all(&files)?;
        user(&root, &["read-tree", &parent], Some(&index), None)?;
        let gone = kept.entries.iter().filter(|e| e.work.is_none());
        let lines = index_lines(gone.map(|e| (e.path.as_str(), None)));
        user(&root, &INDEX_INFO, Some(&index), Some(&lines))?;

        // Added from a folder of their own, so that git's filters see them as in the checkout.
        let mut names = String::new();
        let mut blobs = Vec::new();
        for (n, e) in kept.entries.iter().enumerate() {
            if let Some(w) = &e.work {
                blobs.push((w.id.as_str(), tmp.path(&format!("work-{n}"))));
                names += &format!("{}\0", e.path);
            }
        }
        self.extract(&blobs)?;
        let there = kept
            .entries
            .iter()
            .filter_map(|e| Some((e, e.work.as_ref()?)));
        for ((e, w), (_, from)) in there.zip(&blobs) {
            put(from, &files.join(&e.path), &w.mode)?;
        }
        if !names.is_empty() {
            let git_dir = git::ok(&root, &["rev-parse", "--absolute-git-dir"])?;
            let add = ["add", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"];
            Quiet::of(&root)?;
            // Git reads the settings for this folder, not for the checkout.
            let env = [("GIT_DIR", Path::new(&git_dir)), ("GIT_WORK_TREE", &files)];
            let there = crate::git_trust::settings_in(&files, &env)?;
            let made = "the folder this is done in";
            crate::git_trust::check_made(&root, &there, made, "Do it in a terminal, or")?;
            let quiet = Quiet::with(&there)?;
            let mut cmd = git::command(&files, &[&quiet.args()[..], &add].concat());
            quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
            cmd.env("GIT_DIR", git_dir)
                .env("GIT_WORK_TREE", &files)
                .env("GIT_INDEX_FILE", &index);
            done(run_with(cmd, Some(names.as_bytes()), LOCAL)?, "add")?;
        }
        let tree = user(&root, &["write-tree"], Some(&index), None)?.text();

        let commit = |tree: &str, on: &str, message: String| -> Result<String> {
            let args = ["commit-tree", tree, "-p", on, "-m", &message];
            let quiet = Quiet::of(&root)?;
            let mut cmd = git::command(&root, &[&quiet.args()[..], &args].concat());
            quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
            if git::author(&root).is_none_or(|a| !a.contains('<')) {
                cmd.envs(IDENT);
            }
            Ok(done(run_with(cmd, None, LOCAL)?, "commit-tree")?.text())
        };
        let staged: Vec<&Entry> = (kept.entries.iter())
            .filter(|e| e.index != e.head)
            .collect();
        let paths: Vec<&str> = (staged.iter())
            .filter(|e| e.index.is_some())
            .map(|e| e.path.as_str())
            .collect();
        let work = in_tree(&root, &tree, &paths)?;
        let lost = |e: &&Entry| e.index.is_some() && e.index.as_ref() != work.get(&e.path);
        let mut on = parent.clone();
        if staged.iter().any(lost) {
            self.lend(&root, &staged)?;
            let index = tmp.path("staged");
            user(&root, &["read-tree", &parent], Some(&index), None)?;
            let lines = index_lines(staged.iter().map(|e| (e.path.as_str(), e.index.as_ref())));
            user(&root, &INDEX_INFO, Some(&index), Some(&lines))?;
            let tree = user(&root, &["write-tree"], Some(&index), None)?.text();
            on = commit(&tree, &parent, format!("Staged changes from {from}"))?;
        }
        let commit = commit(&tree, &on, format!("Stashed changes from {from}"))?;
        let mut last = None;
        for n in 1..100 {
            let name = match n {
                1 => name.to_owned(),
                n => format!("{name}-{n}"),
            };
            let full = format!("refs/heads/{name}");
            // Only if there is none of that name.
            match user(&root, &["update-ref", &full, &commit, NO_ID], None, None) {
                Ok(_) => return Ok(name),
                Err(e) => last = Some(e),
            }
        }
        Err(last.context("no free name")?)
    }

    /// What the stash changes, as a diff.
    pub fn diff(&self, id: &str) -> Result<Vec<FileDiff>> {
        let (from, to) = (
            format!("refs/stashes/{id}:base"),
            format!("refs/stashes/{id}:work"),
        );
        let run = |form: &[&str]| -> Result<Output> {
            let args = [&["diff", "-M"], form, &[&from, &to]].concat();
            let out = run_with(self.cmd(&self.git_dir, &args, None)?, None, LOCAL)?;
            if !out.ok {
                bail!("git diff: {}", out.stderr.trim());
            }
            Ok(out)
        };
        let names = run(&["--name-status", "-z"])?;
        let patch = run(&["-U3", "--no-color", "--no-ext-diff", "--no-textconv"])?;
        let patch = String::from_utf8_lossy(&patch.stdout);
        Ok(parse_diff(&names.stdout, &patch, &mut { MAX_TOTAL_BYTES }))
    }

    /// Delete stash `id` for good, and its files with it.
    pub fn forget(&self, id: &str) -> Result<()> {
        let _one = AT_WORK.lock().unwrap_or_else(|p| p.into_inner());
        if !self.git_dir.join("HEAD").exists() {
            return Ok(());
        }
        self.git(
            &["update-ref", "-d", &format!("refs/stashes/{id}")],
            None,
            None,
        )?;
        if self
            .git(&["for-each-ref", "--count=1"], None, None)?
            .is_empty()
        {
            return Ok(std::fs::remove_dir_all(&self.git_dir)?);
        }
        self.git(&["repack", "-a", "-d", "-q"], None, None)?;
        self.git(&["prune", "--expire=now"], None, None).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::{copy_repo, temp_dir, template};

    struct Rig {
        vault: Vault,
        repo: PathBuf,
    }

    impl Rig {
        fn git(&self, args: &[&str]) -> String {
            git::ok(&self.repo, args).unwrap()
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let p = self.repo.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }

        fn read(&self, rel: &str) -> Option<Vec<u8>> {
            std::fs::read(self.repo.join(rel)).ok()
        }

        /// Every file and its bytes, and what git says of the checkout.
        fn all(&self) -> (Vec<(String, Vec<u8>)>, String) {
            fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
                for e in std::fs::read_dir(dir).unwrap().flatten() {
                    let p = e.path();
                    if e.file_name() == ".git" {
                    } else if p.is_dir() {
                        walk(root, &p, out);
                    } else {
                        let rel = plain(p.strip_prefix(root).unwrap());
                        out.push((rel, std::fs::read(&p).unwrap()));
                    }
                }
            }
            let mut files = Vec::new();
            walk(&self.repo, &self.repo, &mut files);
            files.sort();
            let status = ["status", "--porcelain=v2", "--untracked-files=all"];
            (files, self.git(&status))
        }

        fn commit(&self) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-qm", "x"]);
        }
    }

    fn rig(autocrlf: &str) -> Rig {
        let repo = temp_dir("stash-repo");
        let made = template(&format!("stash-{autocrlf}"), |repo| build(repo, autocrlf));
        copy_repo(&made, &repo);
        Rig {
            vault: Vault::new(&temp_dir("stash-data"), "p"),
            repo,
        }
    }

    fn build(repo: &Path, autocrlf: &str) {
        let r = Rig {
            vault: Vault::new(&temp_dir("stash-data"), "p"),
            repo: repo.to_path_buf(),
        };
        r.git(&["init", "-q", "-b", "main"]);
        r.git(&["config", "user.name", "T"]);
        r.git(&["config", "user.email", "t@localhost"]);
        r.git(&["config", "core.autocrlf", autocrlf]);
        r.write("mod.txt", b"one\ntwo\nthree\nfour\nfive\nsix\nseven\n");
        r.write("gone.txt", b"gone\n");
        r.write("old/name.txt", b"moves\naway\nwhole\n");
        r.write("both.txt", b"a\n");
        r.write("bin", &[0, 1, 2, 255]);
        r.write("[id].txt", b"x\n");
        r.write(".gitignore", b"*.log\n");
        r.commit();
    }

    /// Changed, deleted, new, renamed, staged, binary; odd names and line endings.
    fn mess(r: &Rig) {
        r.write("mod.txt", b"ONE\r\ntwo\nthree\nfour\nfive\nsix\nseven");
        std::fs::remove_file(r.repo.join("gone.txt")).unwrap();
        r.git(&["mv", "old/name.txt", "new name.txt"]);
        r.write("both.txt", b"staged\n");
        r.git(&["add", "both.txt"]);
        r.write("both.txt", b"staged\nand more\n");
        r.write("bin", &[9, 0, 13, 10, 255]);
        r.write("[id].txt", "\u{e9}\r\n".as_bytes());
        r.write("deep/er/fresh.txt", b"fresh\r\n");
        r.write("empty", b"");
        r.write("added", b"in the index\n");
        r.git(&["add", "added"]);
        r.write("x.log", b"ignored\n");
    }

    #[test]
    fn every_kind_of_change_comes_back_byte_for_byte() {
        for autocrlf in ["false", "true"] {
            let r = rig(autocrlf);
            r.git(&["stash", "list"]);
            let clean = r.all();
            mess(&r);
            let before = r.all();
            let n = r.vault.save("s1", &r.repo).unwrap().unwrap();
            assert_eq!(n as usize, changed(&r.repo).unwrap().len());
            assert_eq!(r.all(), before, "saving changes nothing");
            assert!(r.vault.clear("s1", &r.repo).unwrap());
            let mut log = clean.clone();
            log.0.push(("x.log".into(), b"ignored\n".to_vec()));
            assert_eq!(r.git(&["status", "--porcelain"]), "");
            if autocrlf == "false" {
                assert_eq!(r.all(), log);
            }
            let names: Vec<_> = r.vault.diff("s1").unwrap().into_iter().collect();
            assert!(names.iter().any(|f| f.path == "deep/er/fresh.txt"));
            assert_eq!(
                r.vault.restore("s1", &r.repo, || Ok(())).unwrap(),
                Back::Done
            );
            assert_eq!(r.all(), before, "autocrlf={autocrlf}");
            // Again, as after a stop at the very end.
            assert_eq!(
                r.vault.restore("s1", &r.repo, || Ok(())).unwrap(),
                Back::Done
            );
            assert_eq!(r.all(), before);
            assert_eq!(r.git(&["stash", "list"]), "");
            r.vault.forget("s1").unwrap();
            assert!(!r.vault.git_dir.exists());
        }
    }

    #[test]
    fn nothing_is_cleared_that_changed_after_the_copy() {
        let r = rig("false");
        mess(&r);
        r.vault.save("s1", &r.repo).unwrap();
        r.write("mod.txt", b"typed meanwhile\n");
        let before = r.all();
        assert!(!r.vault.clear("s1", &r.repo).unwrap());
        assert_eq!(r.all(), before);
        r.vault.save("s2", &r.repo).unwrap();
        r.write("another.txt", b"typed meanwhile\n");
        let before = r.all();
        assert!(!r.vault.clear("s2", &r.repo).unwrap());
        assert_eq!(r.all(), before);
    }

    #[test]
    fn a_conflict_touches_no_file_and_becomes_a_branch() {
        let r = rig("true");
        mess(&r);
        let mine = r.read("mod.txt").unwrap();
        let took = r.git(&["rev-parse", "HEAD"]);
        r.vault.save("s1", &r.repo).unwrap();
        assert!(r.vault.clear("s1", &r.repo).unwrap());
        r.write("mod.txt", b"theirs\ntwo\nthree\nfour\nfive\nsix\nseven\n");
        r.write("empty", b"not the same\n");
        r.commit();
        r.write("gone.txt", b"open work\n");
        let before = r.all();
        let back = r
            .vault
            .restore("s1", &r.repo, || panic!("not begun"))
            .unwrap();
        let names = ["empty", "gone.txt", "mod.txt"].map(str::to_owned);
        assert_eq!(back, Back::Conflicts(names.to_vec()));
        assert_eq!(r.all(), before);

        let name = r.vault.to_branch("s1", &r.repo, "kept", "main").unwrap();
        assert_eq!(name, "kept");
        // One file was staged as it is no more: that version is a commit of its own.
        assert_eq!(r.git(&["rev-parse", "kept^^"]), took);
        assert_eq!(r.git(&["show", "kept^:both.txt"]), "staged");
        assert_eq!(r.git(&["show", "kept:both.txt"]), "staged\nand more");
        assert_eq!(
            r.git(&["show", "kept^:mod.txt"]).lines().next(),
            Some("one")
        );
        assert_eq!(r.all(), before);
        let again = r.vault.to_branch("s1", &r.repo, "kept", "main").unwrap();
        assert_eq!(again, "kept-2");
        r.git(&["checkout", "-q", "--", "."]);
        r.git(&["switch", "-q", "kept"]);
        assert_eq!(r.read("gone.txt"), None);
        assert_eq!(r.read("deep/er/fresh.txt").unwrap(), b"fresh\r\n");
        assert_eq!(r.read("bin").unwrap(), [9, 0, 13, 10, 255]);
        let lines = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
        assert_eq!(lines(&r.read("mod.txt").unwrap()), lines(&mine));
    }

    #[test]
    fn changes_elsewhere_in_a_file_are_merged() {
        let r = rig("false");
        r.write("mod.txt", b"one\ntwo\nthree\nfour\nfive\nsix\nMINE\n");
        r.vault.save("s1", &r.repo).unwrap();
        assert!(r.vault.clear("s1", &r.repo).unwrap());
        r.write("mod.txt", b"THEIRS\ntwo\nthree\nfour\nfive\nsix\nseven\n");
        r.commit();
        assert_eq!(
            r.vault.restore("s1", &r.repo, || Ok(())).unwrap(),
            Back::Done
        );
        assert_eq!(
            r.read("mod.txt").unwrap(),
            b"THEIRS\ntwo\nthree\nfour\nfive\nsix\nMINE\n"
        );
    }

    #[test]
    fn a_branch_from_a_stash_goes_through_the_same_check() {
        let r = rig("false");
        r.write(".gitattributes", b"*.txt filter=x\n");
        r.commit();
        r.write("mod.txt", b"changed\n");
        r.vault.save("s1", &r.repo).unwrap();
        let marker = temp_dir("stash-marker");
        std::fs::create_dir_all(&marker).unwrap();
        let marker = marker.join("ran");
        let clean = format!("echo ran > '{}'; cat", plain(&marker));
        let more = format!("[filter \"x\"]\n\tclean = \"{clean}\"\n");
        std::fs::write(r.repo.join(".git/more"), more).unwrap();
        r.git(&["config", "includeIf.worktree:**/files.path", "more"]);
        let made = r.vault.to_branch("s1", &r.repo, "kept", "main");
        assert!(!marker.exists(), "{made:?}");
    }

    #[test]
    fn what_was_staged_as_it_is_makes_no_commit_of_its_own() {
        let r = rig("true");
        let took = r.git(&["rev-parse", "HEAD"]);
        r.write("mod.txt", b"staged\r\n");
        r.git(&["add", "mod.txt"]);
        r.write("both.txt", b"open\r\n");
        r.vault.save("s1", &r.repo).unwrap();
        r.vault.to_branch("s1", &r.repo, "kept", "main").unwrap();
        assert_eq!(r.git(&["rev-parse", "kept^"]), took);
    }

    /// Saved after the files were compared with the copy: the stash holds the older version.
    #[test]
    fn a_file_saved_while_a_stash_is_made_is_not_cleared() {
        for path in ["mod.txt", "new.txt", "gone.txt"] {
            let r = rig("false");
            r.write("mod.txt", b"mine\n");
            r.write("new.txt", b"mine\n");
            std::fs::remove_file(r.repo.join("gone.txt")).unwrap();
            r.vault.save("s1", &r.repo).unwrap();
            let mut before = r.all().0;
            let write = || r.write(path, b"typed meanwhile\n");
            assert!(!r.vault.clear_after("s1", &r.repo, write).unwrap());
            before.retain(|f| f.0 != path);
            before.push((path.to_owned(), b"typed meanwhile\n".to_vec()));
            before.sort();
            assert_eq!(r.all().0, before, "{path}");
        }
    }

    /// Bringing a stash back stops half way, and a file it wrote was saved since.
    #[test]
    fn a_file_saved_since_is_not_taken_back() {
        let r = rig("false");
        for path in ["both.txt", "mod.txt", "new.txt", "more.txt"] {
            r.write(path, b"mine\n");
        }
        std::fs::remove_file(r.repo.join("gone.txt")).unwrap();
        r.vault.save("s1", &r.repo).unwrap();
        let entries = r.vault.manifest("s1").unwrap().entries;
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        let head = in_tree(&r.repo, "HEAD", &paths).unwrap();
        // All are written; one was cut off.
        let touched: Vec<_> = (entries.iter())
            .map(|e| {
                let cut_off = e.path == "both.txt";
                (e, (!cut_off).then(|| stamp(&r.repo.join(&e.path))))
            })
            .collect();
        for path in ["mod.txt", "new.txt", "gone.txt"] {
            r.write(path, b"typed since\n");
        }
        let mut left = Vault::take_back(&r.repo, &head, &touched).unwrap();
        left.sort();
        assert_eq!(left, ["gone.txt", "mod.txt", "new.txt"]);
        for path in left {
            assert_eq!(r.read(&path).unwrap(), b"typed since\n");
        }
        assert_eq!(r.read("both.txt").unwrap(), b"a\n");
        assert_eq!(r.read("more.txt"), None);
    }

    /// An editor saves a file while a stash comes back: it is left alone, and so is the rest.
    #[test]
    fn a_file_saved_while_a_stash_comes_back_is_not_written_over() {
        for path in ["mod.txt", "gone.txt", "new.txt"] {
            let r = rig("false");
            r.write("both.txt", b"mine\n");
            r.write("mod.txt", b"mine\n");
            r.write("new.txt", b"mine\n");
            std::fs::remove_file(r.repo.join("gone.txt")).unwrap();
            r.vault.save("s1", &r.repo).unwrap();
            assert!(r.vault.clear("s1", &r.repo).unwrap());
            let mut before = r.all().0;
            let back = r.vault.restore("s1", &r.repo, || {
                r.write(path, b"typed meanwhile\n");
                Ok(())
            });
            assert_eq!(back.unwrap(), Back::Conflicts(vec![path.to_owned()]));
            before.retain(|f| f.0 != path);
            before.push((path.to_owned(), b"typed meanwhile\n".to_vec()));
            before.sort();
            assert_eq!(r.all().0, before, "{path}");
        }
    }

    /// Stopped after some files: the same call finishes it, both ways.
    #[test]
    fn a_step_cut_off_half_way_can_be_undone_or_finished() {
        let r = rig("false");
        mess(&r);
        let before = r.all();
        let paths = changed(&r.repo).unwrap();
        r.vault.save("s1", &r.repo).unwrap();
        let entries = r.vault.manifest("s1").unwrap().entries;
        assert_eq!(entries.len(), paths.len());
        for n in 0..=entries.len() {
            // Clearing got as far as the first `n`.
            let first: Vec<_> = entries[..n].iter().collect();
            Vault::reset(&r.repo, &first, |_| true).unwrap();
            assert_eq!(
                r.vault.restore("s1", &r.repo, || Ok(())).unwrap(),
                Back::Done,
                "{n}"
            );
            assert_eq!(r.all(), before, "{n}");
        }
    }

    /// A folder now stands where a stashed file goes, and the other way round.
    #[test]
    fn files_and_folders_in_each_others_place_conflict() {
        let r = rig("false");
        r.write("spot", b"file\n");
        r.write("dir/inner", b"file\n");
        r.vault.save("s1", &r.repo).unwrap();
        assert!(r.vault.clear("s1", &r.repo).unwrap());
        r.write("spot/below.log", b"ignored\n");
        r.write("dir", b"a file now\n");
        let before = r.all();
        let back = r.vault.restore("s1", &r.repo, || Ok(())).unwrap();
        assert_eq!(
            back,
            Back::Conflicts(vec!["dir/inner".into(), "spot".into()])
        );
        assert_eq!(r.all(), before);
    }

    #[test]
    fn stashes_outlive_each_other_and_a_changed_submodule_is_refused() {
        let r = rig("false");
        for (id, text) in [("s1", "first\n"), ("s2", "second\n")] {
            r.write("mod.txt", text.as_bytes());
            r.vault.save(id, &r.repo).unwrap();
            assert!(r.vault.clear(id, &r.repo).unwrap());
        }
        assert_eq!(r.vault.save("s3", &r.repo).unwrap(), None);
        r.vault.forget("s2").unwrap();
        r.vault.restore("s1", &r.repo, || Ok(())).unwrap();
        assert_eq!(r.read("mod.txt").unwrap(), b"first\n");

        let inner = r.repo.join("inner");
        std::fs::create_dir(&inner).unwrap();
        git::ok(&inner, &["init", "-q"]).unwrap();
        r.write("inner/a", b"a\n");
        r.vault.save("s3", &r.repo).unwrap();
        assert!(r.vault.clear("s3", &r.repo).unwrap());
        assert!(r.read("inner/a").is_some(), "it is not in the stash");

        for args in [
            &["config", "user.name", "T"][..],
            &["config", "user.email", "t@localhost"],
            &["add", "a"],
            &["commit", "-qm", "x"],
        ] {
            git::ok(&inner, args).unwrap();
        }
        r.commit();
        r.write("inner/a", b"b\n");
        let e = r.vault.save("s4", &r.repo).unwrap_err();
        assert!(format!("{e:#}").contains("inner"), "{e:#}");
    }
}
