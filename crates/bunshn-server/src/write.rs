//! Saving a file that the user edited in the app (`Request::WriteFile`). Whoever else writes it
//! is never overwritten: the text is based on a version, and saved only while the file is still
//! that. The new text is written beside the file first and then takes its place, so a full disk
//! or a crash leaves the old one. Its contents go to no log and no error.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context as _, Result, bail};
use bunshn_client::edit::keep_ends;
use bunshn_protocol::Written;

use crate::files::{BOM, READ_MAX, read_file, resolve, version_of};

/// One save at a time: two clients that saw the same version cannot both be first.
static SAVING: Mutex<()> = Mutex::new(());

/// Save `text`, whose lines end in `\n`, as the file `rel` in `root`. `base` is the version that
/// was edited; `None` makes a file that must not be there.
pub fn write_file(root: &Path, rel: &str, base: Option<&str>, text: &str) -> Result<Written> {
    if text.contains('\0') {
        bail!("this is not text");
    }
    let _one = SAVING.lock().unwrap_or_else(|p| p.into_inner());
    let path = match (resolve(root, rel), base) {
        (Ok(path), Some(_)) => path,
        // Someone else made it again.
        (Ok(_), None) => return Ok(Written::Changed(read_file(root, rel)?)),
        (Err(_), None) => place_of_new(root, rel)?,
        (Err(e), Some(_)) => {
            // Gone, or a path that is refused.
            place_of_new(root, rel).map_err(|_| e)?;
            return Ok(Written::Gone);
        }
    };
    let inside = path.strip_prefix(resolve(root, "")?).unwrap_or(&path);
    // `resolve` looks at the first folder only. Hooks and settings of a repository inside this
    // one are commands too.
    let git = |c: std::path::Component| c.as_os_str().eq_ignore_ascii_case(".git");
    if inside.components().any(git) {
        bail!("invalid path: {rel}");
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        bail!("invalid path: {rel}");
    };
    let new = match base {
        None => text.to_owned(),
        Some(base) => {
            // Also says so when the user may not write it: what comes after would replace it.
            let mut open = fs::OpenOptions::new();
            let file = open.read(true).write(true).open(&path);
            let file = file.with_context(|| format!("{rel} cannot be written"))?;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.len() > READ_MAX {
                bail!("{rel} is not a file that can be edited here");
            }
            drop(file);
            let now = fs::read(&path)?;
            if version_of(&now) != base {
                return Ok(Written::Changed(read_file(root, rel)?));
            }
            let now = String::from_utf8(now).ok().filter(|t| !t.contains('\0'));
            let now = now.with_context(|| format!("{rel} is not UTF-8 text"))?;
            match now.strip_prefix(BOM) {
                Some(now) => format!("{BOM}{}", keep_ends(now, text)),
                None => keep_ends(&now, text),
            }
        }
    };
    if new.len() as u64 > READ_MAX {
        bail!("the file would be over 1 MiB");
    }
    let version = version_of(new.as_bytes());
    if base == Some(version.as_str()) {
        return Ok(Written::Saved { version });
    }
    let beside = Beside(folder.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    )));
    let mut open = fs::OpenOptions::new();
    let file = open.write(true).create_new(true).open(&beside.0);
    let mut file = file.with_context(|| format!("could not write beside {rel}"))?;
    if base.is_some() {
        same_rights(&path, &file).with_context(|| format!("could not keep the rights of {rel}"))?;
    }
    file.write_all(new.as_bytes())
        .and_then(|()| file.sync_all())
        .with_context(|| format!("could not write {rel}"))?;
    drop(file);
    // An agent may have written it since: programs do not wait for the lock.
    match (fs::read(&path), base) {
        (Ok(now), Some(base)) if version_of(&now) == base => {}
        (Err(e), None) if e.kind() == ErrorKind::NotFound => {}
        (Err(e), Some(_)) if e.kind() == ErrorKind::NotFound => return Ok(Written::Gone),
        (Ok(_), _) => return Ok(Written::Changed(read_file(root, rel)?)),
        (Err(e), _) => return Err(e).with_context(|| format!("reading {rel}")),
    }
    swap(&beside.0, &path, base.is_some()).with_context(|| format!("could not write {rel}"))?;
    Ok(Written::Saved { version })
}

/// The file beside the one that is saved. Removed unless it took that one's place.
struct Beside(PathBuf);

impl Drop for Beside {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Where a file that is not there would be: in a folder that is, by a plain name.
fn place_of_new(root: &Path, rel: &str) -> Result<PathBuf> {
    let clean = crate::checkpoint::clean_path(rel)?;
    let (folder, name) = clean.rsplit_once('/').unwrap_or(("", &clean));
    // Windows reads these as something else than a name, such as `GIT~1` or `a.txt:stream`.
    let odd = |c: char| c.is_control() || (cfg!(windows) && "<>:\"|?*~".contains(c));
    let end = name.ends_with(['.', ' ']);
    if name.contains(odd) || (cfg!(windows) && end) || name.eq_ignore_ascii_case(".git") {
        bail!("invalid path: {rel}");
    }
    let path = resolve(root, folder)?.join(name);
    // A link to nowhere: writing would replace it.
    if path.symlink_metadata().is_ok() {
        bail!("no such path: {rel}");
    }
    Ok(path)
}

/// Give `new` the owner and the rights of the file at `old`.
#[cfg(unix)]
fn same_rights(old: &Path, new: &fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, fchown};
    let (old, is) = (fs::metadata(old)?, new.metadata()?);
    if (old.uid(), old.gid()) != (is.uid(), is.gid()) {
        fchown(new, Some(old.uid()), Some(old.gid()))?;
    }
    new.set_permissions(old.permissions())
}

/// `ReplaceFileW` keeps them.
#[cfg(windows)]
fn same_rights(_: &Path, _: &fs::File) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn swap(new: &Path, old: &Path, _: bool) -> std::io::Result<()> {
    fs::rename(new, old)
}

/// The access rules, attributes and streams of the old file stay.
#[cfg(windows)]
fn swap(new: &Path, old: &Path, there: bool) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    if !there {
        return fs::rename(new, old);
    }
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (old, new) = (wide(old), wide(new));
    let none = std::ptr::null();
    // SAFETY: both paths end in a zero and live until the call returns; the rest may be null.
    let done = unsafe {
        ReplaceFileW(
            old.as_ptr(),
            new.as_ptr(),
            none,
            0,
            none.cast(),
            none.cast(),
        )
    };
    match done {
        0 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = crate::temp::temp_dir(name);
        fs::create_dir_all(d.join(".git/hooks")).unwrap();
        fs::create_dir_all(d.join("sub/.git/hooks")).unwrap();
        fs::write(d.join("a.txt"), "one\r\ntwo\r\n").unwrap();
        d
    }

    fn version(d: &Path, rel: &str) -> String {
        read_file(d, rel).unwrap().version.unwrap()
    }

    fn left(d: &Path) -> Vec<String> {
        let all = fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name());
        let mut all: Vec<_> = all.map(|n| n.to_string_lossy().into_owned()).collect();
        all.sort();
        all
    }

    #[test]
    fn a_save_keeps_the_file_as_it_was_but_for_the_text() {
        let d = folder("write");
        let v = version(&d, "a.txt");
        let saved = write_file(&d, "a.txt", Some(&v), "one\n2\n").unwrap();
        assert_eq!(fs::read(d.join("a.txt")).unwrap(), b"one\r\n2\r\n");
        let v = version(&d, "a.txt");
        assert_eq!(saved, Written::Saved { version: v });
        assert_eq!(
            left(&d),
            [".git", "a.txt", "sub"],
            "nothing stays beside it"
        );

        fs::write(d.join("bom.txt"), "\u{feff}a\n").unwrap();
        let f = read_file(&d, "bom.txt").unwrap();
        assert_eq!(f.text.as_deref(), Some("a\n"));
        write_file(&d, "bom.txt", f.version.as_deref(), "b\n").unwrap();
        assert_eq!(
            fs::read(d.join("bom.txt")).unwrap(),
            "\u{feff}b\n".as_bytes()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let run = d.join("run.sh");
            fs::write(&run, "a\n").unwrap();
            fs::set_permissions(&run, fs::Permissions::from_mode(0o750)).unwrap();
            write_file(&d, "run.sh", Some(&version(&d, "run.sh")), "b\n").unwrap();
            assert_eq!(
                fs::metadata(&run).unwrap().permissions().mode() & 0o777,
                0o750
            );
        }
    }

    #[test]
    fn a_file_that_changed_meanwhile_is_left_alone() {
        let d = folder("write");
        let v = version(&d, "a.txt");
        fs::write(d.join("a.txt"), "agent\n").unwrap();
        let Written::Changed(now) = write_file(&d, "a.txt", Some(&v), "mine\n").unwrap() else {
            panic!("saved over it");
        };
        assert_eq!(now.text.as_deref(), Some("agent\n"));
        assert_eq!(fs::read(d.join("a.txt")).unwrap(), b"agent\n");

        fs::remove_file(d.join("a.txt")).unwrap();
        let gone = write_file(&d, "a.txt", now.version.as_deref(), "mine\n").unwrap();
        assert_eq!(gone, Written::Gone);
        assert!(!d.join("a.txt").exists());
        // Save again.
        let made = write_file(&d, "a.txt", None, "mine\n").unwrap();
        assert!(matches!(made, Written::Saved { .. }));
        let there = write_file(&d, "a.txt", None, "other\n").unwrap();
        assert!(matches!(there, Written::Changed(_)));
        assert_eq!(fs::read(d.join("a.txt")).unwrap(), b"mine\n");
    }

    /// Of two saves of the same version, exactly one is taken.
    #[test]
    fn two_writers_never_both_win() {
        let d = folder("write");
        for _ in 0..20 {
            let v = version(&d, "a.txt");
            let taken = std::thread::scope(|s| {
                let save = |n: usize| {
                    let (d, v) = (&d, &v);
                    s.spawn(move || {
                        let text = format!("{n} {v}\n");
                        let saved = write_file(d, "a.txt", Some(v), &text).unwrap();
                        matches!(saved, Written::Saved { .. })
                    })
                };
                let all: Vec<_> = (0..4).map(save).collect();
                all.into_iter()
                    .map(|t| t.join().unwrap())
                    .filter(|t| *t)
                    .count()
            });
            assert_eq!(taken, 1);
        }
    }

    #[test]
    fn what_cannot_be_edited_is_refused() {
        let (d, outside) = (folder("write"), folder("write"));
        for p in [
            "../x.txt",
            "/etc/x",
            ".git/hooks/pre-commit",
            "sub/.git/hooks/pre-commit",
            "sub",
            "none/a.txt",
        ] {
            for base in [None, Some("0")] {
                let saved = write_file(&d, p, base, "x");
                assert!(!matches!(saved, Ok(Written::Saved { .. })), "{p} {base:?}");
            }
        }
        assert_eq!(left(&d.join("sub/.git/hooks")), [""; 0]);
        #[cfg(windows)]
        for p in ["GIT~1", "a.txt:x", "b.", "b "] {
            assert!(write_file(&d, p, None, "x").is_err(), "{p}");
        }
        let link = d.join("out");
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &outside])
            .output()
            .unwrap()
            .status
            .success();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        assert!(made, "could not make a link");
        let v = version(&outside, "a.txt");
        assert!(write_file(&d, "out/a.txt", Some(&v), "x").is_err());
        assert!(write_file(&d, "out/new.txt", None, "x").is_err());
        assert_eq!(left(&outside), [".git", "a.txt", "sub"]);

        // Cut off, binary or not UTF-8: read without a version, and refused with any.
        let long = vec![b'a'; READ_MAX as usize + 1];
        for (name, bytes) in [("long", &long[..]), ("bin", b"a\0b"), ("latin", b"caf\xe9")] {
            fs::write(d.join(name), bytes).unwrap();
            assert_eq!(read_file(&d, name).unwrap().version, None, "{name}");
            let v = version_of(bytes);
            assert!(write_file(&d, name, Some(&v), "x").is_err());
        }
        let v = version(&d, "a.txt");
        assert!(write_file(&d, "a.txt", Some(&v), "a\0b").is_err());
        assert!(write_file(&d, "a.txt", Some(&v), &"a".repeat(long.len())).is_err());

        // No right to write it.
        let mut rights = fs::metadata(d.join("a.txt")).unwrap().permissions();
        rights.set_readonly(true);
        fs::set_permissions(d.join("a.txt"), rights.clone()).unwrap();
        assert!(write_file(&d, "a.txt", Some(&v), "x\n").is_err());
        assert_eq!(fs::read(d.join("a.txt")).unwrap(), b"one\r\ntwo\r\n");
        assert!(left(&d).iter().all(|n| !n.ends_with(".tmp")));
        #[expect(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        fs::set_permissions(d.join("a.txt"), rights).unwrap();
    }
}
