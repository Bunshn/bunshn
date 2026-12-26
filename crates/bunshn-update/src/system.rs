#[cfg(not(windows))]
use std::path::Path;
use std::path::PathBuf;

#[cfg(not(windows))]
use anyhow::{Context as _, Result};
#[cfg(windows)]
use anyhow::{Result, ensure};

/// `curl` or `tar` of the system, never one that a folder in `PATH` puts before it.
#[cfg(windows)]
pub fn system_program(name: &str) -> Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt as _};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut path = vec![0u16; 32768];
    // SAFETY: the buffer contains the advertised number of writable UTF-16 units.
    let length = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    ensure!(
        length > 0 && length < path.len(),
        "Could not find the Windows system directory"
    );
    Ok(PathBuf::from(OsString::from_wide(&path[..length])).join(format!("{name}.exe")))
}

#[cfg(not(windows))]
pub fn system_program(name: &str) -> Result<PathBuf> {
    ["/usr/bin", "/bin", "/run/current-system/sw/bin"]
        .into_iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|p| p.is_file())
        .with_context(|| format!("Could not find {name} in a system directory"))
}
