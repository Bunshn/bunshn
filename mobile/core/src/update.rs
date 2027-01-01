//! The app's own updates: which release to take, and whether what arrived is it. Kotlin moves the
//! bytes and hands the file to Android; what counts is decided here.

use std::{fs, io::Read as _, time::Duration};

use bunshn_protocol::{Refusal, Version};
use ring::digest;

use crate::{CoreError, failed};

const API: &str = "https://api.github.com/repos/Bunshn/bunshn";
const DOWNLOADS: &str = "https://github.com/Bunshn/bunshn/releases/download/";
/// Releases asked for at a time, GitHub's most.
const PAGE: usize = 100;
/// Well over the APK of this app, which is some 9 MB.
const MAX_SIZE: u64 = 32 << 20;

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

/// An answer of GitHub without the releases: its status and headers.
#[derive(uniffi::Record, Debug, Clone)]
pub struct Refused {
    pub status: u16,
    pub retry_after: Option<String>,
    pub remaining: Option<String>,
    pub reset: Option<String>,
}

/// When to look again, if it was GitHub's limit on requests and it says when that ends. `now`,
/// `every` (the time between two looks) and the answer are in milliseconds. `before`: how many
/// looks in a row met the limit before this one.
#[uniffi::export]
pub fn update_again(
    refused: Refused,
    now: u64,
    every: u64,
    before: u32,
    random: u16,
) -> Option<u64> {
    let refusal = Refusal {
        status: refused.status,
        retry_after: refused.retry_after.as_deref(),
        remaining: refused.remaining.as_deref(),
        reset: refused.reset.as_deref(),
    };
    let again = refusal.again(now / 1000, Duration::from_millis(every), before, random)?;
    again.checked_mul(1000)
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

/// The phone app to go to in one page of GitHub's list of releases: the newest that has an APK
/// worth downloading. `refused`: digests of downloads that were no good.
#[uniffi::export]
pub fn update_find(
    installed: String,
    page: String,
    feed: Option<String>,
    refused: Vec<String>,
) -> Result<Found, CoreError> {
    let current = Version::parse(&installed).ok_or_else(|| failed("This build has no version"))?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&page)
        .map_err(|_| failed("GitHub's answer is not a list of releases"))?;
    let phone = |r: &serde_json::Value| {
        let tag = r["tag_name"].as_str()?.strip_prefix("mobile-v")?;
        (r["draft"].as_bool() != Some(true)).then(|| tag.to_owned())
    };
    let mut versions: Vec<String> = list.iter().filter_map(phone).collect();
    let more = list.len() >= PAGE;
    // The APK of a release, if it has one that could be installed.
    let usable = |version: &str| {
        let release = list.iter().find(|r| phone(r).as_deref() == Some(version))?;
        let name = format!("bunshn-mobile-{version}-arm64.apk");
        let assets = release["assets"].as_array()?;
        let asset = assets.iter().find(|a| a["name"] == name.as_str())?;
        let url = asset["browser_download_url"].as_str()?;
        let trusted = match &feed {
            Some(f) => url.starts_with(&format!("{f}/")),
            None => url.starts_with(DOWNLOADS),
        };
        let sha256 = asset["digest"].as_str()?.strip_prefix("sha256:")?;
        let sha256 = sha256.to_ascii_lowercase();
        let size = asset["size"].as_u64()?;
        let good = trusted && size > 0 && size <= MAX_SIZE && !refused.contains(&sha256);
        good.then(|| Offer {
            version: version.to_owned(),
            url: url.to_owned(),
            sha256,
            size,
        })
    };
    // The newest first; one without such an APK makes way for the next that is still newer.
    while let Some(newest) = current.newest(versions.iter().map(String::as_str)) {
        let newest = newest.to_string();
        if let Some(offer) = usable(&newest) {
            let offer = Some(offer);
            return Ok(Found { offer, more });
        }
        versions.retain(|v| *v != newest);
    }
    Ok(Found { offer: None, more })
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
        let page = format!("[{}]", releases.join(","));
        update_find(installed.into(), page, None, vec!["bad".into()])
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
    }

    #[test]
    fn a_release_without_a_usable_apk_makes_way_for_an_older_one() {
        let url = format!("{DOWNLOADS}a.apk");
        let list = [
            r#"{"tag_name":"mobile-v0.6.0","assets":[]}"#.to_owned(),
            release("mobile-v0.5.0", "https://example.com/a.apk", "sha256:ab"),
            release("mobile-v0.4.0", &url, ""),
            release("mobile-v0.3.0", &url, "sha256:BAD"),
            release("mobile-v0.2.0", &url, "sha256:ab").replace("\"size\":3", "\"size\":99000000"),
            release("mobile-v0.1.1", &url, "sha256:ab"),
        ];
        let offer = find("0.1.0", &list).unwrap().offer.unwrap();
        assert_eq!(offer.version, "0.1.1");
        // None that is still newer than the app.
        assert_eq!(find("0.1.1", &list).unwrap().offer, None);
    }

    #[test]
    fn the_end_of_githubs_limit_is_the_next_look() {
        const HOUR: u64 = 3_600_000;
        let now = 1_800_000_000_000;
        let refused = |remaining: &str| Refused {
            status: 403,
            retry_after: None,
            remaining: Some(remaining.into()),
            reset: Some("1800001800".into()),
        };
        let again = |remaining| update_again(refused(remaining), now, 4 * HOUR, 0, 0);
        assert_eq!(again("0"), Some(now + HOUR / 2));
        assert_eq!(again("5"), None);
        // Later each time that it is met again.
        let often = update_again(refused("0"), now, 4 * HOUR, 6, 0);
        assert_eq!(often, Some(now + 64 * 60_000));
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
