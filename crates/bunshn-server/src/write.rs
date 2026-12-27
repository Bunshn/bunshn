//! Saving a file that the user edited in the app (`Request::WriteFile`). Whoever else writes it
//! is never overwritten: the text is based on a version, and saved only while the file is still
//! that. The new text is written beside the file first and then takes its place, so a full disk
//! or a crash leaves the old one. Its contents go to no log and no error.

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use bunshn_client::edit::keep_ends;
use bunshn_protocol::Written;

use crate::files::{BOM, READ_MAX, read_file, resolve, version_of};

/// One save at a time: two clients that saw the same version cannot both be first.
static SAVING: Mutex<()> = Mutex::new(());

/// The folders that `tidy` has looked through since the server started.
static TIDIED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// The user opens the file: clean up what a crash left beside it, and remember its rights in
/// case it is deleted and saved again.
pub fn opened(root: &Path, rel: &str) {
    if let Ok(path) = resolve(root, rel)
        && let Some(folder) = path.parent()
    {
        tidy(folder);
        #[cfg(unix)]
        rights::remember(&path);
    }
}

/// Remove what saves that were cut off left in the folder, once in a run of the server. Only
/// where the file itself is there: else it may be all that is left of it.
fn tidy(folder: &Path) {
    let mut tidied = TIDIED.lock().unwrap_or_else(|p| p.into_inner());
    if tidied.contains(folder) {
        return;
    }
    let mut all = true;
    for e in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = e.file_name();
        let Some(of) = name.to_str().and_then(beside_of) else {
            continue;
        };
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() || !folder.join(of).is_file() {
            continue;
        }
        // Another server may be saving there right now.
        let age = meta.modified().ok().and_then(|at| at.elapsed().ok());
        if age.is_some_and(|age| age > Duration::from_secs(60)) {
            let _ = fs::remove_file(e.path());
        } else {
            all = false;
        }
    }
    if all {
        tidied.insert(folder.to_owned());
    }
}

/// The name of the file that a save put `name` beside.
fn beside_of(name: &str) -> Option<&str> {
    let name = name.strip_prefix('.')?;
    let name = name
        .strip_suffix(".tmp")
        .or_else(|| name.strip_suffix(".old"))?;
    let (of, id) = name.rsplit_once('.')?;
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    (!of.is_empty() && id.len() == 32 && id.bytes().all(hex)).then_some(of)
}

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
    match base {
        Some(_) => same_rights(&path, &file),
        #[cfg(unix)]
        None => rights::give(&path, &file),
        #[cfg(not(unix))]
        None => Ok(()),
    }
    .with_context(|| format!("could not keep the rights of {rel}"))?;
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
    if let Err(e) = swap(&beside.0, &path, base.is_some()) {
        if base.is_some() && !path.exists() {
            // All that is left of it.
            std::mem::forget(beside);
        }
        return Err(e).with_context(|| format!("could not write {rel}"));
    }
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

/// The rights that files had when they were last opened: one that was deleted is saved again with
/// them, so that a `.env` only its owner could read stays that.
#[cfg(unix)]
mod rights {
    use std::collections::HashMap;
    use std::fs::{self, File, Permissions};
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};

    static KNOWN: LazyLock<Mutex<HashMap<PathBuf, u32>>> = LazyLock::new(Default::default);

    pub fn remember(path: &Path) {
        let Ok(meta) = fs::metadata(path) else { return };
        let mut known = KNOWN.lock().unwrap_or_else(|p| p.into_inner());
        if known.len() >= 10_000 {
            known.clear();
        }
        known.insert(path.to_owned(), meta.permissions().mode() & 0o777);
    }

    pub fn give(path: &Path, new: &File) -> std::io::Result<()> {
        let known = KNOWN.lock().unwrap_or_else(|p| p.into_inner());
        match known.get(path) {
            Some(mode) => new.set_permissions(Permissions::from_mode(*mode)),
            None => Ok(()),
        }
    }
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
    match there {
        true => swap_by(new, old, replace),
        false => fs::rename(new, old),
    }
}

/// `replace` can fail with the old file moved away already (`ERROR_UNABLE_TO_MOVE_REPLACEMENT_2`):
/// then it goes back.
#[cfg(windows)]
fn swap_by(
    new: &Path,
    old: &Path,
    replace: impl FnOnce(&Path, &Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let was = new.with_extension("old");
    let done = replace(old, new, &was);
    if done.is_err() && !old.exists() {
        fs::rename(&was, old)?;
    }
    let _ = fs::remove_file(&was);
    done
}

/// Put `new` in the place of `old`, which stays as `was`.
#[cfg(windows)]
fn replace(old: &Path, new: &Path, was: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (old, new, was) = (wide(old), wide(new), wide(was));
    let none = std::ptr::null();
    // SAFETY: the paths end in a zero and live until the call returns; the rest may be null.
    let done = unsafe { ReplaceFileW(old.as_ptr(), new.as_ptr(), was.as_ptr(), 0, none, none) };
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

    /// However far the system got before it failed, the old file is there afterwards.
    #[cfg(windows)]
    #[test]
    fn a_swap_that_fails_leaves_the_old_file() {
        let d = folder("write");
        let (old, new) = (d.join("a.txt"), d.join(".a.txt.0.tmp"));
        let failed = || Err(std::io::Error::from_raw_os_error(1177));
        let moved = |old: &Path, _: &Path, was: &Path| {
            fs::rename(old, was).unwrap();
            failed()
        };
        for moves in [false, true] {
            fs::write(&new, "new").unwrap();
            let done = match moves {
                true => swap_by(&new, &old, moved),
                false => swap_by(&new, &old, |_, _, _| failed()),
            };
            assert_eq!(done.unwrap_err().raw_os_error(), Some(1177));
            assert_eq!(fs::read(&old).unwrap(), b"one\r\ntwo\r\n");
            assert_eq!(fs::read(&new).unwrap(), b"new");
            assert_eq!(left(&d), [".a.txt.0.tmp", ".git", "a.txt", "sub"]);
        }
        // It cannot be put back: neither is thrown away.
        let gone = |old: &Path, _: &Path, _: &Path| {
            fs::remove_file(old).unwrap();
            failed()
        };
        assert!(swap_by(&new, &old, gone).is_err());
        assert_eq!(fs::read(&new).unwrap(), b"new");
    }

    #[test]
    fn what_a_crash_left_goes_when_the_file_is_opened() {
        let d = folder("write");
        let id = "0123456789abcdef0123456789abcdef";
        let put = |name: String, old: bool| {
            let file = fs::File::create(d.join(name)).unwrap();
            let ago = Duration::from_secs(if old { 3600 } else { 0 });
            file.set_modified(std::time::SystemTime::now() - ago)
                .unwrap();
        };
        put(format!(".a.txt.{id}.tmp"), true);
        put(format!(".a.txt.{id}.old"), true);
        // Its file is gone, it is not one of these, or it may be in use.
        let stay = [
            format!(".a.txt.{}.tmp", id.replace('0', "f")),
            format!(".gone.{id}.old"),
            ".a.txt.1.tmp".to_owned(),
            format!("a.txt.{id}.tmp"),
        ];
        for (n, name) in stay.iter().enumerate() {
            put(name.clone(), n > 0);
        }
        opened(&d, "a.txt");
        let mut want: Vec<&str> = stay.iter().map(|s| &**s).collect();
        want.extend([".git", "a.txt", "sub"]);
        want.sort();
        assert_eq!(left(&d), want);
        // The one that was in use is looked at again.
        put(stay[0].clone(), true);
        opened(&d, "a.txt");
        assert!(!d.join(&stay[0]).exists() && d.join(&stay[1]).exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_deleted_file_is_saved_again_with_its_rights() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = folder("write");
        let env = d.join(".env");
        fs::write(&env, "A=1\n").unwrap();
        fs::set_permissions(&env, fs::Permissions::from_mode(0o600)).unwrap();
        opened(&d, ".env");
        fs::remove_file(&env).unwrap();
        let made = write_file(&d, ".env", None, "A=2\n").unwrap();
        assert!(matches!(made, Written::Saved { .. }));
        let mode = fs::metadata(&env).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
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
