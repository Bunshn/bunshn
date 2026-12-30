//! "What's new": the rules are `bunshn-changelog`'s, the same as the desktop's. Kotlin fetches the
//! pages of GitHub's release list (as the update does) and draws what comes out of here.

use std::path::Path;

use bunshn_changelog::{self as changelog, NOTHING, Product, Tell};

/// A heading and its lines.
#[derive(uniffi::Record, Debug, PartialEq)]
pub struct NoteGroup {
    pub heading: String,
    pub lines: Vec<String>,
}

#[derive(uniffi::Record, Debug, PartialEq)]
pub struct NoteEntry {
    pub version: String,
    pub date: String,
    /// Not installed yet.
    pub coming: bool,
    pub groups: Vec<NoteGroup>,
    /// What to say if there are no groups.
    pub nothing: Option<String>,
    /// The full release on GitHub.
    pub url: String,
}

#[derive(uniffi::Record, Debug, PartialEq)]
pub struct NotesPage {
    /// "New for you".
    pub fresh: Vec<String>,
    pub entries: Vec<NoteEntry>,
    pub older: u32,
    pub message: Option<String>,
}

/// At the start of the app. `updated`: Android says the app was installed over an older one.
#[uniffi::export]
pub fn notes_start(dir: String, installed: String, updated: bool) {
    changelog::start(Path::new(&dir), Product::Phone, &installed, updated);
}

/// Whether to say "Updated to".
#[derive(uniffi::Enum, Debug, PartialEq)]
pub enum NotesTell {
    Yes,
    No,
    /// Ask GitHub first, then ask here again.
    Ask,
}

#[uniffi::export]
pub fn notes_tell(dir: String, installed: String) -> NotesTell {
    match changelog::tell(Path::new(&dir), Product::Phone, &installed) {
        Tell::Yes => NotesTell::Yes,
        Tell::No => NotesTell::No,
        Tell::Ask => NotesTell::Ask,
    }
}

/// Whether GitHub should be asked now. `now`: milliseconds since 1970, here and below.
#[uniffi::export]
pub fn notes_due(dir: String, installed: String, offered: Option<String>, now: u64) -> bool {
    changelog::due(Path::new(&dir), &installed, offered.as_deref(), now / 1000)
}

/// Whether the next page of the release list is needed too.
#[uniffi::export]
pub fn notes_more(dir: String, installed: String, page: String) -> bool {
    changelog::more(Path::new(&dir), Product::Phone, &installed, page.as_bytes())
}

/// Keep the pages that GitHub answered.
#[uniffi::export]
pub fn notes_store(
    dir: String,
    installed: String,
    offered: Option<String>,
    pages: Vec<String>,
    now: u64,
) {
    let pages: Vec<Vec<u8>> = pages.into_iter().map(String::into_bytes).collect();
    let _ = changelog::store(
        Path::new(&dir),
        Product::Phone,
        &installed,
        offered.as_deref(),
        &pages,
        now / 1000,
    );
}

/// GitHub refused because of its limit.
#[uniffi::export]
pub fn notes_refused(dir: String, installed: String, offered: Option<String>, now: u64) {
    let offered = offered.as_deref();
    changelog::refused(Path::new(&dir), &installed, offered, now / 1000);
}

#[uniffi::export]
pub fn notes_page(dir: String, installed: String, offered: Option<String>, more: u32) -> NotesPage {
    let view = changelog::view(
        Path::new(&dir),
        Product::Phone,
        &installed,
        offered.as_deref(),
        more as usize,
    );
    let entries = view.entries.into_iter().map(|e| NoteEntry {
        groups: e
            .release
            .groups()
            .map(|(heading, lines)| NoteGroup {
                heading: heading.to_owned(),
                lines: lines.to_vec(),
            })
            .collect(),
        nothing: e.release.is_empty().then(|| NOTHING.to_owned()),
        version: e.release.version,
        date: e.release.date,
        coming: e.coming,
        url: e.url,
    });
    NotesPage {
        fresh: view.fresh.into_iter().map(str::to_owned).collect(),
        entries: entries.collect(),
        older: view.older as u32,
        message: view.message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phone_reads_its_own_releases() {
        let dir = std::env::temp_dir().join(format!("bunshn-phone-notes-{}", std::process::id()));
        let at = dir.to_string_lossy().into_owned();
        let release = |tag, body| serde_json::json!({ "tag_name": tag, "body": body });
        let page = serde_json::json!([
            release("mobile-v0.2.0", "### Features\n* a"),
            release("v0.2.0", "### Features\n* desktop"),
            release("mobile-v0.1.0", ""),
        ])
        .to_string();
        notes_store(at.clone(), "0.2.0".into(), None, vec![page], 1000);
        let read = notes_page(at, "0.2.0".into(), None, 5);
        let _ = std::fs::remove_file(dir.join("notes.json"));
        let _ = std::fs::remove_dir(&dir);
        assert_eq!(read.entries.len(), 2);
        assert_eq!(read.entries[0].groups[0].lines, ["a"]);
        assert_eq!(read.entries[1].nothing.as_deref(), Some(NOTHING));
    }
}
