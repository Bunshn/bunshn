//! The two functions of `dirs` 5 that zed-font-kit calls, on std alone (vendor/README.md).
use std::{env, path::PathBuf};

pub fn home_dir() -> Option<PathBuf> {
    env::home_dir().filter(|p| !p.as_os_str().is_empty())
}

pub fn data_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return Some(home_dir()?.join("Library/Application Support"));
    }
    // The XDG rule: a relative path counts as unset.
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(home_dir()?.join(".local/share")))
}
