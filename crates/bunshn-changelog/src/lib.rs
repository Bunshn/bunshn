//! "What's new" (docs/RELEASING.md): the release notes on GitHub, as the desktop and the phone
//! show them, and what both remember of them, in `notes.json` of their data folder. The apps only
//! fetch the pages of GitHub's release list and draw [`View`].
//!
//! The notes are not signed. They are text for the screen and nothing else: the updaters never
//! read what is here, and the only link shown is made here, not taken from the notes.

#![forbid(unsafe_code)]

use std::{cmp::Ordering, fs, io, path::Path};

use bunshn_protocol::Version;
use serde::{Deserialize, Serialize};

mod parse;
#[cfg(test)]
mod tests;
mod whats_new;

const REPO: &str = "https://github.com/Bunshn/bunshn";
const FILE: &str = "notes.json";
/// The notes are asked for again no sooner than the updaters look (seconds).
const EVERY: u64 = 6 * 60 * 60;
/// Releases on a page of GitHub's list, and the most pages of one look.
pub const PAGE: usize = 100;
pub const PAGES: u32 = 5;
/// Sentences under "New for you" when none is new.
const LATEST: usize = 5;
/// Versions that are kept.
const KEPT: usize = 100;
pub const NOTHING: &str = "Nothing new for you in this version.";

/// Whose releases: the desktop's are tagged `vX.Y.Z`, the phone's `mobile-vX.Y.Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    Desktop,
    Phone,
}

impl Product {
    fn tag(self) -> &'static str {
        match self {
            Product::Desktop => "v",
            Product::Phone => "mobile-v",
        }
    }
}

/// The notes of one version: a line per change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Release {
    pub version: String,
    /// `YYYY-MM-DD`, or empty.
    pub date: String,
    pub new: Vec<String>,
    pub fixed: Vec<String>,
    pub faster: Vec<String>,
}

impl Release {
    pub fn is_empty(&self) -> bool {
        self.new.is_empty() && self.fixed.is_empty() && self.faster.is_empty()
    }

    /// The headings and their lines, those that have any.
    pub fn groups(&self) -> impl Iterator<Item = (&'static str, &[String])> {
        [
            ("New", &self.new),
            ("Fixed", &self.fixed),
            ("Faster", &self.faster),
        ]
        .into_iter()
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(heading, lines)| (heading, lines.as_slice()))
    }
}

/// `notes.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Notes {
    /// The version that ran last.
    seen: String,
    /// The one before the last update.
    since: String,
    /// When GitHub was last asked, in seconds since 1970.
    asked: u64,
    /// The version that was missing then, which is not asked for again before `EVERY`.
    sought: String,
    /// Newest first.
    releases: Vec<Release>,
    /// How many sentences the version that ran last has (`whats_new.md`).
    listed: Option<usize>,
    /// How many the version before it had; `None`: it kept no count.
    had: Option<usize>,
    /// The update is not said yet, nor found to have nothing to say.
    tell: bool,
}

impl Notes {
    fn load(dir: &Path) -> Self {
        let read = || -> io::Result<Vec<u8>> {
            let file = fs::File::open(dir.join(FILE))?;
            let mut bytes = Vec::new();
            io::Read::read_to_end(&mut io::Read::take(file, 16 << 20), &mut bytes)?;
            Ok(bytes)
        };
        read()
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let tmp = dir.join("notes.json.tmp");
        fs::write(&tmp, serde_json::to_vec(self)?)?;
        fs::rename(tmp, dir.join(FILE))
    }

    /// The sentences added since the version before.
    fn unseen(&self, product: Product) -> Vec<&'static str> {
        let mut all = whats_new::entries(product);
        all.truncate(all.len().saturating_sub(self.had.unwrap_or(0)));
        all
    }

    fn has(&self, version: Version) -> bool {
        let version = version.to_string();
        self.releases.iter().any(|r| r.version == version)
    }
}

/// Newest first. Only versions of one line are compared.
fn newest_first(a: Version, b: Version) -> Ordering {
    match (a.follows(b), b.follows(a)) {
        (true, _) => Ordering::Less,
        (_, true) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

/// At the start of the app: note which version runs. `ran_before`: this app has been used here,
/// which decides for the first version that keeps notes.
pub fn start(dir: &Path, product: Product, current: &str, ran_before: bool) {
    let Some(now) = Version::parse(current) else {
        return;
    };
    let mut notes = Notes::load(dir);
    if notes.seen == current {
        return;
    }
    let (updated, since) = match Version::parse(&notes.seen) {
        None => (ran_before, None),
        Some(before) if now.follows(before) => (true, Some(before)),
        // Another line, installed by hand.
        Some(before) => (now.is_dev() != before.is_dev(), None),
    };
    let listed = whats_new::entries(product).len();
    // A first install has nothing to compare with.
    notes.had = if notes.seen.is_empty() && !ran_before {
        Some(listed)
    } else {
        notes.listed
    };
    notes.listed = Some(listed);
    notes.seen = current.to_owned();
    notes.since = since.map(|v| v.to_string()).unwrap_or_default();
    notes.tell = updated;
    let _ = notes.save(dir);
}

/// Whether to say "Updated to" now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tell {
    Yes,
    No,
    /// It depends on the release notes, which are not here yet.
    Ask,
}

/// Once per version, and only if there is something to read: a new sentence, or a release since
/// the version before with something under New.
pub fn tell(dir: &Path, product: Product, current: &str) -> Tell {
    let Some(now) = Version::parse(current) else {
        return Tell::No;
    };
    let mut notes = Notes::load(dir);
    if !notes.tell || notes.seen != current {
        return Tell::No;
    }
    let mut yes = !notes.unseen(product).is_empty();
    if !yes {
        if !notes.has(now) {
            return Tell::Ask;
        }
        let since = Version::parse(&notes.since);
        yes = notes.releases.iter().any(|r| {
            Version::parse(&r.version).is_some_and(|v| {
                let recent = since.map_or(v == now, |s| v.follows(s) && !v.follows(now));
                recent && !r.new.is_empty()
            })
        });
    }
    notes.tell = false;
    // What cannot be remembered is not said, or it would be said at every start.
    if notes.save(dir).is_ok() && yes {
        Tell::Yes
    } else {
        Tell::No
    }
}

/// The version that GitHub should be asked about now, if it should be: at most every few hours,
/// and once more when a version turns up that is not here yet (an update is out).
/// `now`: seconds since 1970.
pub fn due(dir: &Path, current: &str, offered: Option<&str>, now: u64) -> bool {
    let Some(current) = Version::parse(current) else {
        return false;
    };
    let notes = Notes::load(dir);
    let want = offered.and_then(Version::parse).unwrap_or(current);
    let old = now.checked_sub(notes.asked).is_none_or(|age| age >= EVERY);
    old || (!notes.has(want) && notes.sought != want.to_string())
}

/// Whether the next page of the list is needed too: this one is full, and does not reach back past
/// the version the user had before, so there would be nothing older to show.
pub fn more(dir: &Path, product: Product, current: &str, page: &[u8]) -> bool {
    let Some(current) = Version::parse(current) else {
        return false;
    };
    let floor = Version::parse(&Notes::load(dir).since).unwrap_or(current);
    let Ok(serde_json::Value::Array(list)) = serde_json::from_slice(page) else {
        return false;
    };
    let reached = list
        .iter()
        .filter_map(|r| parse::version_of(r, product))
        .any(|v| floor.follows(v));
    list.len() >= PAGE && !reached
}

/// Keep what GitHub answered: the pages of its release list.
pub fn store(
    dir: &Path,
    product: Product,
    current: &str,
    offered: Option<&str>,
    pages: &[Vec<u8>],
    now: u64,
) -> io::Result<()> {
    let Some(current) = Version::parse(current) else {
        return Ok(());
    };
    let mut found = Vec::new();
    for page in pages {
        let Some(releases) = parse::releases(page, product) else {
            refused(dir, &current.to_string(), offered, now);
            return Err(io::ErrorKind::InvalidData.into());
        };
        found.extend(releases);
    }
    let mut notes = Notes::load(dir);
    // What GitHub says now replaces what it said before.
    notes
        .releases
        .retain(|r| !found.iter().any(|f| f.version == r.version));
    notes.releases.extend(found);
    let mut releases: Vec<(Version, Release)> = notes
        .releases
        .drain(..)
        .filter_map(|r| Some((Version::parse(&r.version)?, r)))
        .filter(|(v, _)| v.is_dev() == current.is_dev())
        .collect();
    releases.sort_by(|a, b| newest_first(a.0, b.0));
    releases.dedup_by(|a, b| a.0 == b.0);
    notes.releases = releases.into_iter().take(KEPT).map(|(_, r)| r).collect();
    notes.asked = now;
    notes.sought = offered
        .and_then(Version::parse)
        .unwrap_or(current)
        .to_string();
    notes.save(dir)
}

/// GitHub refused, or what it answered is no list: it is not asked again for a while.
pub fn refused(dir: &Path, current: &str, offered: Option<&str>, now: u64) {
    let Some(current) = Version::parse(current) else {
        return;
    };
    let mut notes = Notes::load(dir);
    notes.asked = now;
    notes.sought = offered
        .and_then(Version::parse)
        .unwrap_or(current)
        .to_string();
    let _ = notes.save(dir);
}

/// One version on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub release: Release,
    /// Not installed yet: what the offered update brings.
    pub coming: bool,
    /// The full release on GitHub.
    pub url: String,
}

/// The page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    /// "New for you": the sentences added since the version before, or else the latest few.
    pub fresh: Vec<&'static str>,
    /// The releases, newest first.
    pub entries: Vec<Entry>,
    /// How many older versions can be asked for.
    pub older: usize,
    /// Why there is nothing, or not all, to show.
    pub message: Option<String>,
}

/// The offered update, the versions since the one the user had before, and `more` of the older
/// ones.
pub fn view(
    dir: &Path,
    product: Product,
    current: &str,
    offered: Option<&str>,
    more: usize,
) -> View {
    let latest = || {
        let mut all = whats_new::entries(product);
        all.truncate(LATEST);
        all
    };
    let Some(current) = Version::parse(current) else {
        return View {
            fresh: latest(),
            message: Some("A build of your own has no release notes.".to_owned()),
            ..View::default()
        };
    };
    let notes = Notes::load(dir);
    let offered = offered
        .and_then(Version::parse)
        .filter(|v| v.follows(current));
    let top = offered.unwrap_or(current);
    let since = Version::parse(&notes.since).filter(|v| current.follows(*v));
    let mut fresh = notes.unseen(product);
    if notes.listed.is_none() || fresh.is_empty() {
        fresh = latest();
    }
    let mut view = View {
        fresh,
        ..View::default()
    };
    let mut rest = Vec::new();
    for release in notes.releases {
        let Some(v) = Version::parse(&release.version) else {
            continue;
        };
        // Newer than what is offered is not this user's yet.
        if v.is_dev() != current.is_dev() || v.follows(top) {
            continue;
        }
        let coming = v.follows(current);
        let recent = coming || since.map_or(v == current, |s| v.follows(s));
        let entry = Entry {
            url: format!("{REPO}/releases/tag/{}{v}", product.tag()),
            release,
            coming,
        };
        if recent {
            view.entries.push(entry);
        } else {
            rest.push(entry);
        }
    }
    // Never a page with only a button on it.
    if view.entries.is_empty() && !rest.is_empty() {
        view.entries.push(rest.remove(0));
    }
    view.older = rest.len().saturating_sub(more);
    view.entries.extend(rest.into_iter().take(more));
    let missing = [Some(current), offered].into_iter().flatten().find(|v| {
        let v = v.to_string();
        !view.entries.iter().any(|e| e.release.version == v)
    });
    view.message = missing.map(|v| {
        format!("The notes for {v} are not here yet. They come from GitHub when it can be reached.")
    });
    view
}
