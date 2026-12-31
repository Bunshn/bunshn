//! Fetching model files, shared by the desktop and the server: the system `curl` (resumable)
//! writes `<file>.part`, which is renamed into place once its size and SHA-256 match the pinned
//! ones. `start` and `finish` fetch the dictation weights; `start_url` and `finish_file` any
//! other pinned file (the server's speech model).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::{Error, MODEL_BYTES, MODEL_SHA256, MODEL_URL};

/// Where a download for `path` is written until it is checked.
pub fn part_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".part");
    p.into()
}

/// Start `curl` fetching the weights for `path` into `part_path(path)`, resuming a partial
/// file. Wait for the child, then call `finish`.
pub fn start(path: &Path) -> Result<Child, Error> {
    start_url(MODEL_URL, path, MODEL_BYTES)
}

/// `start` for any file: `url`, `bytes` long, saved as `path`. Then call `finish_file`.
#[allow(clippy::disallowed_methods)]
pub fn start_url(url: &str, path: &Path, bytes: u64) -> Result<Child, Error> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = part_path(path);
    // Longer than the file: curl cannot resume it, so start again.
    if std::fs::metadata(&part).is_ok_and(|m| m.len() > bytes) {
        let _ = std::fs::remove_file(&part);
    }
    let mut cmd = Command::new("curl");
    // A connection that stays silent for a minute is over.
    cmd.args(["-fsSL", "-C", "-", "--connect-timeout", "30"])
        .args(["--speed-limit", "1", "--speed-time", "60", "-o"])
        .arg(&part)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(Error::Curl)
}

/// After `curl` exited (`ok`: with success): check the part file's size and hash, then rename
/// it to `path`. A corrupt file is deleted so the next `start` fetches it again. Blocks while it
/// hashes ~0.7 GB.
pub fn finish(ok: bool, path: &Path) -> Result<(), Error> {
    finish_file(ok, path, MODEL_BYTES, MODEL_SHA256)
}

/// `finish` for a file fetched by `start_url`: it must be `bytes` long with hash `sha256`.
pub fn finish_file(ok: bool, path: &Path, bytes: u64, sha256: &str) -> Result<(), Error> {
    let part = part_path(path);
    let size = std::fs::metadata(&part).map_or(0, |m| m.len());
    if !ok || size != bytes {
        return Err(Error::Incomplete(size >> 20, bytes >> 20));
    }
    verify(&part, path, sha256)
}

/// Rename `part` to `path` if its hash is `expected`; delete it if not.
fn verify(part: &Path, path: &Path, expected: &str) -> Result<(), Error> {
    let h = std::fs::File::open(part)
        .and_then(sha256_hex)
        .map_err(Error::Check)?;
    if h != expected {
        let _ = std::fs::remove_file(part);
        return Err(Error::Corrupt(h, expected.to_owned()));
    }
    Ok(std::fs::rename(part, path)?)
}

/// Lowercase hex SHA-256 of everything `r` yields.
fn sha256_hex(mut r: impl std::io::Read) -> std::io::Result<String> {
    use sha2::{Digest as _, Sha256};
    let mut h = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        match r.read(&mut buf)? {
            0 => break,
            n => h.update(&buf[..n]),
        }
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::{Error, sha256_hex, verify};

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn sha256_known_vector() {
        assert_eq!(sha256_hex(&b"abc"[..]).unwrap(), ABC);
    }

    #[test]
    fn verify_renames_deletes_or_reports() {
        let dir = std::env::temp_dir().join(format!("bunshn-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (part, path) = (dir.join("m.gguf.part"), dir.join("m.gguf"));

        // Match: moved into place.
        std::fs::write(&part, "abc").unwrap();
        verify(&part, &path, ABC).unwrap();
        assert!(path.exists() && !part.exists());

        // Mismatch: deleted, so the next download starts again.
        std::fs::write(&part, "abd").unwrap();
        let e = verify(&part, &path, ABC).unwrap_err();
        assert!(matches!(e, Error::Corrupt(..)) && !part.exists(), "{e}");

        // Unreadable (gone): reported, nothing else touched.
        let e = verify(&part, &path, ABC).unwrap_err();
        assert!(matches!(e, Error::Check(_)) && path.exists(), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn short_download_is_incomplete() {
        let path = std::env::temp_dir().join(format!("bunshn-short-{}.gguf", std::process::id()));
        std::fs::write(super::part_path(&path), "abc").unwrap();
        assert!(matches!(
            super::finish(true, &path),
            Err(Error::Incomplete(0, _))
        ));
        std::fs::remove_file(super::part_path(&path)).unwrap();
    }
}
