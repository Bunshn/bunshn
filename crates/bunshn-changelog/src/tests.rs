use std::path::PathBuf;

use serde_json::json;

use super::*;

/// A folder of its own for one test, empty.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bunshn-notes-{name}-{}", std::process::id()));
        let _ = fs::remove_file(dir.join(FILE));
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join(FILE));
        let _ = fs::remove_dir(&self.0);
    }
}

fn page(releases: &[(&str, &str)]) -> Vec<u8> {
    let list: Vec<_> = releases
        .iter()
        .map(|(tag, body)| {
            json!({ "tag_name": tag, "body": body, "published_at": "2026-12-30T12:16:18Z" })
        })
        .collect();
    serde_json::to_vec(&list).unwrap()
}

fn versions(view: &View) -> Vec<&str> {
    view.entries
        .iter()
        .map(|e| e.release.version.as_str())
        .collect()
}

const BODY: &str = "**[Windows installer](https://github.com/x/y.exe)** · [How to install](https://github.com/x#install)

Speaks protocol 40; phone, desktop and server need the same one.

## [0.5.0-dev.69](https://github.com/Bunshn/bunshn/compare/a...b) (2026-12-30)

### ⚠ BREAKING CHANGES

* not a line of its own

### Features

* **chat:** run a `shell` block ([35f9078](https://github.com/Bunshn/bunshn/commit/35f9)), closes [#38](https://x) [#39](https://y)
* **server:** inner work ([abcdef1](https://github.com/x))
* scratchpad ([#38](https://github.com/Bunshn/bunshn/issues/38)) ([ce608f3](https://github.com/x))

### Bug Fixes

* close what the review found, closes on click ([59ebffb](https://github.com/x))

### Performance Improvements

* faster lists (of 2000 rows)
";

#[test]
fn a_release_reads_as_new_fixed_and_faster() {
    let r = parse::body(BODY);
    assert_eq!(r.new, ["chat: run a shell block", "scratchpad"]);
    assert_eq!(r.fixed, ["close what the review found, closes on click"]);
    assert_eq!(r.faster, ["faster lists (of 2000 rows)"]);
    let headings: Vec<_> = r.groups().map(|(h, _)| h).collect();
    assert_eq!(headings, ["New", "Fixed", "Faster"]);
}

#[test]
fn the_hand_written_notes_read_too_and_others_have_nothing() {
    let r = parse::body(
        "### Added\n\n- **Calmer look.** No sidebar\n  header.\n\n### Security\n\n- tighter\n",
    );
    assert_eq!(r.new, ["Calmer look. No sidebar header."]);
    assert_eq!(r.fixed, ["tighter"]);
    for nothing in [
        "",
        "Speaks protocol 40.",
        "* a line under no heading",
        "### Reverts\n* x",
    ] {
        assert!(parse::body(nothing).is_empty(), "{nothing:?}");
    }
}

#[test]
fn hostile_text_stays_short_plain_lines() {
    let long = "é".repeat(100_000);
    let many = "* y\n".repeat(1000);
    let r = parse::body(&format!(
        "### Features\n* see ![px](http://evil/p.png) [here](javascript:alert(1)) <img src=x>\n\
         * a\u{202e}b\u{7}c\n* {long}\n{many}"
    ));
    assert_eq!(r.new[0], "see here) <img src=x>");
    assert_eq!(r.new[1], "abc");
    assert!(r.new[2].chars().count() <= 301);
    assert!(r.new.len() <= 100);
    let dir = Dir::new("hostile");
    for bad in [
        &b"<html>"[..],
        b"{\"message\":\"no\"}",
        b"[1,null,{\"tag_name\":7}]",
    ] {
        let _ = store(&dir.0, Product::Desktop, "0.5.0", None, &[bad.to_vec()], 1);
    }
    assert!(
        view(&dir.0, Product::Desktop, "0.5.0", None, 100)
            .entries
            .is_empty()
    );
}

#[test]
fn several_skipped_versions_show_newest_first_and_older_on_request() {
    let dir = Dir::new("skipped");
    begin(&dir, "0.5.0-dev.2", false);
    start(&dir.0, Product::Desktop, "0.5.0-dev.10", true);
    let list = page(&[
        ("v0.5.0-dev.9", ""),
        ("v0.5.0-dev.11", BODY),
        ("v0.5.0-dev.10", BODY),
        ("v0.5.0-dev.2", ""),
        ("v0.5.0-dev.1", ""),
        ("v0.5.0", BODY),
        ("mobile-v0.5.0-dev.10", ""),
    ]);
    store(&dir.0, Product::Desktop, "0.5.0-dev.10", None, &[list], 100).unwrap();
    let v = view(&dir.0, Product::Desktop, "0.5.0-dev.10", None, 0);
    assert_eq!(versions(&v), ["0.5.0-dev.10", "0.5.0-dev.9"]);
    assert_eq!((v.older, v.message), (2, None));
    assert_eq!(
        v.entries[0].url,
        "https://github.com/Bunshn/bunshn/releases/tag/v0.5.0-dev.10"
    );
    assert_eq!(v.entries[0].release.date, "2026-12-30");
    assert!(v.entries[1].release.is_empty());
    let all = view(&dir.0, Product::Desktop, "0.5.0-dev.10", None, 100);
    assert_eq!(all.entries.len(), 4);
    // An offered update is on top, and marked.
    let v = view(
        &dir.0,
        Product::Desktop,
        "0.5.0-dev.10",
        Some("0.5.0-dev.11"),
        0,
    );
    assert_eq!(versions(&v)[0], "0.5.0-dev.11");
    assert!(v.entries[0].coming && !v.entries[1].coming);
}

#[test]
fn stable_and_test_builds_and_the_phone_are_kept_apart() {
    let dir = Dir::new("lines");
    let list = page(&[
        ("v0.5.0-dev.1", ""),
        ("v0.4.0", ""),
        ("mobile-v0.4.0", BODY),
    ]);
    store(
        &dir.0,
        Product::Desktop,
        "0.4.0",
        None,
        std::slice::from_ref(&list),
        1,
    )
    .unwrap();
    let v = view(&dir.0, Product::Desktop, "0.4.0", Some("0.5.0-dev.1"), 100);
    assert_eq!(versions(&v), ["0.4.0"]);
    assert!(v.entries[0].release.is_empty());
    let dir = Dir::new("phone");
    store(&dir.0, Product::Phone, "0.4.0", None, &[list], 1).unwrap();
    let v = view(&dir.0, Product::Phone, "0.4.0", None, 100);
    assert_eq!(versions(&v), ["0.4.0"]);
    assert!(!v.entries[0].release.is_empty());
}

fn begin(dir: &Dir, current: &str, ran_before: bool) -> Tell {
    start(&dir.0, Product::Desktop, current, ran_before);
    tell(&dir.0, Product::Desktop, current)
}

/// As if the version before had `n` sentences fewer.
fn fewer(dir: &Dir, n: usize) {
    let mut notes = Notes::load(&dir.0);
    notes.had = Some(whats_new::entries(Product::Desktop).len() - n);
    notes.save(&dir.0).unwrap();
}

#[test]
fn updated_is_said_once_and_not_on_a_first_install() {
    let dir = Dir::new("once");
    assert_eq!(begin(&dir, "0.5.0", false), Tell::No);
    assert_eq!(begin(&dir, "0.5.0", true), Tell::No);
    start(&dir.0, Product::Desktop, "0.6.0", true);
    fewer(&dir, 1);
    assert_eq!(tell(&dir.0, Product::Desktop, "0.6.0"), Tell::Yes);
    assert_eq!(begin(&dir, "0.6.0", true), Tell::No);
    // Back to an older one, as an undone update does: nothing to say.
    assert_eq!(begin(&dir, "0.5.0", true), Tell::No);
    assert_eq!(begin(&dir, "0.0.0-dev", true), Tell::No);
    // The first version that keeps notes, on a computer that had Bunshn before.
    let dir = Dir::new("older-user");
    assert_eq!(begin(&dir, "0.6.0", true), Tell::Yes);
}

#[test]
fn without_a_new_sentence_only_a_release_with_something_new_is_said() {
    let inner = "### Bug Fixes\n* inner\n";
    for (body, said) in [(inner, Tell::No), (BODY, Tell::Yes)] {
        let dir = Dir::new("quiet");
        begin(&dir, "0.5.0", false);
        assert_eq!(begin(&dir, "0.5.2", true), Tell::Ask);
        let list = page(&[("v0.5.2", inner), ("v0.5.1", body), ("v0.5.0", BODY)]);
        store(&dir.0, Product::Desktop, "0.5.2", None, &[list], 1).unwrap();
        assert_eq!(tell(&dir.0, Product::Desktop, "0.5.2"), said);
        assert_eq!(tell(&dir.0, Product::Desktop, "0.5.2"), Tell::No);
    }
}

#[test]
fn new_for_you_is_what_was_added_or_else_the_latest_few() {
    let dir = Dir::new("fresh");
    let all = whats_new::entries(Product::Desktop);
    let fresh = |dir: &Dir| view(&dir.0, Product::Desktop, "0.6.0", None, 0).fresh;
    // Nothing noted yet, and a first install.
    assert_eq!(fresh(&dir), all[..LATEST]);
    start(&dir.0, Product::Desktop, "0.6.0", false);
    assert_eq!(fresh(&dir), all[..LATEST]);
    fewer(&dir, 2);
    assert_eq!(fresh(&dir), all[..2]);
}

#[test]
fn offline_shows_what_was_kept_or_says_why_not() {
    let dir = Dir::new("offline");
    let v = view(&dir.0, Product::Desktop, "0.5.0", None, 0);
    assert!(v.entries.is_empty());
    assert!(
        v.message
            .unwrap()
            .starts_with("The notes for 0.5.0 are not here yet")
    );
    store(
        &dir.0,
        Product::Desktop,
        "0.5.0",
        None,
        &[page(&[("v0.5.0", BODY)])],
        1,
    )
    .unwrap();
    assert_eq!(
        versions(&view(&dir.0, Product::Desktop, "0.5.0", None, 0)),
        ["0.5.0"]
    );
    let v = view(&dir.0, Product::Desktop, "0.0.0-dev", None, 0);
    assert_eq!(
        v.message.as_deref(),
        Some("A build of your own has no release notes.")
    );
}

#[test]
fn github_is_asked_rarely() {
    let dir = Dir::new("due");
    let d = |offered: Option<&str>, now| due(&dir.0, "0.5.0", offered, now);
    assert!(d(None, 100_000));
    let list = page(&[("v0.5.0", "")]);
    store(&dir.0, Product::Desktop, "0.5.0", None, &[list], 100_000).unwrap();
    assert!(!d(None, 100_001));
    assert!(d(None, 100_000 + EVERY));
    // An update that the kept list does not have: once more, not again and again.
    assert!(d(Some("0.6.0"), 100_001));
    store(
        &dir.0,
        Product::Desktop,
        "0.5.0",
        Some("0.6.0"),
        &[],
        100_001,
    )
    .unwrap();
    assert!(!d(Some("0.6.0"), 100_002));
    assert!(!due(&dir.0, "0.0.0-dev", None, 0));
    // Refused after an update, with nothing kept: not at every opening.
    let dir = Dir::new("refused");
    refused(&dir.0, "0.5.0", None, 100_000);
    assert!(!due(&dir.0, "0.5.0", None, 100_001));
}

#[test]
fn the_next_page_is_asked_only_to_reach_the_version_before() {
    let dir = Dir::new("more");
    let full: Vec<_> = (0..PAGE).map(|_| ("v0.6.0-dev.1", "")).collect();
    let full = page(&full);
    assert!(more(&dir.0, Product::Desktop, "0.5.0", &full));
    // Nothing older on it yet: there would be no older versions to show.
    assert!(more(&dir.0, Product::Desktop, "0.6.0-dev.1", &full));
    assert!(!more(&dir.0, Product::Desktop, "0.6.0-dev.2", &full));
    assert!(!more(
        &dir.0,
        Product::Desktop,
        "0.5.0",
        &page(&[("v0.6.0-dev.1", "")])
    ));
}
