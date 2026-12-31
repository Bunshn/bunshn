//! When an update is installed (docs/RELEASING.md "Updates"): at a start of Bunshn, before anything
//! runs, and on trial until the new version has reached its server. What an update does to the
//! files is `bunshn-update`; the window's side is `updater.rs`.

use std::{
    fs, io,
    path::Path,
    process::{Child, Command, Stdio},
};

use anyhow::{Context as _, Result};
use bunshn_update::{
    BACKUP, DESKTOP, KEYS, ON_TRIAL, Programs, Swapped, TRIAL, TRIED, probe, server_running,
    unsettled, wait_for_server_end,
};
pub use bunshn_update::{
    CURRENT, EVERY, Folder, Got, Hold, Limited, Version, current, find, install_line, page, program,
};

/// Wait for the Bunshn that started this one to end (its end closes our stdin).
const AFTER_QUIT: &str = "--after-quit";

fn given(flag: &str) -> bool {
    std::env::args().any(|a| a == flag)
}

/// This program's arguments, to start it again with them.
fn own_args() -> impl Iterator<Item = std::ffi::OsString> {
    std::env::args_os()
        .skip(1)
        .filter(|a| a != ON_TRIAL && a != AFTER_QUIT && a != TRIED)
}

/// The Bunshn that this one starts. Kept to the end of this program: its stdin closes then.
static NEXT: std::sync::Mutex<Option<Child>> = std::sync::Mutex::new(None);

fn keep(next: Child) {
    *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some(next);
}

/// macOS: the updater goes on when this program has ended, and opens Bunshn again.
fn hand_over(here: &Folder, data: &Path) -> Result<()> {
    let args = own_args().map(|a| a.into_string().ok());
    let args: Option<Vec<_>> = args.collect();
    // The updater does not run where this program does.
    let data = std::path::absolute(data)?;
    keep(here.hand_over(&data, &args.context("its arguments")?)?);
    Ok(())
}

/// First thing in `main`: after "Restart to update", wait for the Bunshn that is quitting.
pub fn wait_for_quit(data: &Path) {
    if given(AFTER_QUIT) {
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        wait_for_server_end(data);
    }
}

/// Start this program again once this one has ended, with the update. The caller quits.
#[allow(clippy::disallowed_methods)]
pub fn start_after_quit(data: &Path) -> Result<()> {
    if let Some(here) = Folder::here().filter(Folder::is_app) {
        return hand_over(&here, data);
    }
    let mut cmd = Command::new(program().context("this program's file")?);
    cmd.args(own_args())
        .arg(AFTER_QUIT)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    keep(cmd.spawn()?);
    Ok(())
}

#[allow(clippy::disallowed_methods)]
fn start(program: &Path, on_trial: bool) -> Result<Child> {
    let mut cmd = Command::new(program);
    cmd.args(own_args()).args(on_trial.then_some(ON_TRIAL));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = cmd.spawn()?;
    // This program has no window, so Windows would open the new one's behind the others.
    #[cfg(windows)]
    // SAFETY: takes a process id only.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(child.id());
    }
    Ok(child)
}

/// Before the window opens and a server starts: install what was downloaded, or bring back what a
/// broken update replaced. True when this program should end: another version runs now, or the
/// data is not fit to be opened.
pub fn at_start(data: &Path, log: &dyn Fn(&str)) -> bool {
    let (Some(current), Some(here)) = (current(), Folder::here()) else {
        return false;
    };
    // On trial: the old version watches, and holds the lock.
    if given(ON_TRIAL) || !here.at("").is_dir() {
        return false;
    }
    let unsettled = |e: anyhow::Error| {
        let why = unsettled(&e);
        log(&why);
        tell(&why);
        true
    };
    if here.is_app() {
        if !for_updater(&here, data, given(TRIED)) {
            return false;
        }
        return match hand_over(&here, data) {
            Ok(()) => true,
            Err(e) if here.on_trial() => unsettled(e),
            Err(e) => {
                log(&format!("the updater does not start: {e:#}"));
                false
            }
        };
    }
    // The user may start Bunshn again while an update has no window yet. Going on would open the
    // data that it copies; so wait, and start what is there then.
    let Some(_lock) = here.lock("lock") else {
        if let Ok(lock) = fs::File::create(here.at("lock")) {
            let _ = lock.lock();
        }
        return start(&here.dir().join(DESKTOP), false).is_ok();
    };
    match here.settle(data, current) {
        Ok(false) => {}
        Ok(true) => {
            log("an update was cut off; the version before it is back");
            return start(&here.dir().join(DESKTOP), false).is_ok();
        }
        Err(e) => return unsettled(e),
    }
    here.sweep();
    if server_running(data) {
        return false;
    }
    let _ = fs::remove_dir_all(data.join(BACKUP));
    // Another instance may be downloading: its files are left alone.
    let Some(_loading) = here.lock("loading") else {
        return false;
    };
    let Some(to) = here.ready() else {
        here.discard();
        return false;
    };
    let programs = Programs {
        seal: &|_| Ok(()),
        probe: &probe,
        start: &|p| start(p, true),
        trial: TRIAL,
    };
    match here.install(data, KEYS, current, &programs) {
        Ok(Swapped::New) => {
            log(&format!("updated from {current} to {to}"));
            true
        }
        Ok(Swapped::Back(why)) => {
            log(&format!("{to} does not work here, {current} stays: {why}"));
            false
        }
        Err(e) if here.at("swap").exists() => unsettled(e),
        Err(e) => {
            log(&format!(
                "{to} could not be installed, {current} stays: {e:#}"
            ));
            false
        }
    }
}

/// macOS: whether the updater has something to do before a window opens. If it has just opened this
/// one (`tried`), only an update on trial, which no window may open on.
fn for_updater(here: &Folder, data: &Path, tried: bool) -> bool {
    if tried {
        return here.on_trial();
    }
    // At it now, or cut off.
    let Some(_lock) = here.lock("lock") else {
        return true;
    };
    if here.on_trial() {
        return true;
    }
    here.sweep();
    if server_running(data) {
        return false;
    }
    let _ = fs::remove_dir_all(data.join(BACKUP));
    let Some(_loading) = here.lock("loading") else {
        return false;
    };
    if here.ready().is_none() {
        here.discard();
        return false;
    }
    here.blocked().is_none()
}

/// There is no window yet.
fn tell(text: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // SAFETY: NUL-terminated strings, and no owner window.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(text).as_ptr(),
                wide("Bunshn").as_ptr(),
                MB_ICONERROR,
            );
        }
    }
    #[cfg(target_os = "macos")]
    if let Err(e) = bunshn_update::alert(text) {
        eprintln!("{text}\n{e:#}");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    eprintln!("{text}");
}

/// This version has reached its server: the update that brought it is done.
pub fn works() {
    if !given(ON_TRIAL) {
        return;
    }
    if let Some(here) = Folder::here() {
        // The old version reads it once it is whole.
        let part = here.at("ok.part");
        let _ = fs::write(&part, CURRENT).and_then(|()| fs::rename(&part, here.at("ok")));
        #[cfg(windows)]
        name_in_apps("Bunshn", here.dir(), CURRENT);
    }
}

/// Keep the version right in Settings > Apps, if the installer put this folder there.
#[cfg(windows)]
fn name_in_apps(product: &str, dir: &Path, version: &str) -> bool {
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW,
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(&format!(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{product}"
    ));
    let mut buf = [0u16; 1024];
    let mut len = size_of_val(&buf) as u32;
    // SAFETY: NUL-terminated names, and buffers with their sizes in bytes.
    unsafe {
        let read = RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("InstallLocation").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        );
        let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
        let there = String::from_utf16_lossy(&buf[..end]);
        if read != 0 || !dir.as_os_str().eq_ignore_ascii_case(there.as_str()) {
            return false;
        }
        let version = wide(version);
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("DisplayVersion").as_ptr(),
            REG_SZ,
            version.as_ptr().cast(),
            size_of_val(version.as_slice()) as u32,
        ) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_window_opens_on_an_update_that_is_on_trial() {
        let dir = std::env::temp_dir().join(format!("bunshn-tried-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (here, data) = (Folder::at_dir(dir.clone()), dir.join("data"));
        fs::create_dir_all(here.at("")).unwrap();
        fs::create_dir(&data).unwrap();
        let asks = |tried| for_updater(&here, &data, tried);
        assert!(!asks(true) && !asks(false));
        fs::write(here.at("swap"), "").unwrap();
        assert!(asks(true) && asks(false));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn settings_apps_shows_the_new_version_of_this_install_only() {
        let product = format!("BunshnTest-{}", std::process::id());
        let key = format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{product}");
        let reg = |args: &[&str]| {
            let out = Command::new("reg").args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        reg(&[
            "add",
            &key,
            "/v",
            "InstallLocation",
            "/d",
            r"C:\Some\App",
            "/f",
        ]);
        let other = name_in_apps(&product, Path::new(r"C:\Other"), "0.6.0");
        let own = name_in_apps(&product, Path::new(r"c:\some\app"), "0.6.0");
        let shown = reg(&["query", &key, "/v", "DisplayVersion"]);
        reg(&["delete", &key, "/f"]);
        assert!(!other && own && shown.contains("0.6.0"), "{shown}");
    }
}
