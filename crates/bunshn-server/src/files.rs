//! File access for the desktop's Files tab: list a directory and read a file in a
//! thread's workspace. Paths are relative to the workspace; `..`, absolute paths, `.git` and
//! symlinks that lead outside it are refused. Saving is in `write.rs`.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use bunshn_protocol::{DirEntry, FileText};

use crate::near::{self, Near as _};

/// Largest part of a file sent for viewing.
pub const READ_MAX: u64 = 1 << 20;

/// The byte-order mark, which stays in the file and is not shown.
pub(crate) const BOM: char = '\u{feff}';

/// Names this content of a file.
pub(crate) fn version_of(bytes: &[u8]) -> String {
    bunshn_client::fingerprint(bytes)
}

/// A folder's path as the clients get it: `/` between its parts and none at the end.
pub(crate) fn slashed(folder: &str) -> String {
    let f = if cfg!(windows) {
        folder.replace('\\', "/")
    } else {
        folder.to_owned()
    };
    f.trim_end_matches('/').to_owned()
}

/// The part of the full path `path` inside `folder` ("" is the folder itself), if it is there. By
/// its text only: [`resolve`] checks the rest.
pub(crate) fn inside(folder: &str, path: &str) -> Option<String> {
    let (folder, path) = (slashed(folder), slashed(path));
    let start = path.get(..folder.len())?;
    let same = if cfg!(windows) {
        start.eq_ignore_ascii_case(&folder)
    } else {
        start == folder
    };
    let rest = &path[start.len()..];
    (same && (rest.is_empty() || rest.starts_with('/')))
        .then(|| rest.trim_start_matches('/').to_owned())
}

/// `rel` inside `root` ("" is the root itself), with links resolved and still inside `root`.
pub(crate) fn resolve(root: &Path, rel: &str) -> Result<PathBuf> {
    let root = dunce_canon(root).context("workspace is missing")?;
    if rel.trim_matches(['/', '\\']).is_empty() {
        return Ok(root);
    }
    let clean = crate::checkpoint::clean_path(rel)?;
    // Not to another computer, unless the workspace itself is there.
    let full = near::opened([root.clone()], || {
        root.join(clean).real_path().map(unmarked)
    })
    .with_context(|| format!("no such path: {rel}"))?;
    let Ok(inside) = full.strip_prefix(&root) else {
        bail!("path is outside the workspace: {rel}");
    };
    // Checked again on the resolved path: Windows maps `.git.`, `.git ` and `GIT~1` to `.git`.
    if inside
        .components()
        .next()
        .is_some_and(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        bail!("invalid path: {rel}");
    }
    Ok(full)
}

/// `canonicalize` without Windows' `\\?\` prefix, so `starts_with` compares like with like.
pub(crate) fn dunce_canon(p: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(p).map(unmarked)
}

fn unmarked(c: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = c.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\")
            && !rest.starts_with("UNC\\")
        {
            return PathBuf::from(rest);
        }
    }
    c
}

/// Whether two paths name the same folder. One that is gone is only itself.
pub fn same_dir(a: &str, b: &str) -> bool {
    match (dunce_canon(Path::new(a)), dunce_canon(Path::new(b))) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.replace('\\', "/") == b.replace('\\', "/"),
    }
}

/// Directories first, then files, each by name (case-insensitive).
pub fn list_dir(root: &Path, rel: &str) -> Result<Vec<DirEntry>> {
    let dir = resolve(root, rel)?;
    let mut out = Vec::new();
    for e in std::fs::read_dir(&dir).with_context(|| format!("not a directory: {rel}"))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        // Follow links for the kind, but a dangling one, or one to another computer, is still
        // listed as a file.
        let meta = near::opened([dir.clone()], || near::metadata(e.path()));
        let meta = meta.or_else(|_| e.metadata())?;
        out.push(DirEntry {
            name,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
        });
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

/// Up to `READ_MAX` bytes of a file; `text` is `None` when it looks binary (a NUL byte or
/// invalid UTF-8 near the start).
pub fn read_file(root: &Path, rel: &str) -> Result<FileText> {
    let path = resolve(root, rel)?;
    if path.is_dir() {
        bail!("is a directory: {rel}");
    }
    let size = std::fs::metadata(&path)?.len();
    let mut bytes = Vec::new();
    std::fs::File::open(&path)?
        .take(READ_MAX)
        .read_to_end(&mut bytes)?;
    let truncated = size > bytes.len() as u64;
    let version = (!truncated).then(|| version_of(&bytes));
    let head = &bytes[..bytes.len().min(8192)];
    let text = if head.contains(&0) {
        None
    } else {
        match String::from_utf8(bytes) {
            Ok(s) => Some(s),
            // A cut through a multi-byte character at the read limit is still text.
            Err(e) if truncated && e.utf8_error().error_len().is_none() => {
                let mut b = e.into_bytes();
                let valid = std::str::from_utf8(&b).map_or_else(|e| e.valid_up_to(), |s| s.len());
                b.truncate(valid);
                String::from_utf8(b).ok()
            }
            Err(_) => None,
        }
    };
    // An editor would lose a NUL that is further down.
    let editable = text.as_ref().is_some_and(|t| !t.contains('\0'));
    let version = version.filter(|_| editable);
    let text = text.map(|t| t.strip_prefix(BOM).map(str::to_owned).unwrap_or(t));
    Ok(FileText {
        path: rel.replace('\\', "/"),
        size,
        text,
        truncated,
        version,
    })
}

/// Largest image `read_image` sends.
pub const IMAGE_MAX: u64 = bunshn_protocol::MAX_ATTACHMENT as u64;

/// The bytes of an image a reply points to, for a client that cannot open the server's files
/// (the phone). `path` is absolute or relative to `root`. Unlike `read_file` it may lie outside
/// the workspace, as agents save screenshots in temp folders, so only images are served: the
/// name and the first bytes must both say image, and the file is at most `IMAGE_MAX`. Not on
/// another computer, though: Windows offers whoever runs that one the user's login.
pub fn read_image(root: &Path, path: &str) -> Result<Vec<u8>> {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let named = matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg"
    );
    if !named {
        bail!("not an image: {path}");
    }
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(p)) = Path::new(path).components().next()
        && !matches!(
            p.kind(),
            std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
        )
        && !Path::new(path).starts_with(root)
    {
        bail!("not a file on this computer: {path}");
    }
    // Joining an absolute path replaces `root`.
    let full = root.join(path);
    let full = near::opened([root.to_path_buf()], || full.real_path());
    let full = full.with_context(|| format!("reading {path}"))?;
    let meta = std::fs::metadata(&full).with_context(|| format!("reading {path}"))?;
    if !meta.is_file() || meta.len() > IMAGE_MAX {
        bail!("not a file, or over 10 MiB: {path}");
    }
    let bytes = std::fs::read(&full).with_context(|| format!("reading {path}"))?;
    let looks = match ext.as_str() {
        "svg" => String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).contains("<svg"),
        _ => {
            bytes.starts_with(b"\x89PNG")
                || bytes.starts_with(&[0xFF, 0xD8])
                || bytes.starts_with(b"GIF8")
                || bytes.starts_with(b"BM")
                || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
        }
    };
    if !looks {
        bail!("not an image: {path}");
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_images_are_served_by_read_image() {
        let d = tmp();
        let png = [0x89, b'P', b'N', b'G', 1, 2, 3];
        std::fs::write(d.join("shot.png"), png).unwrap();
        std::fs::write(d.join("fake.png"), "secret").unwrap();
        assert_eq!(read_image(&d, "shot.png").unwrap(), png);
        // Absolute paths work: screenshots live outside the workspace.
        let abs = d.join("shot.png");
        assert_eq!(read_image(&tmp(), abs.to_str().unwrap()).unwrap(), png);
        assert!(
            read_image(&d, "fake.png").is_err(),
            "content is not an image"
        );
        assert!(read_image(&d, "README.md").is_err(), "name is not an image");
        assert!(read_image(&d, "none.png").is_err());
        #[cfg(windows)]
        for path in [
            r"\\127.0.0.1\x\a.png",
            "//127.0.0.1/x/a.png",
            r"\\?\UNC\127.0.0.1\x\a.png",
        ] {
            let e = read_image(&d, path).unwrap_err().to_string();
            assert!(e.starts_with("not a file on this computer"), "{e}");
        }
    }

    fn tmp() -> PathBuf {
        let d = crate::temp::temp_dir("files");
        std::fs::create_dir_all(d.join("src/deep")).unwrap();
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::write(d.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(d.join("README.md"), "# hi\n").unwrap();
        std::fs::write(d.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        d
    }

    /// Already to look there would sign the user in.
    #[cfg(windows)]
    #[test]
    fn a_link_to_another_computer_is_not_followed() {
        let d = tmp();
        let there = r"\\localhost\C$\Windows";
        std::os::windows::fs::symlink_dir(there, d.join("far")).unwrap();
        std::os::windows::fs::symlink_file(format!(r"{there}\win.ini"), d.join("far.png")).unwrap();
        let list = list_dir(&d, "").unwrap();
        assert!(
            list.iter()
                .filter(|e| e.name.starts_with("far"))
                .all(|e| !e.is_dir && e.size == 0)
        );
        let why = |e: anyhow::Error| format!("{e:#}");
        for e in [
            list_dir(&d, "far").map(drop).map_err(why),
            read_file(&d, "far/win.ini").map(drop).map_err(why),
            read_image(&d, "far.png").map(drop).map_err(why),
        ] {
            assert!(e.unwrap_err().contains(near::WHY));
        }
    }

    #[test]
    fn links_out_of_the_workspace_are_refused() {
        let (d, outside) = (tmp(), tmp());
        let link = d.join("out");
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .unwrap()
            .status
            .success();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        assert!(made, "could not make a link");
        assert!(resolve(&d, "out/README.md").is_err());
        assert!(read_file(&d, "out/README.md").is_err());
        assert!(list_dir(&d, "out").is_err());
        assert!(resolve(&d, "src/main.rs").is_ok());
    }

    #[test]
    fn git_aliases_are_refused() {
        let d = tmp();
        std::fs::write(d.join(".git/config"), "[core]\n").unwrap();
        for p in [".git/config", ".git./config", "GIT~1/config", ".git"] {
            assert!(read_file(&d, p).is_err(), "{p}");
        }
    }

    #[test]
    fn lists_dirs_first_without_git() {
        let d = tmp();
        let names: Vec<_> = list_dir(&d, "")
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.is_dir))
            .collect();
        assert_eq!(
            names,
            [
                ("src".to_owned(), true),
                ("blob.bin".to_owned(), false),
                ("README.md".to_owned(), false)
            ]
        );
        assert_eq!(list_dir(&d, "src").unwrap()[0].name, "deep");
    }

    #[test]
    fn reads_text_and_spots_binary() {
        let d = tmp();
        let f = read_file(&d, "src/main.rs").unwrap();
        assert_eq!(f.text.as_deref(), Some("fn main() {}\n"));
        assert!(!f.truncated && f.size == 13);
        assert_eq!(read_file(&d, "blob.bin").unwrap().text, None);
    }

    #[test]
    fn refuses_paths_outside_the_workspace() {
        let d = tmp();
        for p in [
            "../x",
            "/etc/passwd",
            "C:/Windows",
            ".git/config",
            "src/../../x",
        ] {
            assert!(read_file(&d, p).is_err(), "{p}");
            assert!(list_dir(&d, p).is_err(), "{p}");
        }
        assert!(read_file(&d, "src").is_err());
    }
}
