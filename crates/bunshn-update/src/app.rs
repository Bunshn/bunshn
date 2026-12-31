//! `Bunshn.app` on macOS. Its signature covers all that is in it, so nothing may be written inside:
//! the update folder is elsewhere, and an update replaces the whole app in one step. No program in
//! an app can do that to itself, so a copy of the app's `bunshn-updater` does, when the app and its
//! server have ended.
//!
//! What asks nothing of macOS compiles everywhere, so that the tests run everywhere.

use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use ring::digest;

use crate::{
    BACKUP, DESKTOP, Folder, KEYS, ON_TRIAL, Programs, SERVER_END, Swapped, TRIAL, TRIED, UPDATER,
    Version, hex, probe, system_program, wait_for_server_end,
};

/// The one thing in the download.
pub(crate) const BUNDLE: &str = "Bunshn.app";
const PROGRAMS: &str = "Contents/MacOS";

/// Why an app cannot replace itself where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// The user can help it: the app has to be in Applications.
    Move,
    Cannot,
}

/// The app that has its programs in `dir`. A start through a link keeps the link's name, so this
/// asks for the real folder.
pub(crate) fn of_programs(dir: &Path) -> Option<PathBuf> {
    let dir = fs::canonicalize(dir).ok()?;
    let app = dir.ends_with(PROGRAMS).then(|| dir.parent()?.parent())??;
    app.extension()
        .is_some_and(|e| e == "app")
        .then(|| app.to_owned())
}

pub(crate) fn programs(app: &Path) -> PathBuf {
    app.join(PROGRAMS)
}

/// The update folder of `app`: one for each place, as several can be installed. Not in the data
/// folder, as instances with data of their own share an app.
pub(crate) fn files(app: &Path) -> PathBuf {
    let place = digest::digest(&digest::SHA256, app.as_os_str().as_encoded_bytes());
    let name = &hex(place.as_ref())[..16];
    // Without a home there is no such folder, and no update: nothing can be made in a file.
    let home = std::env::home_dir().filter(|h| h.is_absolute());
    let home = home.unwrap_or_else(|| "/dev/null".into());
    home.join("Library/Application Support/bunshn-app")
        .join(name)
}

pub(crate) fn hold(app: &Path, files: &Path) -> Option<Hold> {
    // macOS runs a marked app from a hidden read-only copy until Finder has moved it.
    let hidden = app.iter().any(|c| c == "AppTranslocation");
    // It asks before a program may change something in these.
    let home = std::env::home_dir().unwrap_or_default();
    let home = fs::canonicalize(&home).unwrap_or(home);
    let guarded = ["Downloads", "Desktop", "Documents"];
    if hidden || guarded.iter().any(|d| app.starts_with(home.join(d))) {
        return Some(Hold::Move);
    }
    let Some(parent) = app.parent() else {
        return Some(Hold::Cannot);
    };
    for dir in [parent, app] {
        match sys::may_write(dir) {
            Err(e) if e.kind() == io::ErrorKind::ReadOnlyFilesystem => return Some(Hold::Move),
            Err(_) => return Some(Hold::Cannot),
            Ok(()) => {}
        }
    }
    // One step puts another app there only on the same disk.
    let ready = private_dir(files).and_then(|()| Ok(disk_and_id(files)?.0 == disk_and_id(app)?.0));
    (!ready.unwrap_or(false)).then_some(Hold::Cannot)
}

fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// The number of a folder on its disk. It keeps it when it gets another place, so it tells which
/// of two apps is where, without starting either.
pub(crate) type Id = u64;

pub(crate) fn id(path: &Path) -> io::Result<Id> {
    Ok(disk_and_id(path)?.1)
}

/// The number of a disk is another one after a restart of the Mac: never keep it.
#[cfg(unix)]
fn disk_and_id(path: &Path) -> io::Result<(u64, Id)> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = fs::symlink_metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn disk_and_id(_: &Path) -> io::Result<(u64, Id)> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Write every file under `dir` to the disk itself.
pub(crate) fn sync_all(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_all(&entry.path())?;
        } else if kind.is_file() {
            fs::File::open(entry.path())?.sync_all()?;
        }
    }
    Ok(())
}

/// Give two apps on one disk each other's place. On macOS in one step: there is a whole app in its
/// place at every moment.
pub(crate) fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    sys::exchange(a, b)
}

/// The Bunshn windows that run from `app`.
pub(crate) fn windows(app: &Path) -> Vec<i32> {
    sys::running(&programs(app).join(DESKTOP))
}

/// End them, as `open` is all that this program started.
pub(crate) fn end_windows(app: &Path) -> Result<()> {
    windows(app).into_iter().for_each(sys::kill);
    ensure!(none_left(app), "it does not end");
    Ok(())
}

pub(crate) fn none_left(app: &Path) -> bool {
    let began = Instant::now();
    while !windows(app).is_empty() {
        if began.elapsed() > SERVER_END {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// The new app is whole and names itself Bunshn. Who made it only the signed list says: this
/// signature has no name.
#[allow(clippy::disallowed_methods)]
fn seal(app: &Path) -> Result<()> {
    let sign = |args: &[&str]| {
        let mut cmd = Command::new(system_program("codesign")?);
        let done = cmd.args(args).arg(app).stdin(Stdio::null()).output()?;
        let why = String::from_utf8_lossy(&done.stderr);
        ensure!(done.status.success(), "its signature: {}", why.trim());
        Ok(())
    };
    sign(&["--verify", "--deep", "--strict"])?;
    sign(&["--verify", "-R", "=identifier \"dev.bunshn.desktop\""])
}

/// macOS would ask about the new app or something in it, or refuse it. Bunshn does not take the
/// mark away. What cannot be looked into counts as marked.
pub(crate) fn marked(path: &Path) -> bool {
    sys::has_attribute(path, c"com.apple.quarantine")
        || fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
            && fs::read_dir(path).map_or(true, |mut inside| {
                inside.any(|entry| entry.map_or(true, |e| marked(&e.path())))
            })
}

/// Open `app` as the Dock does, so that what macOS allows is the app's own and not this program's.
/// With `-W` that ends when the app does, but with the same code for a quit, a crash and a kill:
/// it says nothing about how the app ended. Without `-n` macOS shows a Bunshn that runs already.
#[allow(clippy::disallowed_methods)]
fn open(how: &[&str], app: &Path, args: &[String], more: &str) -> Result<Child> {
    let mut cmd = Command::new(system_program("open")?);
    cmd.args(how)
        .arg(app)
        .arg("--args")
        .args(args)
        .arg(more)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd.spawn()?)
}

impl Folder {
    /// Start the updater. It waits until this program has ended, so keep what this returns until
    /// then; it opens Bunshn again with `args`, whatever becomes of the update.
    #[allow(clippy::disallowed_methods)]
    pub fn hand_over(&self, data: &Path, args: &[String]) -> Result<Child> {
        let app = self.app.as_ref().context("this is not an app")?;
        private_dir(&self.files)?;
        let helper = self.at(UPDATER);
        // An update that was cut off is settled by the updater that began it, of the version before
        // it: that one has worked on this Mac. Not if it is damaged.
        let began = self.cut_off().filter(|_| helper.is_file());
        if !began.is_some_and(|note| probe(&helper, note.from).is_ok()) {
            // Never written over: macOS ends a program whose file changes. And only the content:
            // a mark for Gatekeeper is on the app, which the user has allowed.
            let part = self.at("updater.part");
            let _ = fs::remove_file(&part);
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o700);
            let mut to = options.open(&part)?;
            io::copy(&mut fs::File::open(programs(app).join(UPDATER))?, &mut to)?;
            // Before the rename relies on it: the computer may go off.
            to.sync_all()?;
            drop(to);
            fs::rename(&part, &helper)?;
        }
        let mut cmd = Command::new(&helper);
        cmd.arg(app)
            .arg(data)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // What ends the app's own group is not meant for it.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        Ok(cmd.spawn()?)
    }

    /// Why there is nothing to install now, once this holds `lock`. Never while an update is on
    /// trial: no app may be opened before that is settled, and `update_app` does it or says why not.
    fn not_now(
        &self,
        waited: bool,
        still_runs: impl FnOnce() -> bool,
        log: &dyn Fn(&str),
    ) -> Option<Next> {
        if self.on_trial() {
            return None;
        }
        if waited {
            return Some(Next::Show);
        }
        // Nothing is replaced under a server that goes on, or another window of this app.
        still_runs().then(|| {
            log("an update waits: Bunshn still runs");
            Next::Open
        })
    }

    /// What the updater does, but for its waits and starts. This holds `lock`, and `not_now` had
    /// nothing against it.
    fn update_app(
        &self,
        data: &Path,
        keys: &str,
        from: Version,
        programs: &Programs<'_>,
        log: &dyn Fn(&str),
    ) -> Next {
        let unsettled = |e: anyhow::Error| Next::Broken(crate::unsettled(&e));
        if self.on_trial() {
            return match self.settle(data, from) {
                Ok(_) => {
                    log("an update was cut off, and is settled");
                    self.sweep();
                    Next::Open
                }
                Err(e) => unsettled(e),
            };
        }
        let _ = fs::remove_dir_all(data.join(BACKUP));
        let Some(_loading) = self.lock("loading") else {
            return Next::Open;
        };
        let Some((to, _)) = self.ready_with(keys, from) else {
            return Next::Open;
        };
        // The user may have installed another one while this waited.
        if let Err(e) = (programs.probe)(&self.dir.join(DESKTOP), from) {
            log(&format!(
                "{to} is not installed: the app is not {from} any more: {e:#}"
            ));
            return Next::Open;
        }
        let done = self.install(data, keys, from, programs);
        match done {
            Ok(Swapped::New) => {
                log(&format!("updated from {from} to {to}"));
                return Next::Runs;
            }
            Ok(Swapped::Back(why)) => {
                log(&format!("{to} does not work here, {from} stays: {why}"));
            }
            Err(e) if self.on_trial() => return unsettled(e),
            Err(e) => log(&format!("{to} could not be installed, {from} stays: {e:#}")),
        }
        self.sweep();
        Next::Open
    }
}

/// What is left to do after an update.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// The new version runs.
    Runs,
    /// Open the app that is there.
    Open,
    /// The same, or show it if it runs: another updater has just opened it.
    Show,
    /// Its data is not fit to be opened. For the user.
    Broken(String),
}

/// `bunshn-updater APP DATA ARGS...`: replaces APP by the version that it has downloaded, and opens
/// it with ARGS. It waits for the end of its stdin, which is that of the Bunshn that started it.
pub fn updater(mut args: impl Iterator<Item = String>) -> Result<()> {
    ensure!(cfg!(target_os = "macos"), "only for macOS");
    let (app, data) = args.next().zip(args.next()).context("APP DATA ARGS...")?;
    let args: Vec<_> = args.collect();
    let data = PathBuf::from(data);
    let here = Folder::at_dir(programs(Path::new(&app)));
    let app = here.app.as_ref().context("not an app")?;
    io::copy(&mut io::stdin(), &mut io::sink())?;

    let log = |text: &str| {
        let log = data.join("desktop.log");
        let log = fs::OpenOptions::new().create(true).append(true).open(log);
        let _ = log.and_then(|mut f| f.write_all(format!("{text}\n").as_bytes()));
    };
    let open_again = |how: &[&str]| {
        let mut opened = open(how, app, &args, TRIED)?;
        opened.wait().map(drop).context("open")
    };
    let lock = fs::File::create(here.at("lock"))?;
    // Another updater is at it: the user has opened Bunshn meanwhile.
    let waited = lock.try_lock().is_err();
    if waited {
        lock.lock()?;
    }
    let still_runs = || !wait_for_server_end(&data) || !none_left(app);
    let from = Version::parse(crate::CURRENT).context("a build of your own")?;
    let programs = Programs {
        seal: &seal,
        probe: &probe,
        start: &|_| open(&["-n", "-W"], app, &args, ON_TRIAL),
        trial: TRIAL,
    };
    let next = here.not_now(waited, still_runs, &log);
    match next.unwrap_or_else(|| here.update_app(&data, KEYS, from, &programs, &log)) {
        Next::Runs => Ok(()),
        Next::Open => open_again(&["-n"]),
        Next::Show => open_again(&[]),
        Next::Broken(why) => {
            log(&why);
            alert(&why)
        }
    }
}

/// macOS: tell the user, when there is no window. Returns once that is read.
#[allow(clippy::disallowed_methods)]
pub fn alert(text: &str) -> Result<()> {
    let mut cmd = Command::new(system_program("osascript")?);
    let done = cmd.args(alert_args(text)).stdin(Stdio::null()).status()?;
    ensure!(done.success(), "osascript: {done}");
    Ok(())
}

/// The text is an argument of the script and never a part of it.
fn alert_args(text: &str) -> [&str; 7] {
    let show = "display alert \"Bunshn\" message (item 1 of argv)";
    ["-e", "on run argv", "-e", show, "-e", "end run", text]
}

#[cfg(target_os = "macos")]
mod sys {
    use std::{
        ffi::{CStr, CString, OsStr},
        io,
        os::unix::ffi::OsStrExt as _,
        path::Path,
        ptr::null_mut,
    };

    fn c(path: &Path) -> io::Result<CString> {
        Ok(CString::new(path.as_os_str().as_bytes())?)
    }

    fn done(code: libc::c_int) -> io::Result<()> {
        match code {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn exchange(a: &Path, b: &Path) -> io::Result<()> {
        let (a, b) = (c(a)?, c(b)?);
        // SAFETY: NUL-terminated paths.
        done(unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) })
    }

    pub fn may_write(dir: &Path) -> io::Result<()> {
        let dir = c(dir)?;
        // SAFETY: a NUL-terminated path.
        done(unsafe { libc::access(dir.as_ptr(), libc::W_OK) })
    }

    pub fn has_attribute(path: &Path, name: &CStr) -> bool {
        let Ok(path) = c(path) else { return true };
        // SAFETY: NUL-terminated strings; without a buffer it only says how long the value is.
        let len = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                null_mut(),
                0,
                0,
                libc::XATTR_NOFOLLOW,
            )
        };
        len >= 0
    }

    pub fn running(program: &Path) -> Vec<i32> {
        // SAFETY: without a buffer it only says how many there are.
        let many = unsafe { libc::proc_listallpids(null_mut(), 0) };
        // Some may start meanwhile.
        let mut pids = vec![0i32; usize::try_from(many).unwrap_or(0) + 64];
        let size = size_of_val(pids.as_slice()) as libc::c_int;
        // SAFETY: a buffer with its size in bytes.
        let many = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
        pids.truncate(usize::try_from(many).unwrap_or(0));
        pids.retain(|&pid| {
            let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
            // SAFETY: a buffer with its size in bytes.
            let len =
                unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
            let len = usize::try_from(len).unwrap_or(0);
            pid > 0 && Path::new(OsStr::from_bytes(&path[..len])) == program
        });
        pids
    }

    pub fn kill(pid: i32) {
        // SAFETY: takes numbers only.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

/// For the tests of what is not macOS's.
#[cfg(not(target_os = "macos"))]
mod sys {
    use std::{ffi::CStr, fs, io, path::Path};

    pub fn exchange(a: &Path, b: &Path) -> io::Result<()> {
        let aside = b.with_extension("aside");
        fs::rename(a, &aside)?;
        fs::rename(b, a)?;
        fs::rename(aside, b)
    }

    pub fn may_write(_: &Path) -> io::Result<()> {
        Ok(())
    }

    /// A file with this name stands for one with a mark.
    pub fn has_attribute(path: &Path, _: &CStr) -> bool {
        path.ends_with("marked")
    }

    pub fn running(_: &Path) -> Vec<i32> {
        Vec::new()
    }

    pub fn kill(_: i32) {}
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tests::Install;

    fn update(i: &Install, start: &dyn Fn() -> Result<Child>) -> (Next, String) {
        let said = std::cell::RefCell::new(String::new());
        let programs = Programs {
            seal: &|_| Ok(()),
            probe: &|_, _| Ok(()),
            start: &|_| start(),
            trial: Duration::from_millis(500),
        };
        let log = |text: &str| said.borrow_mut().push_str(text);
        let from = Version::parse("0.5.0").unwrap();
        let keys = i.key.public();
        let next = i.here.update_app(&i.data, &keys, from, &programs, &log);
        (next, said.into_inner())
    }

    /// As `open` does, whatever became of the app.
    fn ends_well() -> Result<Child> {
        Ok(Command::new("true").spawn()?)
    }

    #[test]
    fn only_ok_says_that_a_new_app_works() {
        let i = Install::app("next");
        assert_eq!(update(&i, &|| panic!("nothing to install")).0, Next::Open);
        i.keep(&i.package).unwrap();
        let (next, said) = update(&i, &ends_well);
        assert_eq!(next, Next::Open);
        assert!(
            said.ends_with("0.5.0 stays: it ended before it was ready"),
            "{said}"
        );
        i.is_as_before();
        i.keep(&i.package).unwrap();
        let (next, said) = update(&i, &|| {
            fs::write(i.here.at("ok"), "0.6.0")?;
            ends_well()
        });
        assert_eq!(
            (next, said.as_str()),
            (Next::Runs, "updated from 0.5.0 to 0.6.0")
        );
        assert_eq!(i.programs(), "new new new");
    }

    #[test]
    fn an_app_is_not_opened_on_data_that_did_not_come_back() {
        let i = Install::app("unsettled");
        i.keep(&i.package).unwrap();
        let lock = fs::File::create(i.data.join(bunshn_protocol::SERVER_LOCK)).unwrap();
        let (next, _) = update(&i, &|| {
            lock.lock()?;
            ends_well()
        });
        assert!(matches!(next, Next::Broken(_)), "{next:?}");
        assert!(matches!(update(&i, &ends_well).0, Next::Broken(_)));
        lock.unlock().unwrap();
        // The next start settles it, and installs nothing at once.
        assert_eq!(update(&i, &|| panic!("started")).0, Next::Open);
        i.is_as_before();
    }

    #[test]
    fn the_updater_is_a_copy_outside_the_app() {
        let i = Install::app("copy");
        let app = i.here.app.clone().unwrap();
        let args = ["--data-dir".to_owned(), "a b".to_owned()];
        // It says what it is given, once its stdin ends.
        let script = "#!/bin/sh\n[ \"$1\" != --version ] || { echo updater 0.5.0; exit; }\n\
                      read x\nprintf '%s|' \"$0\" \"$@\" > \"$2/said\"\n";
        fs::write(programs(&app).join(UPDATER), script).unwrap();
        let mut child = i.here.hand_over(&i.data, &args).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        drop(child.stdin.take());
        child.wait().unwrap();
        let said = fs::read_to_string(i.data.join("said")).unwrap();
        let helper = i.here.at(UPDATER);
        let want = [&helper, &app, &i.data].map(|p| p.display().to_string());
        assert_eq!(said, format!("{}|--data-dir|a b|", want.join("|")));
        assert!(!helper.starts_with(&app));

        // One that has begun an update ends it.
        let note = format!("0.5.0\n0.6.0\n1 2\n{}", i.data.display());
        fs::write(i.here.at("swap"), note).unwrap();
        let another = format!("{script}# another\n");
        fs::write(programs(&app).join(UPDATER), &another).unwrap();
        i.here.hand_over(&i.data, &args).unwrap().wait().unwrap();
        assert_eq!(fs::read_to_string(&helper).unwrap(), script);

        // But not one that was cut short.
        for cut in ["", &script[..30]] {
            fs::write(&helper, cut).unwrap();
            i.here.hand_over(&i.data, &args).unwrap().wait().unwrap();
            assert_eq!(fs::read_to_string(&helper).unwrap(), another);
        }
    }

    /// The updater from where it has `lock`, with nothing to install.
    fn goes_on(i: &Install, waited: bool, runs: bool) -> (Next, String) {
        let said = std::cell::RefCell::new(String::new());
        let log = |text: &str| said.borrow_mut().push_str(text);
        let next = i.here.not_now(waited, || runs, &log);
        let next = next.unwrap_or_else(|| update(i, &|| panic!("started")).0);
        (next, said.into_inner())
    }

    #[test]
    fn an_update_on_trial_is_settled_before_any_app_opens() {
        let i = Install::app("early");
        assert_eq!(goes_on(&i, true, true).0, Next::Show);
        let (next, said) = goes_on(&i, false, true);
        assert_eq!(next, Next::Open);
        assert_eq!(said, "an update waits: Bunshn still runs");

        // After another updater, and beside a Bunshn that goes on.
        for (waited, runs) in [(true, false), (true, true), (false, true)] {
            i.keep(&i.package).unwrap();
            let lock = fs::File::create(i.data.join(bunshn_protocol::SERVER_LOCK)).unwrap();
            // Its undo fails: the new version is there, with its data.
            let (next, _) = update(&i, &|| {
                lock.lock()?;
                fs::write(i.data.join("bunshn.db"), "new db")?;
                ends_well()
            });
            assert!(matches!(next, Next::Broken(_)), "{next:?}");
            let (next, _) = goes_on(&i, waited, runs);
            let Next::Broken(why) = next else {
                panic!("{next:?}")
            };
            assert!(why.contains("a server still runs"), "{why}");
            assert!(i.here.on_trial());
            // Nothing runs any more.
            lock.unlock().unwrap();
            assert_eq!(goes_on(&i, waited, runs).0, Next::Open);
            i.is_as_before();
        }
    }

    #[test]
    fn an_app_that_was_replaced_meanwhile_stays() {
        let i = Install::app("meanwhile");
        i.keep(&i.package).unwrap();
        let said = std::cell::RefCell::new(String::new());
        let programs = Programs {
            seal: &|_| panic!("unpacked it"),
            probe: &|p, from| {
                assert_eq!(p, i.here.dir().join(DESKTOP));
                anyhow::bail!("not {from}")
            },
            start: &|_| panic!("started it"),
            trial: Duration::ZERO,
        };
        let log = |text: &str| said.borrow_mut().push_str(text);
        let (from, keys) = (Version::parse("0.5.0").unwrap(), i.key.public());
        let next = i.here.update_app(&i.data, &keys, from, &programs, &log);
        assert_eq!(next, Next::Open);
        assert!(said.borrow().contains("not 0.5.0 any more"), "{said:?}");
        i.is_as_before();
        assert_eq!((i.here.stuck(), i.here.bad()), (None, None));
    }

    #[test]
    fn a_mark_is_found_wherever_it_is() {
        let i = Install::app("mark");
        let app = i.here.app.clone().unwrap();
        assert!(!marked(&app) && !marked(&app.join("nothing")));
        let deep = programs(&app).join("licences/marked");
        fs::write(&deep, "").unwrap();
        if cfg!(target_os = "macos") {
            let mut cmd = Command::new("/usr/bin/xattr");
            cmd.args(["-w", "com.apple.quarantine", "0081;0;x;"]);
            assert!(cmd.arg(&deep).status().unwrap().success());
        }
        assert!(marked(&app) && marked(&deep));
    }

    #[test]
    fn an_alert_shows_the_text_and_does_not_run_it() {
        let text = "\" & (do shell script \"id\")";
        let args = alert_args(text);
        assert_eq!(args.iter().filter(|a| a.contains(text)).count(), 1);
        assert_eq!(args.last(), Some(&text));
    }

    #[test]
    fn an_app_is_known_by_its_real_folder() {
        let i = Install::app("place");
        let app = fs::canonicalize(i.here.app.as_ref().unwrap()).unwrap();
        let link = i.data.join("link");
        std::os::unix::fs::symlink(programs(&app), &link).unwrap();
        assert_eq!(of_programs(&link), Some(app.clone()));
        assert_eq!(of_programs(&app), None);
        assert_ne!(files(&app), files(Path::new("/Applications/Bunshn.app")));
        let hidden = Path::new("/private/var/folders/x/T/AppTranslocation/1/d/Bunshn.app");
        assert_eq!(hold(hidden, &i.here.files), Some(Hold::Move));
        let home = fs::canonicalize(std::env::home_dir().unwrap()).unwrap();
        let loads = home.join("Downloads/Bunshn.app");
        assert_eq!(hold(&loads, &i.here.files), Some(Hold::Move));
    }
}
