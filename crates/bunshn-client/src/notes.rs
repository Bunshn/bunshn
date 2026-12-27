//! Notes (`bunshn_protocol::Note`) as the desktop and the phone list them, and what they say of
//! them.

use std::cmp::Reverse;

use bunshn_protocol::{
    CardState, MAX_NOTE_TEXT, MAX_NOTE_TITLE, Note, NoteAct, NoteCard, NoteScope, NoteState,
    NoteWaits, Provider, Request,
};

const DAY: i64 = 24 * 60 * 60 * 1000;

/// Under the switch for memory.
pub const OWN_MEMORY: &str = "Claude\u{2019}s own memory is off in Bunshn while this is on.";

/// What the card says under the title. `project`: the name of the note's; `agent`: whose card.
pub fn line(c: &NoteCard, project: &str, agent: Option<Provider>) -> String {
    let you = c.scope == NoteScope::You;
    match (c.state, c.act) {
        (CardState::Applied, NoteAct::Added) if you => {
            "Saved about you. Every agent starts with it.".into()
        }
        (CardState::Applied, NoteAct::Added) => {
            format!("Saved for {project}. Every agent in this project starts with it.")
        }
        (CardState::Applied, NoteAct::Changed) if you => "Changed in the notes about you.".into(),
        (CardState::Applied, NoteAct::Changed) => format!("Changed for {project}."),
        (CardState::Applied, NoteAct::Deleted) if you => "Deleted from the notes about you.".into(),
        (CardState::Applied, NoteAct::Deleted) => format!("Deleted from the notes of {project}."),
        (CardState::Waiting, act) => {
            let what = match act {
                NoteAct::Added => "Not used until you keep it",
                NoteAct::Changed => "The old text stays until you keep this change",
                NoteAct::Deleted => "Not deleted until you agree",
            };
            let why = match c.why {
                Some(NoteWaits::AboutYou) => "it is about you, for every project",
                Some(NoteWaits::Yours) => "you wrote or pinned this note",
                Some(NoteWaits::Limited) => "this thread may use only some tools",
                Some(NoteWaits::Web) if agent == Some(Provider::Grok) => {
                    "Grok can search the web without saying so"
                }
                // Not known is no less of a reason.
                Some(NoteWaits::Web) | None => "this thread has read pages from the web",
            };
            format!("{what}: {why}.")
        }
        (CardState::Declined, _) if c.why.is_some() => "Discarded.".into(),
        (CardState::Declined, _) => "Undone.".into(),
        (CardState::Past, _) => "This note has changed since.".into(),
    }
}

/// The title and text of a note as its fields have them: what waits, else the note.
pub fn words(n: &Note) -> (String, String) {
    match &n.waits {
        Some(c) if c.act == NoteAct::Changed => (c.title.clone(), c.text.clone()),
        _ => (n.title.clone(), n.text.clone()),
    }
}

/// The files that go with [`words`].
pub fn files(n: &Note) -> &[String] {
    match &n.waits {
        Some(c) if c.act == NoteAct::Changed => &c.files,
        _ => &n.files,
    }
}

/// What the buttons say that answer an agent which wants to do `act`: yes, and no.
pub fn answers(act: NoteAct) -> (&'static str, &'static str) {
    match act {
        NoteAct::Deleted => ("Delete", "Leave it"),
        NoteAct::Added | NoteAct::Changed => ("Keep", "Discard"),
    }
}

/// The lists of the page.
#[derive(Debug, Default, PartialEq)]
pub struct Sorted<'a> {
    pub check: Vec<&'a Note>,
    pub start: Vec<&'a Note>,
    pub search: Vec<&'a Note>,
    pub deleted: Vec<&'a Note>,
}

pub fn sort<'a>(notes: &'a [Note], find: &str) -> Sorted<'a> {
    let find = find.to_lowercase();
    let mut out = Sorted::default();
    for n in notes {
        let (title, text) = words(n);
        let all = format!("{title}\n{text}\n{}", files(n).join("\n")).to_lowercase();
        if !find.split_whitespace().all(|w| all.contains(w)) {
            continue;
        }
        let list = match n.state {
            NoteState::Deleted => &mut out.deleted,
            NoteState::Waiting => &mut out.check,
            NoteState::Active if n.waits.is_some() || !n.missing.is_empty() => &mut out.check,
            NoteState::Active if n.listed => &mut out.start,
            NoteState::Active => &mut out.search,
        };
        list.push(n);
    }
    // As agents get them.
    let rank = |n: &&Note| Reverse((n.pinned, n.uses, n.changed_at));
    out.start.sort_by_key(rank);
    for list in [&mut out.check, &mut out.search, &mut out.deleted] {
        list.sort_by_key(|n| Reverse(n.changed_at));
    }
    out
}

/// What the titles of `notes` cost each session, at four characters a token.
pub fn tokens(notes: &[&Note]) -> usize {
    let line = |n: &&Note| n.title.chars().count() + n.id.to_string().len() + 5;
    notes.iter().map(line).sum::<usize>().div_ceil(4)
}

/// How much agents used it, or how long they have not.
pub fn used(n: &Note, now: i64) -> Option<String> {
    let idle = (now - n.used_at.unwrap_or(0).max(n.changed_at)) / DAY;
    match n.uses {
        _ if !n.listed && idle >= 60 => Some(format!("not used for {} months", idle / 30)),
        0 => None,
        1 => Some("used once".into()),
        2 => Some("used twice".into()),
        u => Some(format!("used {u} times")),
    }
}

/// Who wrote a note as it is.
pub fn by(n: &Note) -> &'static str {
    match (n.harness, &n.by) {
        (Some(h), _) => h.agent(),
        (None, Some(_)) => "An agent",
        (None, None) => "You",
    }
}

/// Why a note is in the first list.
pub fn to_check(n: &Note, who: &str) -> String {
    let Some(c) = &n.waits else {
        return match &n.missing[..] {
            [one] => format!("{one} is gone"),
            all => format!("{} are gone", all.join(", ")),
        };
    };
    let what = match (c.act, c.why) {
        (NoteAct::Changed, _) => "An agent wants to change it",
        (NoteAct::Deleted, _) => "An agent wants to delete it",
        (NoteAct::Added, Some(NoteWaits::Web)) if n.harness == Some(Provider::Grok) => {
            return "Grok can search the web without saying so".into();
        }
        (NoteAct::Added, Some(NoteWaits::Web)) => {
            return format!("{who} has read pages from the web");
        }
        (NoteAct::Added, Some(NoteWaits::Limited)) => {
            return format!("{who} may use only some tools there");
        }
        (NoteAct::Added, _) => return format!("{who} wants to add it"),
    };
    match c.why {
        Some(NoteWaits::Web) => format!("{what}, and text from the web can be in it"),
        Some(NoteWaits::Limited) => format!("{what}, and may use only some tools"),
        Some(NoteWaits::Yours | NoteWaits::AboutYou) | None => what.into(),
    }
}

/// `steering` with a note at its end.
pub fn with_note(steering: &str, title: &str, text: &str) -> String {
    let all = format!("{}\n\n{}\n{}", steering.trim(), title.trim(), text.trim());
    all.trim().to_owned()
}

/// The title and text of a note as they can be saved, or what is wrong with them.
pub fn checked((title, text): &(String, String)) -> Result<(String, String), String> {
    let (title, text) = (title.trim(), text.trim());
    let long = |what: &str, s: &str, max: usize| match s.chars().count() {
        n if n > max => Err(format!("The {what} has {n} characters, {max} at most.")),
        _ => Ok(()),
    };
    if title.is_empty() {
        return Err("A note needs a title.".into());
    }
    long("title", title, MAX_NOTE_TITLE)?;
    long("text", text, MAX_NOTE_TEXT)?;
    Ok((title.to_owned(), text.to_owned()))
}

/// Save `n` without those of its files that are gone.
pub fn without_gone(n: &Note) -> Request {
    let files = n.files.iter().filter(|f| !n.missing.contains(f));
    Request::SaveNote {
        id: Some(n.id),
        scope: n.scope.clone(),
        title: n.title.clone(),
        text: n.text.clone(),
        files: files.cloned().collect(),
        base: n.version,
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{ProjectId, ThreadId};

    use super::*;

    fn note(id: i64, title: &str) -> Note {
        Note {
            id,
            scope: NoteScope::Project(ProjectId("p".into())),
            title: title.into(),
            text: "The text".into(),
            files: Vec::new(),
            state: NoteState::Active,
            pinned: false,
            yours: false,
            by: Some(ThreadId("t1".into())),
            harness: Some(Provider::Codex),
            created_at: 0,
            changed_at: id,
            used_at: None,
            uses: 0,
            version: 3,
            missing: Vec::new(),
            listed: true,
            waits: None,
            older: Vec::new(),
        }
    }

    fn waits(n: Note, act: NoteAct, why: NoteWaits) -> Note {
        let card = NoteCard {
            id: 70 + n.id,
            note: n.id,
            scope: n.scope.clone(),
            act,
            state: CardState::Waiting,
            why: Some(why),
            title: n.title.clone(),
            text: "As the agent wants it".into(),
            files: Vec::new(),
            version: n.version,
        };
        Note {
            waits: Some(card),
            ..n
        }
    }

    fn some() -> Vec<Note> {
        let gone = vec!["a.rs".to_owned()];
        vec![
            note(1, "Plain"),
            Note {
                pinned: true,
                ..note(2, "Pinned")
            },
            Note {
                listed: false,
                ..note(3, "Old")
            },
            Note {
                state: NoteState::Deleted,
                missing: gone.clone(),
                ..note(4, "Deleted")
            },
            waits(note(5, "Changed"), NoteAct::Changed, NoteWaits::Yours),
            Note {
                files: vec!["a.rs".into(), "b.rs".into()],
                missing: gone,
                listed: false,
                ..note(6, "Its file is gone")
            },
        ]
    }

    #[test]
    fn each_note_is_in_one_list() {
        let all = some();
        let ids = |l: &[&Note]| l.iter().map(|n| n.id).collect::<Vec<_>>();
        let s = sort(&all, "");
        assert_eq!(ids(&s.check), [6, 5]);
        assert_eq!(ids(&s.start), [2, 1]);
        assert_eq!(ids(&s.search), [3]);
        assert_eq!(ids(&s.deleted), [4]);
        // "- 2: Pinned" and "- 1: Plain", with their line ends.
        assert_eq!(tokens(&s.start), 6);
        let s = sort(&all, "agent WANTS");
        assert_eq!(ids(&s.check), [5]);
        assert_eq!(sort(&all, "nothing"), Sorted::default());
        assert_eq!(ids(&sort(&all, "b.rs").check), [6]);
    }

    #[test]
    fn what_waits_is_shown_with_its_own_files() {
        let mut n = waits(note(1, "Old"), NoteAct::Changed, NoteWaits::Web);
        n.files = vec!["old.rs".into()];
        let card = n.waits.as_mut().unwrap();
        (card.title, card.files) = ("New".into(), vec!["new.rs".into()]);
        assert_eq!(words(&n).0, "New");
        assert_eq!(files(&n), ["new.rs"]);
        assert_eq!(sort(std::slice::from_ref(&n), "new.rs").check.len(), 1);
        n.waits = None;
        assert_eq!(
            (&*words(&n).0, files(&n)),
            ("Old", &["old.rs".to_owned()][..])
        );
        assert_eq!(answers(NoteAct::Deleted).0, "Delete");
    }

    #[test]
    fn the_words_say_why_it_waits() {
        let all = some();
        assert_eq!(to_check(&all[5], "Codex"), "a.rs is gone");
        assert_eq!(to_check(&all[4], "Codex"), "An agent wants to change it");
        let web = waits(note(7, "x"), NoteAct::Added, NoteWaits::Web);
        assert_eq!(to_check(&web, "Codex"), "Codex has read pages from the web");
        let grok = |n: Note| Note {
            harness: Some(Provider::Grok),
            ..n
        };
        let web = grok(web);
        let says = "Grok can search the web without saying so";
        assert_eq!(to_check(&web, "Grok"), says);
        let card = web.waits.as_ref().unwrap();
        assert!(line(card, "shop", web.harness).contains(says));
        assert!(!line(card, "shop", Some(Provider::Codex)).contains("Grok"));
        // Who wants the change is not known here, only who wrote the note.
        let web = grok(waits(note(7, "x"), NoteAct::Changed, NoteWaits::Web));
        assert!(to_check(&web, "Grok").ends_with("text from the web can be in it"));
        let Request::SaveNote { files, base, .. } = without_gone(&all[5]) else {
            panic!("a save")
        };
        assert_eq!((files, base), (vec!["b.rs".to_owned()], 3));
        assert_eq!(with_note("", "Title", ""), "Title");
        assert_eq!(with_note("Rule", "Title", "Text"), "Rule\n\nTitle\nText");
    }
}
