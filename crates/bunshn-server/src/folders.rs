//! `BrowseFolders`: the folders on this machine, for picking a project in the desktop's folder
//! browser (which works the same for local and remote servers).

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use bunshn_protocol::{FolderEntry, FolderList, Place};

/// Most subfolders listed; a folder with more is cut short.
const MAX_ENTRIES: usize = 5000;

fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|h| h.is_dir())
}

/// Absolute, with links resolved, and without Windows' `\\?\` prefix.
fn canonical(p: &Path) -> Result<PathBuf> {
    let c = std::fs::canonicalize(p).with_context(|| format!("no such folder: {}", p.display()))?;
    let s = c.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => c,
    })
}

/// Names a file browser would hide: dot folders and Windows system folders.
fn hidden(name: &str, path: &Path) -> bool {
    if name.starts_with('.') || name.starts_with('$') || name == "System Volume Information" {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const HIDDEN: u32 = 0x2;
        const SYSTEM: u32 = 0x4;
        if let Ok(m) = std::fs::symlink_metadata(path)
            && m.file_attributes() & (HIDDEN | SYSTEM) != 0
        {
            return true;
        }
    }
    let _ = path;
    false
}

fn places() -> Vec<Place> {
    let mut out = Vec::new();
    let mut add = |name: &str, p: PathBuf| {
        if p.is_dir() {
            out.push(Place {
                name: name.to_owned(),
                path: p.to_string_lossy().into_owned(),
            });
        }
    };
    if let Some(h) = home() {
        add("Home", h.clone());
        for d in ["Desktop", "Documents", "Downloads"] {
            add(d, h.join(d));
        }
    }
    #[cfg(windows)]
    for c in b'C'..=b'Z' {
        let root = format!("{}:\\", c as char);
        add(&format!("Drive {}:", c as char), PathBuf::from(root));
    }
    #[cfg(not(windows))]
    add("Computer", PathBuf::from("/"));
    out
}

/// List `path` (`~` is the home folder; `None` or empty starts at home).
pub fn browse(path: Option<&str>) -> Result<FolderList> {
    let start = match path.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) if p == "~" || p.starts_with("~/") || p.starts_with("~\\") => {
            let h = home().context("no home folder")?;
            h.join(p[1..].trim_start_matches(['/', '\\']))
        }
        Some(p) => PathBuf::from(p),
        None => home().unwrap_or_else(|| PathBuf::from("/")),
    };
    let dir = canonical(&start)?;
    if !dir.is_dir() {
        bail!("not a folder: {}", dir.display());
    }
    let mut folders = Vec::new();
    for e in std::fs::read_dir(&dir).with_context(|| format!("cannot open {}", dir.display()))? {
        let Ok(e) = e else { continue };
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        // Follow links for the kind; skip what cannot be read.
        if !std::fs::metadata(&p).is_ok_and(|m| m.is_dir()) || hidden(&name, &p) {
            continue;
        }
        folders.push(FolderEntry {
            git: p.join(".git").exists(),
            name,
        });
        if folders.len() >= MAX_ENTRIES {
            break;
        }
    }
    folders.sort_by_key(|f| f.name.to_lowercase());
    Ok(FolderList {
        path: dir.to_string_lossy().into_owned(),
        parent: dir.parent().map(|p| p.to_string_lossy().into_owned()),
        folders,
        places: places(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_visible_subfolders_with_git_marks() {
        let d = std::env::temp_dir().join(format!("bunshn-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for p in ["b-proj/.git", "A-docs", ".hidden"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        std::fs::write(d.join("file.txt"), "x").unwrap();
        let l = browse(Some(d.to_str().unwrap())).unwrap();
        let names: Vec<_> = l.folders.iter().map(|f| (f.name.as_str(), f.git)).collect();
        assert_eq!(names, [("A-docs", false), ("b-proj", true)]);
        assert!(l.parent.is_some());
        assert!(!l.path.starts_with(r"\\?\"));
        assert!(browse(Some(d.join("file.txt").to_str().unwrap())).is_err());
        assert!(browse(Some(d.join("missing").to_str().unwrap())).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
