//! Reading what a project brings before anybody has said yes to it, without a step to another
//! computer: Windows signs the user in where it looks. So links are read here and followed by their
//! own words, and one that leads there is never opened. All that `project_trust.rs`,
//! `skill_check.rs` and `marketplaces.rs` look at goes through here.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs, io,
    path::{Component, Path, PathBuf, Prefix},
};

/// Why a link is not followed, as the card says it.
pub const WHY: &str = "a link leads to another computer or a device, where Bunshn does not look";

#[derive(Debug, Clone)]
struct Away {
    /// Where the link leads, by its own words. Not for the card.
    to: String,
}

impl std::fmt::Display for Away {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(WHY)
    }
}

impl std::error::Error for Away {}

/// The most links on the way to one file.
const LINKS_MAX: usize = 40;

#[derive(Default)]
struct Scope {
    /// See [`opened`].
    dirs: Vec<PathBuf>,
    /// Folders that were looked at, without links.
    seen: HashMap<PathBuf, Result<PathBuf, Away>>,
}

thread_local! {
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// Run `f` with links on the way to `dirs` followed wherever they lead: the user has opened these.
pub fn opened<T>(dirs: impl IntoIterator<Item = PathBuf>, f: impl FnOnce() -> T) -> T {
    struct Back(Option<Scope>);
    impl Drop for Back {
        fn drop(&mut self) {
            SCOPE.set(self.0.take());
        }
    }
    let _back = Back(SCOPE.replace(Some(Scope {
        dirs: dirs.into_iter().collect(),
        seen: HashMap::new(),
    })));
    f()
}

/// Where the link at `path` or on the way there leads, if that is not followed.
pub fn away(path: &Path) -> Option<String> {
    check(path).err().map(|e| e.to)
}

/// `path` as Windows takes it: `..` goes by the words, before any link, and dots and spaces at the
/// end of a name are left out. It would no longer do either once links are out of the path.
pub fn flat(path: &Path) -> PathBuf {
    by_words(path, false)
}

/// `path` with its names `as_named`, or as [`flat`] says.
fn by_words(path: &Path, as_named: bool) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            // Above the root is the root.
            Component::ParentDir if out.has_root() => {}
            Component::Normal(name) if !as_named => out.push(ended(name)),
            // Only in this form does Windows leave the names as they are.
            Component::Prefix(p) if as_named => match p.kind() {
                Prefix::Disk(_) => out.push(prefixed(r"\\?\", p.as_os_str())),
                Prefix::UNC(host, share) => {
                    out.push(prefixed(
                        r"\\?\UNC\",
                        &Path::new(host).join(share).into_os_string(),
                    ));
                }
                _ => out.push(part),
            },
            part => out.push(part),
        }
    }
    out
}

fn prefixed(prefix: &str, rest: &OsStr) -> OsString {
    let mut out = OsString::from(prefix);
    out.push(rest);
    out
}

/// What is wrong with a path that is [`odd`], as the card says it.
pub const ODD: &str = "a name in it ends in a dot or a space";

/// Whether a name in `path` ends in a dot or a space. Windows leaves that out, but not for a program
/// that asks it not to: the two then have different files.
pub fn odd(path: impl AsRef<OsStr>) -> bool {
    let path = path.as_ref().to_string_lossy();
    let mut names = path.split(['/', '\\']);
    cfg!(windows) && names.any(|n| n != "." && n != ".." && n.ends_with(['.', ' ']))
}

/// `path` without links, its names as they are written.
fn exact(path: &Path) -> Result<PathBuf, Away> {
    match odd(path) {
        true => resolve(&by_words(path, true), 0),
        false => check(path),
    }
}

/// `name` without the dots and spaces at its end.
fn ended(name: &OsStr) -> &OsStr {
    // Any other name stays as it is, also one that is no text.
    let text = name.to_str().map(|n| n.trim_end_matches(['.', ' ']));
    text.filter(|n| !n.is_empty()).map_or(name, OsStr::new)
}

/// `path` without links.
fn resolve(path: &Path, links: usize) -> Result<PathBuf, Away> {
    let Some(parent) = path.parent() else {
        return Ok(path.to_path_buf());
    };
    let known = SCOPE.with_borrow(|s| s.as_ref()?.seen.get(path).cloned());
    if let Some(known) = known {
        return known;
    }
    let real = step(path, parent, links);
    // Not the files: they are many, and each is asked for few times.
    let dir = real.as_ref().map_or(true, |p| p.is_dir());
    if dir && links == 0 {
        SCOPE.with_borrow_mut(|s| {
            let seen = s.as_mut().map(|s| &mut s.seen);
            seen.map(|seen| seen.insert(path.to_path_buf(), real.clone()));
        });
    }
    real
}

fn step(path: &Path, parent: &Path, links: usize) -> Result<PathBuf, Away> {
    let dir = resolve(parent, links)?;
    let Some(name) = path.file_name() else {
        return Ok(path.to_path_buf());
    };
    let at = dir.join(name);
    if !fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(at);
    }
    let on_the_way = |s: &Scope| s.dirs.iter().any(|d| d.starts_with(path));
    if SCOPE.with_borrow(|s| s.as_ref().is_some_and(on_the_way)) {
        return Ok(at.canonicalize().unwrap_or(at));
    }
    let to = match fs::read_link(&at) {
        Ok(to) if !leads_away(to.as_os_str()) => to,
        Ok(to) => {
            let to = to.to_string_lossy().into_owned();
            return Err(Away { to });
        }
        // Of a kind that is not known: it could lead anywhere.
        Err(e) => return Err(Away { to: e.to_string() }),
    };
    if links >= LINKS_MAX {
        // The next one could lead anywhere.
        let to = to.to_string_lossy().into_owned();
        return Err(Away { to });
    }
    // Windows leaves nothing out of the words of a link.
    let to = dir.join(to);
    resolve(&by_words(&to, odd(&to)), links + 1)
}

/// Whether a link to `to` leads to another computer or a device.
fn leads_away(to: &OsStr) -> bool {
    let to = to.to_string_lossy().replace('/', "\\");
    let drive = |p: &str| {
        let p = p.as_bytes();
        p.first().is_some_and(u8::is_ascii_alphabetic) && p.get(1) == Some(&b':')
    };
    let plain = [r"\\?\", r"\??\"].iter().find_map(|p| to.strip_prefix(p));
    match plain {
        // A disk without a letter.
        Some(p) if p.to_ascii_lowercase().starts_with("volume{") => false,
        Some(p) => !drive(p) || is_remote(p),
        None => to.starts_with(r"\\") || drive(&to) && is_remote(&to),
    }
}

/// Whether the drive that `path` starts with is a folder of another computer. Windows knows without
/// asking that one.
#[cfg(windows)]
fn is_remote(path: &str) -> bool {
    const DRIVE_REMOTE: u32 = 4;
    let root = [path.as_bytes()[0].into(), b':'.into(), b'\\'.into(), 0u16];
    // SAFETY: `root` is a text that ends in 0.
    unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

#[cfg(not(windows))]
fn is_remote(_: &str) -> bool {
    false
}

/// `path` without links, if none leads away. Only this is opened, and never `path` itself: Windows
/// could take that for another one than was looked at here.
fn check(path: &Path) -> Result<PathBuf, Away> {
    match cfg!(windows) {
        true => resolve(&flat(path), 0),
        // Elsewhere nobody signs in by looking.
        false => Ok(path.to_path_buf()),
    }
}

impl From<Away> for io::Error {
    fn from(away: Away) -> Self {
        Self::other(away)
    }
}

pub fn metadata(path: impl AsRef<Path>) -> io::Result<fs::Metadata> {
    fs::metadata(check(path.as_ref())?)
}

/// [`metadata`] of what has the very names in `path`, also [`odd`] ones.
pub fn exact_metadata(path: &Path) -> io::Result<fs::Metadata> {
    fs::metadata(exact(path)?)
}

/// [`away`] for the very names in `path`.
pub fn exact_away(path: &Path) -> Option<String> {
    exact(path).err().map(|e| e.to)
}

/// The paths of what is in a folder, by their very names: only the `exact` ones here open these.
pub fn exact_dir(path: &Path) -> io::Result<impl Iterator<Item = PathBuf>> {
    let dir = path.to_path_buf();
    let list = fs::read_dir(exact(path)?)?;
    Ok(list.flatten().map(move |e| dir.join(e.file_name())))
}

/// Of a link itself, wherever that leads.
pub fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<fs::Metadata> {
    let path = path.as_ref();
    if !cfg!(windows) {
        return fs::symlink_metadata(path);
    }
    let path = flat(path);
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => fs::symlink_metadata(check(dir)?.join(name)),
        _ => fs::symlink_metadata(path),
    }
}

/// What is in a folder, under the path that this was asked for by.
pub struct Entry {
    path: PathBuf,
    entry: fs::DirEntry,
}

impl Entry {
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }
    pub fn file_name(&self) -> OsString {
        self.entry.file_name()
    }
    pub fn file_type(&self) -> io::Result<fs::FileType> {
        self.entry.file_type()
    }
}

/// One whose name ends in a dot or a space is an error on Windows.
pub fn read_dir(path: impl AsRef<Path>) -> io::Result<impl Iterator<Item = io::Result<Entry>>> {
    let dir = path.as_ref().to_path_buf();
    let list = fs::read_dir(check(&dir)?)?;
    Ok(list.map(move |entry| {
        let entry = entry?;
        // Windows would open another one by this name, or none.
        if odd(entry.file_name()) {
            return Err(io::Error::other(ODD));
        }
        let path = dir.join(entry.file_name());
        Ok(Entry { path, entry })
    }))
}

pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    fs::read_to_string(check(path.as_ref())?)
}

pub fn open(path: impl AsRef<Path>) -> io::Result<fs::File> {
    fs::File::open(check(path.as_ref())?)
}

/// The same questions as `Path` has, by the same rule.
pub trait Near {
    /// [`Path::canonicalize`].
    fn real_path(&self) -> io::Result<PathBuf>;
    fn is_a_dir(&self) -> bool;
    fn is_a_file(&self) -> bool;
    /// Whether something is there, or a link that is not followed.
    fn is_there(&self) -> bool;
}

impl Near for Path {
    fn real_path(&self) -> io::Result<PathBuf> {
        check(self)?.canonicalize()
    }
    fn is_a_dir(&self) -> bool {
        metadata(self).is_ok_and(|m| m.is_dir())
    }
    fn is_a_file(&self) -> bool {
        metadata(self).is_ok_and(|m| m.is_file())
    }
    fn is_there(&self) -> bool {
        away(self).is_some() || metadata(self).is_ok()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::fs::{symlink_dir, symlink_file};

    use super::*;
    use crate::temp::temp_dir;

    #[test]
    fn what_leads_away_is_told_by_the_words() {
        for to in [
            r"\\host\share",
            "//host/share",
            r"\\?\UNC\host\share",
            r"\??\UNC\host\share",
            r"\\.\pipe\x",
            r"\\?\GLOBALROOT\Device\Mup\host\share",
            r"/\host/share",
        ] {
            assert!(leads_away(OsStr::new(to)), "{to}");
        }
        for to in [
            r"C:\x",
            r"\\?\C:\x",
            r"\x",
            "x",
            r"..\x",
            r"\\?\Volume{1b3b1146-4076-11e1-84aa-806e6f6e6963}\x",
        ] {
            assert!(!leads_away(OsStr::new(to)), "{to}");
        }
    }

    #[test]
    fn links_are_followed_by_their_words() {
        let dir = temp_dir("near");
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::write(dir.join("a/b/f"), "text").unwrap();
        symlink_dir(r"a\b", dir.join("in")).unwrap();
        symlink_dir(r"..\in", dir.join("a/up")).unwrap();
        symlink_dir(r"\\localhost\no-such-share\x", dir.join("a/out")).unwrap();
        symlink_dir(r"in\..\a\out", dir.join("chain")).unwrap();
        symlink_file(r"\\localhost\no-such-share\f", dir.join("file")).unwrap();
        symlink_dir("circle", dir.join("circle")).unwrap();
        for ok in ["in/f", "a/up/f", "chain/../in/f", "in/none"] {
            assert_eq!(away(&dir.join(ok)), None, "{ok}");
        }
        assert_eq!(read_to_string(dir.join("a/up/f")).unwrap(), "text");
        for out in ["a/out", "a/out/f", "a/up/../out/f", "chain/x/y", "file"] {
            let at = dir.join(out);
            assert!(away(&at).unwrap().contains("no-such-share"), "{out}");
            for e in [
                metadata(&at).unwrap_err(),
                read_dir(&at).err().unwrap(),
                open(&at).unwrap_err(),
                at.real_path().unwrap_err(),
            ] {
                assert!(e.to_string().contains("another computer"), "{out}: {e}");
            }
            assert!(at.is_there() && !at.is_a_dir() && !at.is_a_file());
        }
        // The link itself is here.
        assert!(symlink_metadata(dir.join("a/out")).is_ok());
        assert!(symlink_metadata(dir.join("a/out/f")).is_err());
        assert!(metadata(dir.join("circle/x")).is_err());
        // Windows leaves out a dot or a space at the end of a name, but not in the form that a
        // path has once links are out of it.
        fs::create_dir_all(dir.join("p/real")).unwrap();
        fs::write(dir.join("p/real/x.js"), "text").unwrap();
        symlink_dir(r"\\localhost\no-such-share\x", dir.join("p/lnk")).unwrap();
        crate::skill_check::tests::link(&dir.join("j"), &dir.join("p"));
        for top in ["p", "j"] {
            let top = dir.join(top);
            opened([top.clone()], || {
                for name in [
                    "./lnk./x.js",
                    "lnk /x.js",
                    "lnk. ./x.js",
                    "lnk.",
                    "lnk::$INDEX_ALLOCATION/x.js",
                    "real/../lnk./x.js",
                ] {
                    let e = metadata(top.join(name)).unwrap_err();
                    assert!(
                        !e.to_string().contains("os error 67"),
                        "{top:?} {name}: {e}"
                    );
                    let e = open(top.join(name)).unwrap_err();
                    assert!(
                        !e.to_string().contains("os error 67"),
                        "{top:?} {name}: {e}"
                    );
                    let e = read_dir(top.join(name)).err().unwrap();
                    assert!(
                        !e.to_string().contains("os error 67"),
                        "{top:?} {name}: {e}"
                    );
                    if !name.contains(':') {
                        assert!(away(&top.join(name)).is_some(), "{top:?} {name}");
                    }
                }
                // What is here is found as Windows does.
                let text = read_to_string(top.join("real./x.js."));
                assert_eq!(text.unwrap(), "text", "{top:?}");
                let list = read_dir(top.join("real")).unwrap();
                let list: Vec<_> = list.map(|e| e.unwrap().path()).collect();
                assert_eq!(list, [top.join("real").join("x.js")]);
            });
        }
        // A link is followed by its very words, also by Windows.
        let real = dir.canonicalize().unwrap();
        fs::create_dir(real.join("odd.")).unwrap();
        fs::write(real.join("odd.").join("f"), "odd").unwrap();
        fs::create_dir(dir.join("odd")).unwrap();
        fs::write(dir.join("odd/f"), "even").unwrap();
        symlink_dir("odd.", dir.join("to-odd")).unwrap();
        let read = [
            fs::read_to_string(dir.join("to-odd/f")).unwrap(),
            read_to_string(dir.join("to-odd/f")).unwrap(),
        ];
        fs::remove_file(real.join("odd.").join("f")).unwrap();
        fs::remove_dir(real.join("odd.")).unwrap();
        assert_eq!(read, ["odd", "odd"]);
        // The user has opened a folder behind it.
        opened([dir.join("chain/p")], || {
            assert_eq!(away(&dir.join("chain/p/f")), None);
            assert!(away(&dir.join("file")).is_some());
        });
        assert!(away(&dir.join("chain/p/f")).is_some());
    }
}
