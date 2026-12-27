//! The notes that agents and the user write (`bunshn_protocol::Note`): their cards in a chat, and the
//! list of a project's or of those about the user.

use bunshn_client::notes::{self, Sorted};
use bunshn_protocol::{
    CardState, NoteAct, NoteCard, NoteScope, NoteState, ORCHESTRATOR_PROJECT, ProjectId,
    ProtoError, Provider, Request, Response,
};

use crate::model::State;
use crate::{Core, CoreError, failed, lock, now_ms};

/// What an agent did with a note, or wants to do.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct MemoInfo {
    /// For `Core::keep_note`.
    pub card: i64,
    pub title: String,
    /// "" where it was used at once: then `line` says enough.
    pub text: String,
    pub files: Vec<String>,
    pub line: String,
    /// The user has yet to say yes.
    pub waits: bool,
    /// It was undone or discarded, or the note has changed since.
    pub over: bool,
    /// What the buttons that call `Core::keep_note` say, "" for none. The first keeps it.
    pub yes: String,
    pub no: String,
    /// What `Core::save_note` needs to change it.
    pub edit: Option<Draft>,
}

/// A note as it is about to be saved.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Draft {
    /// `None`: a new one.
    pub id: Option<i64>,
    /// `None`: about the user.
    pub project: Option<String>,
    pub title: String,
    pub text: String,
    pub files: Vec<String>,
    /// The version that it was read at.
    pub base: u64,
}

/// A project that can have notes.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct NoteProject {
    pub id: String,
    pub name: String,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct NoteList {
    /// Memory is on at all, and for this project.
    pub on: bool,
    pub project_on: bool,
    /// Those that wait for the user, or whose file is gone.
    pub check: Vec<NoteInfo>,
    /// Agents start with these.
    pub start: Vec<NoteInfo>,
    /// Agents find these by a search.
    pub search: Vec<NoteInfo>,
    /// `Core::restore_note` brings them back.
    pub deleted: Vec<NoteInfo>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct NoteInfo {
    pub id: i64,
    /// The title in use. A list shows that of `draft`: it is what waits.
    pub title: String,
    /// "Codex, used 3 times", or why it is to be checked.
    pub line: String,
    /// What is in the fields: what an agent wants it to be, if it wants a change.
    pub draft: Draft,
    /// The text in use, while an agent wants another one, and its files.
    pub now: Option<String>,
    pub now_files: Vec<String>,
    /// Those of its files that are gone.
    pub missing: Vec<String>,
    /// The card to answer with `Core::keep_note`, and what the buttons for it say.
    pub card: Option<i64>,
    pub yes: String,
    pub no: String,
    pub pinned: bool,
    pub deleted: bool,
    /// "Codex".
    pub by: String,
    /// Unix milliseconds.
    pub changed_at: i64,
    pub used_at: Option<i64>,
    /// The thread it was written in, if it is still there.
    pub thread_id: Option<String>,
    pub thread: String,
    /// As it was before, newest first.
    pub older: Vec<OlderNote>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct OlderNote {
    /// For `Core::restore_note`.
    pub version: u64,
    pub title: String,
    /// To read before it is brought back, as are the files.
    pub text: String,
    pub files: Vec<String>,
    pub by: String,
    pub at: i64,
}

fn project_of(scope: &NoteScope) -> Option<String> {
    match scope {
        NoteScope::You => None,
        NoteScope::Project(p) => Some(p.0.clone()),
    }
}

fn scope_of(project: Option<String>) -> NoteScope {
    project.map_or(NoteScope::You, |p| NoteScope::Project(ProjectId(p)))
}

impl State {
    /// The card about a note. `project`: the name of the chat's.
    pub fn memo(&self, c: &NoteCard, project: &str, agent: Option<Provider>) -> MemoInfo {
        let waits = c.state == CardState::Waiting;
        let over = !waits && c.state != CardState::Applied;
        let (yes, no) = match (waits, c.act) {
            _ if over => ("", ""),
            (true, act) => notes::answers(act),
            (false, _) => ("", "Undo"),
        };
        let draft = Draft {
            id: Some(c.note),
            project: project_of(&c.scope),
            title: c.title.clone(),
            text: c.text.clone(),
            files: c.files.clone(),
            base: c.version,
        };
        MemoInfo {
            card: c.id,
            title: c.title.clone(),
            // The user says yes to all of it, so all of it is there to read.
            text: if waits { c.text.clone() } else { String::new() },
            files: if waits { c.files.clone() } else { Vec::new() },
            line: notes::line(
                c,
                if project.is_empty() {
                    "this project"
                } else {
                    project
                },
                agent,
            ),
            waits,
            over,
            yes: yes.to_owned(),
            no: no.to_owned(),
            edit: (!over && c.act != NoteAct::Deleted).then_some(draft),
        }
    }

    fn note_info(&self, n: &bunshn_protocol::Note) -> NoteInfo {
        let (title, text) = notes::words(n);
        let by = notes::by(n);
        let deleted = n.state == NoteState::Deleted;
        let line = if !deleted && (n.waits.is_some() || !n.missing.is_empty()) {
            notes::to_check(n, by)
        } else {
            let pinned = (n.pinned && !deleted).then(|| "pinned".to_owned());
            let used = notes::used(n, now_ms()).filter(|_| !deleted);
            let all = [Some(by.to_owned()), pinned, used];
            all.into_iter().flatten().collect::<Vec<_>>().join(", ")
        };
        let (yes, no) = n.waits.as_ref().map_or(("", ""), |c| notes::answers(c.act));
        let change = n.waits.as_ref().filter(|c| c.act == NoteAct::Changed);
        let thread = n.by.as_ref().and_then(|id| self.thread(id));
        let older = n.older.iter().map(|o| OlderNote {
            version: o.version,
            title: o.title.clone(),
            text: o.text.clone(),
            files: o.files.clone(),
            by: match &o.by {
                None => "You",
                Some(id) => self.thread(id).map_or("An agent", |t| t.provider.agent()),
            }
            .to_owned(),
            at: o.at,
        });
        NoteInfo {
            id: n.id,
            title: n.title.clone(),
            line,
            now: change.map(|_| n.text.clone()),
            now_files: change.map_or_else(Vec::new, |_| n.files.clone()),
            draft: Draft {
                id: Some(n.id),
                project: project_of(&n.scope),
                title,
                text,
                files: notes::files(n).to_vec(),
                base: n.version,
            },
            missing: n.missing.clone(),
            card: n.waits.as_ref().map(|c| c.id),
            yes: yes.to_owned(),
            no: no.to_owned(),
            pinned: n.pinned,
            deleted,
            by: by.to_owned(),
            changed_at: n.changed_at,
            used_at: n.used_at,
            thread_id: thread.map(|t| t.id.0.clone()),
            thread: thread.map_or(String::new(), |t| t.title.clone()),
            older: older.collect(),
        }
    }
}

fn done(reply: Result<Response, ProtoError>) -> Result<(), CoreError> {
    match reply? {
        Response::Ok | Response::Note(_) => Ok(()),
        _ => Err(failed("Unexpected answer")),
    }
}

#[uniffi::export]
impl Core {
    /// The projects that can have notes.
    pub fn note_projects(&self) -> Vec<NoteProject> {
        let me = lock(&self.inner);
        let projects = me.state.projects.iter();
        let its = projects.filter(|p| p.main_thread().is_some() && p.id.0 != ORCHESTRATOR_PROJECT);
        its.map(|p| NoteProject {
            id: p.id.0.clone(),
            name: p.name.clone(),
        })
        .collect()
    }

    /// Goes up when an agent did something with a note, or the user somewhere else.
    pub fn notes_version(&self) -> u32 {
        lock(&self.inner).state.notes
    }

    /// The notes of a project, or those about the user.
    pub async fn note_list(&self, project: Option<String>) -> Result<NoteList, CoreError> {
        let Response::Notes(all) = self.ask(Request::ListNotes(scope_of(project))).await? else {
            return Err(failed("Unexpected answer"));
        };
        let me = lock(&self.inner);
        let info = |list: Vec<&bunshn_protocol::Note>| {
            let list = list.into_iter().map(|n| me.state.note_info(n));
            list.collect::<Vec<_>>()
        };
        let Sorted {
            check,
            start,
            search,
            deleted,
        } = notes::sort(&all.notes, "");
        Ok(NoteList {
            on: all.on,
            project_on: all.project_on,
            check: info(check),
            start: info(start),
            search: info(search),
            deleted: info(deleted),
        })
    }

    /// Save a new note, or a change of one. What waited for the user there is settled by it.
    pub async fn save_note(&self, draft: Draft) -> Result<(), CoreError> {
        let (title, text) = notes::checked(&(draft.title, draft.text)).map_err(failed)?;
        let req = Request::SaveNote {
            id: draft.id,
            scope: scope_of(draft.project),
            title,
            text,
            files: draft.files,
            base: draft.base,
        };
        done(self.ask(req).await)
    }

    /// The answer to a card: keep what waits or discard it, or undo what is in use.
    pub async fn keep_note(&self, card: i64, keep: bool) -> Result<(), CoreError> {
        done(self.ask(Request::KeepNote { card, keep }).await)
    }

    pub async fn pin_note(&self, id: i64, pinned: bool) -> Result<(), CoreError> {
        done(self.ask(Request::PinNote { id, pinned }).await)
    }

    pub async fn delete_note(&self, id: i64) -> Result<(), CoreError> {
        done(self.ask(Request::DeleteNote { id }).await)
    }

    /// Bring back a deleted note, or an earlier version of one.
    pub async fn restore_note(&self, id: i64, version: Option<u64>) -> Result<(), CoreError> {
        done(self.ask(Request::RestoreNote { id, version }).await)
    }

    /// Switch memory on or off for a project.
    pub async fn set_memory(&self, project: String, on: bool) -> Result<(), CoreError> {
        let project_id = Some(ProjectId(project));
        done(self.ask(Request::SetMemory { project_id, on }).await)
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{Event, MessageTo, Note, NoteVersion, NoteWaits, Role};

    use super::*;
    use crate::chat::Item;
    use crate::log::Log;
    use crate::model::tests::{project, thread, tid};

    fn card(id: i64, act: NoteAct, state: CardState) -> NoteCard {
        NoteCard {
            id,
            note: 7,
            scope: NoteScope::Project(ProjectId("p".into())),
            act,
            state,
            why: (state == CardState::Waiting).then_some(NoteWaits::Web),
            title: "The API allows 40 requests".into(),
            text: "A minute".into(),
            files: vec!["api.rs".into()],
            version: 3,
        }
    }

    fn state() -> State {
        let mut s = State::default();
        s.projects = vec![project("p", "shop")];
        s.threads = vec![thread("t", "p", 0)];
        s.logs.insert(tid("t"), Log::default());
        s.open = Some(MessageTo::Thread(tid("t")));
        s
    }

    #[test]
    fn the_card_stands_for_the_message_and_follows_the_note() {
        let mut s = state();
        let say = |id: i64| Event::MessageAppended {
            thread_id: tid("t"),
            role: Role::System,
            text: "in words".into(),
            message_id: Some(format!("{}{id}", bunshn_protocol::NOTE)),
        };
        let is = |card| Event::NoteChanged {
            thread_id: tid("t"),
            card,
        };
        s.apply_event(is(card(1, NoteAct::Added, CardState::Waiting)));
        s.apply_event(say(1));
        // One whose card did not come is said in words.
        s.apply_event(say(2));
        let shown = |s: &State| {
            let log = &s.logs[&tid("t")];
            let items = log.rows.iter().filter_map(|r| s.item(r, log));
            items.collect::<Vec<_>>()
        };
        let [Item::Memo { memo }, Item::Note { .. }] = &shown(&s)[..] else {
            panic!("{:?}", shown(&s))
        };
        assert!(memo.waits && memo.text == "A minute" && memo.files == ["api.rs"]);
        assert_eq!((&*memo.yes, &*memo.no), ("Keep", "Discard"));
        let edit = memo.edit.clone().unwrap();
        assert_eq!(
            (edit.id, edit.project, edit.base),
            (Some(7), Some("p".into()), 3)
        );
        s.apply_event(is(card(1, NoteAct::Added, CardState::Applied)));
        let Item::Memo { memo } = &shown(&s)[0] else {
            panic!("a card")
        };
        assert_eq!((&*memo.yes, &*memo.no, &*memo.text), ("", "Undo", ""));
        assert!(memo.line.contains("shop"));
        s.apply_event(is(card(1, NoteAct::Added, CardState::Past)));
        let Item::Memo { memo } = &shown(&s)[0] else {
            panic!("a card")
        };
        assert!(memo.over && memo.no.is_empty() && memo.edit.is_none());
        assert_eq!(s.notes, 3);
    }

    #[test]
    fn a_note_says_who_and_what_an_agent_wants() {
        let wants = NoteCard {
            title: "New title".into(),
            ..card(5, NoteAct::Changed, CardState::Waiting)
        };
        let mut n = Note {
            id: 7,
            scope: NoteScope::Project(ProjectId("p".into())),
            title: "Title".into(),
            text: "Text".into(),
            files: vec!["a.rs".into()],
            state: NoteState::Active,
            pinned: true,
            yours: false,
            by: Some(tid("t")),
            harness: Some(Provider::Codex),
            created_at: 0,
            changed_at: now_ms(),
            used_at: None,
            uses: 3,
            version: 3,
            missing: Vec::new(),
            listed: true,
            waits: Some(wants),
            older: vec![NoteVersion {
                version: 1,
                title: "Old".into(),
                text: "Old text".into(),
                files: vec!["old.rs".into()],
                by: Some(tid("gone")),
                at: 1,
            }],
        };
        let s = state();
        let info = s.note_info(&n);
        assert_eq!((&*info.title, &*info.draft.title), ("Title", "New title"));
        assert_eq!((info.card, info.now.as_deref()), (Some(5), Some("Text")));
        assert_eq!(
            (&info.draft.files[..], &info.now_files[..]),
            (&["api.rs".to_owned()][..], &["a.rs".to_owned()][..])
        );
        assert_eq!((&*info.yes, &*info.no), ("Keep", "Discard"));
        assert_eq!(info.thread_id.as_deref(), Some("t"));
        let old = &info.older[0];
        assert_eq!((&*old.by, &*old.text), ("An agent", "Old text"));
        assert_eq!(old.files, ["old.rs"]);
        n.waits = Some(card(5, NoteAct::Deleted, CardState::Waiting));
        let info = s.note_info(&n);
        assert_eq!((&*info.yes, &*info.no), ("Delete", "Leave it"));
        n.waits = None;
        let info = s.note_info(&n);
        assert_eq!(info.line, "Codex, pinned, used 3 times");
        assert_eq!(info.draft.files, ["a.rs"]);
    }
}
