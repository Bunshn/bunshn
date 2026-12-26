//! The app's own updates: which release to take, and whether what arrived is it. Kotlin moves the
//! bytes and hands the file to Android; what counts is decided here.

use std::{fs, io::Read as _};

use bunshn_protocol::Version;
use ring::digest;

use crate::{CoreError, failed};

const API: &str = "https://api.github.com/repos/Bunshn/bunshn";
const DOWNLOADS: &str = "https://github.com/Bunshn/bunshn/releases/download/";
/// Releases asked for at a time, GitHub's most.
const PAGE: usize = 100;
/// More than any APK of this app.
const MAX_SIZE: u64 = 200 << 20;

/// A version to go to, and its APK.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Offer {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(uniffi::Record, Debug, PartialEq)]
pub struct Found {
    pub offer: Option<Offer>,
    /// There are more releases, and one of them may be newer: GitHub does not list them by version.
    pub more: bool,
}

/// What Android says an APK, installed or downloaded, is.
#[derive(uniffi::Record, Debug, Clone)]
pub struct Apk {
    pub package: String,
    pub version: String,
    pub code: i64,
    /// The certificates it is signed with.
    pub certificates: Vec<Vec<u8>>,
}

/// Where page `page` (from 1) of the releases is. `feed`: a debug build's stand-in for GitHub.
#[uniffi::export]
pub fn update_releases_url(page: u32, feed: Option<String>) -> String {
    let api = feed.unwrap_or_else(|| API.to_owned());
    format!("{api}/releases?per_page={PAGE}&page={page}")
}

/// Whether the app may ask for `url`, also after a redirect: HTTPS, from GitHub.
#[uniffi::export]
pub fn update_url_allowed(url: String, feed: Option<String>) -> bool {
    if feed.is_some_and(|f| url.starts_with(&format!("{f}/"))) {
        return true;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    // A user or a port in it makes it some other name, which none of these matches.
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    plain
        && (host == "github.com"
            || host == "api.github.com"
            || host.ends_with(".githubusercontent.com"))
}

/// Whether this build looks for updates at all: a local one has no release version.
#[uniffi::export]
pub fn update_looks(installed: String) -> bool {
    Version::parse(&installed).is_some()
}

/// Whether `version` is one the installed app goes to: newer, and of its line.
#[uniffi::export]
pub fn update_follows(version: String, installed: String) -> bool {
    let pair = Version::parse(&version).zip(Version::parse(&installed));
    pair.is_some_and(|(v, current)| v.follows(current))
}

/// The phone app to go to in one page of GitHub's list of releases.
#[uniffi::export]
pub fn update_find(
    installed: String,
    page: String,
    feed: Option<String>,
) -> Result<Found, CoreError> {
    let current = Version::parse(&installed).ok_or_else(|| failed("This build has no version"))?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&page)
        .map_err(|_| failed("GitHub's answer is not a list of releases"))?;
    let phone = |r: &serde_json::Value| {
        let tag = r["tag_name"].as_str()?.strip_prefix("mobile-v")?;
        (r["draft"].as_bool() != Some(true)).then(|| tag.to_owned())
    };
    let versions: Vec<String> = list.iter().filter_map(phone).collect();
    let more = list.len() >= PAGE;
    let Some(version) = current.newest(versions.iter().map(String::as_str)) else {
        return Ok(Found { offer: None, more });
    };
    let version = version.to_string();
    let release = list.iter().find(|r| phone(r).as_deref() == Some(&version));
    let name = format!("bunshn-mobile-{version}-arm64.apk");
    let asset = release
        .and_then(|r| {
            r["assets"]
                .as_array()?
                .iter()
                .find(|a| a["name"] == name.as_str())
        })
        .ok_or_else(|| failed(format!("{version} has no app to download")))?;
    let url = asset["browser_download_url"].as_str().unwrap_or_default();
    let trusted = match &feed {
        Some(f) => url.starts_with(&format!("{f}/")),
        None => url.starts_with(DOWNLOADS),
    };
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"));
    let size = asset["size"].as_u64().unwrap_or_default();
    let (Some(sha256), true) = (sha256, trusted) else {
        return Err(failed(format!(
            "GitHub does not say enough about {version}"
        )));
    };
    if size == 0 || size > MAX_SIZE {
        return Err(failed(format!("{version} has an unlikely size")));
    }
    Ok(Found {
        offer: Some(Offer {
            url: url.to_owned(),
            sha256: sha256.to_ascii_lowercase(),
            size,
            version,
        }),
        more,
    })
}

/// Why the file at `path` is not the download `offer` names; nothing when it is.
#[uniffi::export]
pub fn update_check_file(path: String, offer: Offer) -> Option<String> {
    let read = || -> std::io::Result<(u64, String)> {
        let mut file = fs::File::open(&path)?;
        let mut sum = digest::Context::new(&digest::SHA256);
        let mut buf = vec![0; 1 << 16];
        let mut size = 0;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            size += n as u64;
            sum.update(&buf[..n]);
        }
        let hex = sum
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok((size, hex))
    };
    match read() {
        Err(e) => Some(format!("The download cannot be read: {e}")),
        Ok((size, _)) if size != offer.size => Some("The download is not complete".to_owned()),
        Ok((_, sum)) if sum != offer.sha256 => {
            Some("The download is damaged or changed".to_owned())
        }
        Ok(_) => None,
    }
}

/// Why the downloaded APK must not replace the installed app; nothing when it may. Android checks
/// the signature itself all the same.
#[uniffi::export]
pub fn update_check_apk(installed: Apk, file: Apk, version: String) -> Option<String> {
    let same_signer = !installed.certificates.is_empty()
        && installed.certificates.len() == file.certificates.len()
        && installed
            .certificates
            .iter()
            .all(|c| file.certificates.contains(c));
    let why = if file.package != installed.package {
        "The download is another app"
    } else if file.version != version {
        "The download is another version"
    } else if file.code <= installed.code {
        "The download is not newer than this app"
    } else if !same_signer {
        "The download is signed by someone else"
    } else {
        return None;
    };
    Some(why.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, url: &str, digest: &str) -> String {
        let version = tag.trim_start_matches("mobile-v");
        format!(
            r#"{{"tag_name":"{tag}","assets":[{{"name":"bunshn-mobile-{version}-arm64.apk",
            "browser_download_url":"{url}","digest":"{digest}","size":3}}]}}"#
        )
    }

    fn find(installed: &str, releases: &[String]) -> Result<Found, CoreError> {
        update_find(installed.into(), format!("[{}]", releases.join(",")), None)
    }

    #[test]
    fn takes_the_newest_phone_app_of_its_line_from_github_only() {
        let good = |tag: &str| release(tag, &format!("{DOWNLOADS}{tag}/a.apk"), "sha256:AB");
        let list = [
            good("v9.0.0"),
            good("mobile-v0.3.0"),
            good("mobile-v0.2.0-dev.30"),
            good("mobile-v0.2.0-dev.4"),
        ];
        let offer = find("0.2.0-dev.21", &list).unwrap().offer.unwrap();
        assert_eq!(
            (offer.version.as_str(), offer.sha256.as_str()),
            ("0.2.0-dev.30", "ab")
        );
        assert_eq!(find("0.3.0", &list).unwrap().offer, None);
        let elsewhere = release("mobile-v0.4.0", "https://example.com/a.apk", "sha256:ab");
        assert!(find("0.3.0", &[elsewhere]).is_err());
        let unsummed = release("mobile-v0.4.0", &format!("{DOWNLOADS}a.apk"), "");
        assert!(find("0.3.0", &[unsummed]).is_err());
    }

    #[test]
    fn only_https_from_github() {
        let ok = |u: &str| update_url_allowed(u.into(), None);
        assert!(ok("https://github.com/Bunshn/bunshn"));
        assert!(ok("https://release-assets.githubusercontent.com/x?y=1"));
        assert!(!ok("http://github.com/x"));
        assert!(!ok("https://github.com.example.com/x"));
        assert!(!ok("https://github.com@example.com/x"));
        assert!(!ok("https://example.com/.githubusercontent.com"));
        assert!(!ok("http://10.0.2.2:8000/x"));
    }

    #[test]
    fn refuses_a_file_that_is_not_what_github_named() {
        let path = std::env::temp_dir().join(format!("bunshn-apk-{}", std::process::id()));
        fs::write(&path, "abc").unwrap();
        let check = |size, sha256: &str| {
            let offer = Offer {
                version: String::new(),
                url: String::new(),
                sha256: sha256.into(),
                size,
            };
            update_check_file(path.to_string_lossy().into_owned(), offer)
        };
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(check(3, abc), None);
        assert!(check(4, abc).unwrap().contains("not complete"));
        assert!(check(3, "00").unwrap().contains("changed"));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn refuses_another_app_version_or_signer() {
        let apk = |package: &str, version: &str, code, certificate: u8| Apk {
            package: package.into(),
            version: version.into(),
            code,
            certificates: vec![vec![certificate]],
        };
        let installed = apk("a", "1.0.0", 5, 1);
        let check = |file| update_check_apk(installed.clone(), file, "1.1.0".into());
        assert_eq!(check(apk("a", "1.1.0", 6, 1)), None);
        assert!(check(apk("b", "1.1.0", 6, 1)).is_some());
        assert!(check(apk("a", "1.1.0-dev.1", 6, 1)).is_some());
        assert!(check(apk("a", "1.1.0", 5, 1)).is_some());
        assert!(check(apk("a", "1.1.0", 6, 2)).is_some());
    }
}
