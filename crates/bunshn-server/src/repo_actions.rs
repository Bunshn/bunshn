//! The actions that a repository brings with it, in `.bunshn/actions.json`. Anybody who can push
//! to the repository may have written that file, so nothing in it runs until the user has seen
//! its commands and trusted exactly this content (the SHA-256 of its bytes), for this project, on
//! this computer. One byte more or less, and it asks again.
//!
//! Every run reads the file once, looks up that content, and runs from that same reading
//! (`Runs::begin_saved`). Each thread has the file of its own folder. Who may trust is decided in
//! `serve_connection`: only the client on this machine. No agent has a tool for it.

use std::{
    io::Read as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use bunshn_client::words::hides;
use bunshn_protocol::{
    Event, ProjectAction, ProjectId, ProtoError, Response, SHARED_ACTIONS_FILE, SharedActions,
    StepState, ThreadId, TrustedActions,
};
use rusqlite::{OptionalExtension as _, params};
use serde::Deserialize;

use crate::{
    actions::{checked, same_name},
    setup,
    store::{Store, append, bad, internal, lock, now_ms},
};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS actions_trust(
    project_id TEXT NOT NULL, hash TEXT NOT NULL, actions TEXT NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(project_id, hash));
";

const FILE_MAX: u64 = 64 * 1024;
/// How many versions of the file a project remembers as trusted.
const TRUSTED_MAX: i64 = 100;
/// The most spaces in a row that a command may have.
const GAP_MAX: usize = 4;
/// The most characters of what is wrong with a file.
const MISTAKE_MAX: usize = 200;

/// The file as it was at one moment. What runs comes from here, never from a second look.
pub struct Reading {
    /// The SHA-256 of its bytes. Empty when it was not read as a file at all.
    pub hash: String,
    /// Its commands, or why it offers none.
    pub actions: Result<Vec<ProjectAction>, String>,
}

impl Reading {
    fn wrong(why: &str) -> Self {
        Self {
            hash: String::new(),
            actions: Err(why.into()),
        }
    }

    /// Its commands, unless it has a mistake.
    pub fn actions(&self) -> &[ProjectAction] {
        self.actions.as_deref().unwrap_or_default()
    }
}

/// Read the file of `folder`. `None` if it has none.
pub fn read(folder: &Path) -> Option<Reading> {
    let path = folder.join(SHARED_ACTIONS_FILE);
    let dir = std::fs::symlink_metadata(path.parent()?).ok()?;
    if !dir.is_dir() {
        return Some(Reading::wrong(
            "its folder is a link, and links are not followed",
        ));
    }
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() {
        return Some(Reading::wrong("it is a link or a folder, not a file"));
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(&path).map(|f| f.take(FILE_MAX + 1));
    if let Err(e) = file.and_then(|mut f| f.read_to_end(&mut bytes)) {
        return Some(Reading::wrong(&format!("it cannot be read: {e}")));
    }
    if bytes.len() as u64 > FILE_MAX {
        return Some(Reading::wrong("it is larger than 64 KB"));
    }
    Some(Reading {
        hash: bunshn_client::fingerprint(&bytes),
        actions: parse(&bytes).map_err(|why| shown(&why)),
    })
}

/// What is wrong, without what the file could hide in it.
fn shown(why: &str) -> String {
    let plain = why.chars().filter(|c| !hides(*c) && !c.is_control());
    plain.take(MISTAKE_MAX).collect()
}

fn parse(bytes: &[u8]) -> Result<Vec<ProjectAction>, String> {
    #[derive(Deserialize)]
    struct Version {
        version: u64,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct File {
        #[serde(rename = "version")]
        _version: u64,
        actions: Vec<Action>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Action {
        name: String,
        run: String,
        #[serde(default)]
        new_worktree: bool,
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "it is not UTF-8 text")?;
    // First, as a newer one may well hold what this one does not know.
    let v: Version = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if v.version != 1 {
        return Err(format!(
            "it has version {}, and this Bunshn knows version 1",
            v.version
        ));
    }
    let file: File = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let actions = file.actions.into_iter().map(|a| ProjectAction {
        name: a.name,
        run: a.run,
        new_worktree: a.new_worktree,
    });
    let actions = checked(actions.collect())?;
    if let Some(a) = actions.iter().find(|a| blank(&a.name) || blank(&a.run)) {
        return Err(format!("{} has odd or long gaps in it", a.name.trim()));
    }
    Ok(actions)
}

/// Whether part of `s` could be pushed out of sight, or look like the end of it.
fn blank(s: &str) -> bool {
    let odd = |c: char| c != ' ' && c.is_whitespace() || c == '\u{2800}';
    s.contains(odd) || s.contains(&" ".repeat(GAP_MAX + 1))
}

/// The file in the thread's folder now, with that folder and the thread's project. `None` without
/// a file, and for a thread of "No project".
pub fn of(
    store: &Arc<Mutex<Store>>,
    thread: &ThreadId,
) -> Result<Option<(ProjectId, PathBuf, Reading)>, ProtoError> {
    let (project, cwd) = {
        let st = lock(store);
        let ctx = st.ctx(thread)?;
        let project = ctx.thread.project_id;
        let real = st.projects()?.into_iter().any(|p| {
            // "No project" has no main thread.
            p.id == project && p.main_thread().is_some()
        });
        if !real {
            return Ok(None);
        }
        (project, PathBuf::from(ctx.cwd))
    };
    let reading = read(&cwd);
    Ok(reading.map(|r| (project, cwd, r)))
}

/// Those of `theirs` that no action of the user's own replaces.
pub fn unreplaced<'a>(
    own: &'a [ProjectAction],
    theirs: &'a [ProjectAction],
) -> impl Iterator<Item = &'a ProjectAction> {
    let replaced = |a: &ProjectAction| own.iter().any(|o| same_name(&o.name, &a.name));
    theirs.iter().filter(move |a| !replaced(a))
}

/// `Request::GetSharedActions`. Who asks is not known here, so it may not trust.
pub fn look(store: &Arc<Mutex<Store>>, thread: &ThreadId) -> Result<Response, ProtoError> {
    let found = of(store, thread)?;
    let Some((project, _, reading)) = found else {
        return Ok(Response::SharedActions(SharedActions::default()));
    };
    let st = lock(store);
    let trusted = st.trusts(&project, &reading.hash);
    let last = match trusted {
        true => None,
        false => st.last_trusted(&project)?,
    };
    let (actions, mistake) = match reading.actions {
        Ok(actions) => (actions, None),
        Err(why) => (Vec::new(), Some(why)),
    };
    Ok(Response::SharedActions(SharedActions {
        version: reading.hash,
        actions,
        mistake,
        trusted,
        last,
        may_trust: false,
    }))
}

/// `Request::TrustActions`: the user has seen the commands of `version` and trusts them. Only if
/// that is what the file holds now. Worktrees that waited for it go on.
pub fn trust(
    store: &Arc<Mutex<Store>>,
    thread: &ThreadId,
    version: &str,
) -> Result<(), ProtoError> {
    let (project, _, reading) =
        of(store, thread)?.ok_or_else(|| bad(format!("{SHARED_ACTIONS_FILE} is gone")))?;
    let actions = reading.actions.map_err(bad)?;
    if reading.hash != version {
        return Err(bad(format!(
            "{SHARED_ACTIONS_FILE} has changed since you looked at it"
        )));
    }
    let waiting = {
        let mut st = lock(store);
        st.trust(&project, &reading.hash, &actions)?;
        let mut waiting = st.setups()?;
        waiting.retain(|s| {
            let locked = s.steps.iter().any(|s| s.state == StepState::Locked);
            let its = st.ctx(&s.thread_id).map(|c| c.thread.project_id);
            // One that went on without them is only taken up again from its own card.
            locked
                && s.ended_at.is_some()
                && its.is_ok_and(|p| p == project)
                && (s.waits || s.thread_id == *thread)
        });
        waiting
    };
    // Each looks at the file of its own worktree again, and stops again if that is another one.
    for s in waiting {
        if let Err(e) = setup::retry(store, &s.thread_id) {
            eprintln!("setup of a worktree: {}", e.message);
        }
    }
    Ok(())
}

/// What an agent is told of: the user's own actions, and the repository's while they are trusted.
pub fn told(store: &Arc<Mutex<Store>>, thread: &ThreadId) -> Vec<ProjectAction> {
    let found = of(store, thread).ok().flatten();
    let st = lock(store);
    let mut own = st.actions(thread);
    if let Some((project, _, reading)) = found
        && st.trusts(&project, &reading.hash)
    {
        let more: Vec<_> = unreplaced(&own, reading.actions()).cloned().collect();
        own.extend(more);
    }
    own
}

impl Store {
    /// Whether the user trusted exactly this content for the project.
    pub fn trusts(&self, project: &ProjectId, hash: &str) -> bool {
        !hash.is_empty()
            && self
                .db()
                .query_row(
                    "SELECT 1 FROM actions_trust WHERE project_id = ?1 AND hash = ?2",
                    [&project.0, hash],
                    |_| Ok(()),
                )
                .is_ok()
    }

    fn last_trusted(&self, project: &ProjectId) -> Result<Option<TrustedActions>, ProtoError> {
        let row: Option<(String, i64)> = self
            .db()
            .query_row(
                "SELECT actions, at FROM actions_trust WHERE project_id = ?1
                 ORDER BY at DESC, rowid DESC LIMIT 1",
                [&project.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        Ok(row.and_then(|(json, at)| {
            let actions = serde_json::from_str(&json).ok()?;
            Some(TrustedActions { actions, at })
        }))
    }

    fn trust(
        &mut self,
        project: &ProjectId,
        hash: &str,
        actions: &[ProjectAction],
    ) -> Result<(), ProtoError> {
        let json = serde_json::to_string(actions).map_err(internal)?;
        self.mutate(|tx, events| {
            tx.execute(
                "INSERT INTO actions_trust(project_id, hash, actions, at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(project_id, hash) DO UPDATE SET at = ?4",
                params![project.0, hash, json, now_ms()],
            )
            .map_err(internal)?;
            tx.execute(
                "DELETE FROM actions_trust WHERE project_id = ?1 AND hash NOT IN
                 (SELECT hash FROM actions_trust WHERE project_id = ?1
                  ORDER BY at DESC, rowid DESC LIMIT ?2)",
                params![project.0, TRUSTED_MAX],
            )
            .map_err(internal)?;
            let project_id = project.clone();
            append(tx, events, Event::SharedActionsChanged { project_id })
        })
    }

    /// `Request::ForgetActionsTrust`: every version asks again, and so do the project's skills and
    /// the settings that it has for Claude.
    pub fn forget_trust(&mut self, project: &ProjectId) -> Result<Response, ProtoError> {
        let mut git = self.git_yeses(Some(&project.0)).map_err(internal)?;
        let ours = self.project_answers.keys().filter(|(of, ..)| of == project);
        git.extend(ours.map(|(.., id)| id.clone()));
        self.mutate(|tx, events| {
            tx.execute(
                "DELETE FROM actions_trust WHERE project_id = ?1",
                [&project.0],
            )
            .map_err(internal)?;
            for table in ["project_trust", "skills_trust"] {
                let sql = format!("DELETE FROM {table} WHERE project_id = ?1");
                tx.execute(&sql, [&project.0]).map_err(internal)?;
            }
            let project_id = project.clone();
            append(tx, events, Event::SharedActionsChanged { project_id })
        })?;
        self.project_answers.retain(|(of, ..), _| of != project);
        crate::git_trust::forget(&git);
        Ok(Response::Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bunshn-repo-actions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const GOOD: &str = r#"{"version": 1, "actions": [
        {"name": "Test", "run": "cargo test"},
        {"name": "Install", "run": "npm ci", "newWorktree": true}]}"#;

    #[test]
    fn a_file_is_taken_whole_or_not_at_all() {
        let found = parse(GOOD.as_bytes()).unwrap();
        let said: Vec<_> = found
            .iter()
            .map(|a| (a.name.as_str(), a.run.as_str(), a.new_worktree))
            .collect();
        assert_eq!(
            said,
            [("Test", "cargo test", false), ("Install", "npm ci", true)]
        );
        let one = |a: &str| format!(r#"{{"version": 1, "actions": [{a}]}}"#);
        let ok = r#"{"name": "a", "run": "b"}"#;
        let many = vec![r#"{"name": "NAME", "run": "b"}"#; 51];
        let many = many.iter().enumerate();
        let many: Vec<_> = many
            .map(|(i, a)| a.replace("NAME", &i.to_string()))
            .collect();
        for (bad, why) in [
            (String::new(), "line 1"),
            ("{\"version\": 1,\n\"actions\": [{]}".into(), "line 2"),
            (r#"{"version": 2, "actions": {}}"#.into(), "version 2"),
            (
                r#"{"version": 1, "version": 1, "actions": []}"#.into(),
                "duplicate",
            ),
            (
                r#"{"version": 1, "actions": [], "copy": []}"#.into(),
                "copy",
            ),
            (one(r#"{"name": "a", "run": "b", "cwd": ".."}"#), "cwd"),
            (one(r#"{"name": "a", "run": "b", "run": "c"}"#), "duplicate"),
            (one(r#"{"name": "a", "run": ""}"#), "command"),
            (one(r#"{"name": "a", "run": "b\nc"}"#), "one line"),
            (one("{\"name\": \"a\", \"run\": \"b\u{202e}c\"}"), "hidden"),
            (one("{\"name\": \"a\u{200b}\", \"run\": \"b\"}"), "hidden"),
            (
                one(&format!(r#"{ok}, {{"name": "A", "run": "c"}}"#)),
                "two actions",
            ),
            (one(&many.join(",")), "at most 50"),
            (one("{\"name\": \"a\", \"run\": \"b     c\"}"), "gaps"),
            (one("{\"name\": \"a\", \"run\": \"b\u{a0}c\"}"), "gaps"),
        ] {
            let said = parse(bad.as_bytes()).unwrap_err();
            assert!(said.contains(why), "{bad}: {said}");
        }
        assert!(parse(&[0xff, 0xfe]).is_err());
        assert_eq!(shown("a\u{202e}b\u{1b}[31m"), "ab[31m");
    }

    #[test]
    fn only_a_real_file_is_read_and_each_byte_counts() {
        let dir = dir("read");
        assert!(read(&dir).is_none());
        std::fs::create_dir(dir.join(".bunshn")).unwrap();
        assert!(read(&dir).is_none());
        let file = dir.join(SHARED_ACTIONS_FILE);
        std::fs::write(&file, GOOD).unwrap();
        let first = read(&dir).unwrap();
        assert_eq!(first.actions().len(), 2);
        std::fs::write(&file, format!("{GOOD} ")).unwrap();
        let second = read(&dir).unwrap();
        assert_eq!(second.actions(), first.actions());
        assert_ne!(second.hash, first.hash);

        let big = format!("{GOOD}{}", " ".repeat(FILE_MAX as usize));
        std::fs::write(&file, big).unwrap();
        let big = read(&dir).unwrap();
        assert!(big.hash.is_empty() && big.actions.is_err());
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(read(&dir).unwrap().actions.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        use std::os::unix::fs::symlink;
        let dir = dir("links");
        std::fs::create_dir_all(dir.join("real/.bunshn")).unwrap();
        std::fs::write(dir.join("real").join(SHARED_ACTIONS_FILE), GOOD).unwrap();
        std::fs::create_dir_all(dir.join("a/.bunshn")).unwrap();
        let there = dir.join("real").join(SHARED_ACTIONS_FILE);
        symlink(there, dir.join("a").join(SHARED_ACTIONS_FILE)).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        symlink(dir.join("real/.bunshn"), dir.join("b/.bunshn")).unwrap();
        for linked in ["a", "b"] {
            let r = read(&dir.join(linked)).unwrap();
            assert!(r.hash.is_empty() && r.actions.is_err(), "{linked}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
