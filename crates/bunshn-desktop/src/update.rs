//! When an update is installed (docs/RELEASING.md "Updates"): at a start of Bunshn, before anything
//! runs, and on trial until the new version has reached its server. What an update does to the
//! files is `bunshn-update`; the window's side is `updater.rs`.

use std::{
    fs, io,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

use anyhow::{Context as _, Result};
use bunshn_update::{
    BACKUP, DESKTOP, KEYS, Programs, Swapped, probe, server_running, wait_for_server_end,
};
pub use bunshn_update::{CURRENT, Folder, Got, Version, current, find, page, program};

/// The new version runs with this until it has reached its server. Later versions must keep it,
/// and `--version` of both programs: the version before them relies on both.
const ON_TRIAL: &str = "--updated";
/// Wait for the Bunshn that started this one to end (its end closes our stdin).
const AFTER_QUIT: &str = "--after-quit";
/// How long a new version may take to reach its server.
const TRIAL: Duration = Duration::from_secs(120);

fn given(flag: &str) -> bool {
    std::env::args().any(|a| a == flag)
}

/// This program's arguments, to start it again with them.
fn own_args() -> impl Iterator<Item = std::ffi::OsString> {
    std::env::args_os()
        .skip(1)
        .filter(|a| a != ON_TRIAL && a != AFTER_QUIT)
}

/// First thing in `main`: after "Restart to update", wait for the Bunshn that is quitting.
pub fn wait_for_quit(data: &Path) {
    if given(AFTER_QUIT) {
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        wait_for_server_end(data);
    }
}

/// Start this program again once this one has ended. The caller quits.
pub fn start_after_quit() -> Result<()> {
    static NEXT: std::sync::Mutex<Option<Child>> = std::sync::Mutex::new(None);
    let mut cmd = Command::new(program().context("this program's file")?);
    cmd.args(own_args())
        .arg(AFTER_QUIT)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Kept to the end of this program: its stdin closes then.
    *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some(cmd.spawn()?);
    Ok(())
}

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
    // The user may start Bunshn again while an update has no window yet. Going on would open the
    // data that it copies; so wait, and start what is there then.
    let Some(_lock) = here.lock("lock") else {
        if let Ok(lock) = fs::File::create(here.at("lock")) {
            let _ = lock.lock();
        }
        return start(&here.dir().join(DESKTOP), false).is_ok();
    };
    let unsettled = |e: anyhow::Error| {
        let why = format!(
            "Bunshn could not undo an update that did not work: {e:#}.\n\nIt tries again at the \
             next start. If that does not help, install Bunshn again; your threads are kept."
        );
        log(&why);
        tell(&why);
        true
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
    #[cfg(not(windows))]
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
