//! Reading what a project brings before anybody has said yes to it, without a step to another
//! computer: Windows signs the user in where it looks. So links are read here and followed by their
//! own words, and one that leads there is never opened. All that `project_trust.rs`,
//! `skill_check.rs` and `marketplaces.rs` look at goes through here.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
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
    // Elsewhere nobody signs in by looking.
    let real = cfg!(windows).then(|| resolve(&flat(path), 0))?;
    real.err().map(|e| e.to)
}

/// `path` as Windows takes it: `..` goes by the words, before any link.
fn flat(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            // Above the root is the root.
            Component::ParentDir if out.has_root() => {}
            part => out.push(part),
        }
    }
    out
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
    resolve(&flat(&dir.join(to)), links + 1)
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

/// `path`, if nothing on the way leads away.
fn check(path: &Path) -> io::Result<&Path> {
    match away(path) {
        None => Ok(path),
        Some(to) => Err(io::Error::other(Away { to })),
    }
}

pub fn metadata(path: impl AsRef<Path>) -> io::Result<fs::Metadata> {
    fs::metadata(check(path.as_ref())?)
}

/// Of a link itself, wherever that leads.
pub fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<fs::Metadata> {
    let path = flat(path.as_ref());
    if let Some(dir) = path.parent() {
        check(dir)?;
    }
    fs::symlink_metadata(path)
}

pub fn read_dir(path: impl AsRef<Path>) -> io::Result<fs::ReadDir> {
    fs::read_dir(check(path.as_ref())?)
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
        away(self).is_some() || self.exists()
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
        assert_eq!(read_to_string(&dir.join("a/up/f")).unwrap(), "text");
        for out in ["a/out", "a/out/f", "a/up/../out/f", "chain/x/y", "file"] {
            let at = dir.join(out);
            assert!(away(&at).unwrap().contains("no-such-share"), "{out}");
            for e in [
                metadata(&at).unwrap_err(),
                read_dir(&at).unwrap_err(),
                open(&at).unwrap_err(),
                at.real_path().unwrap_err(),
            ] {
                assert!(e.to_string().contains("another computer"), "{out}: {e}");
            }
            assert!(at.is_there() && !at.is_a_dir() && !at.is_a_file());
        }
        // The link itself is here.
        assert!(symlink_metadata(&dir.join("a/out")).is_ok());
        assert!(symlink_metadata(&dir.join("a/out/f")).is_err());
        assert!(metadata(&dir.join("circle/x")).is_err());
        // The user has opened a folder behind it.
        opened([dir.join("chain/p")], || {
            assert_eq!(away(&dir.join("chain/p/f")), None);
            assert!(away(&dir.join("file")).is_some());
        });
        assert!(away(&dir.join("chain/p/f")).is_some());
    }
}
