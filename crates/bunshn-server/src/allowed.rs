//! What runs without asking the user: the lines they put on the list with "Always allow", for a
//! thread, a project or this whole server, until they take them off (Settings > Allowed).
//!
//! Only the user changes the list: the requests are a client's, and no tool of an agent's leads
//! here. Bunshn keeps it itself and answers the harness "once" each time, so that a line taken off
//! holds from the next question on.
//!
//! A line is one exact command in one folder, or one named tool. Everything that could make the same
//! words something else is in its key: who runs it and with which tool or shell, the folder with its
//! links followed, and all else the call says. Where the harness does not tell one of these, there is
//! no [`Call`], and the user is asked as before.

use std::{path::Path, time::Instant};

use bunshn_client::words::{ALWAYS, FROM_SCRIPT, OFFERS, scope_word, visible};
use bunshn_protocol::{
    AllowScope, AllowedLine, ApprovalId, EphemeralEvent, PermissionMode, ProjectId, ProtoError,
    ThreadId,
};
use rusqlite::{OptionalExtension as _, params};
use serde_json::{Value, json};

use crate::store::{Store, bad, internal, now_ms};

/// `of` is the thread or the project, '' for everywhere.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS allowed(
    id INTEGER PRIMARY KEY AUTOINCREMENT, scope INTEGER NOT NULL, of TEXT NOT NULL,
    key TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, folder TEXT, by TEXT NOT NULL,
    at INTEGER NOT NULL, UNIQUE(scope, of, key));
";

/// The longest command: the user has read it whole.
const COMMAND_MAX: usize = 4000;
/// The most lines, so that the list fits in one answer.
const LINES_MAX: i64 = 1000;

const UNTIL: &str = "until you take it off the list in Settings > Allowed";

/// What an agent wants to do, told apart from everything else.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    key: String,
    kind: &'static str,
    text: String,
    folder: Option<String>,
    by: String,
    /// It is the same thing in every project.
    everywhere: bool,
    /// What else a yes covers, as a sentence for the card.
    also: &'static str,
}

pub(crate) const FILES: &str =
    "Also whatever the project's files make it do by then, which agents can change";

impl Call {
    /// `command`, which `who` runs with `tool` in `folder`, in a shell that knows nothing of the
    /// commands before it. `rest` is all else that the call says and that changes what it does.
    pub fn command(
        who: &str,
        tool: &str,
        command: &str,
        rest: &Value,
        folder: &Path,
    ) -> Option<Self> {
        // What is not seen as it is cannot be agreed to.
        let seen = command.len() <= COMMAND_MAX && visible(command) == command;
        if command.trim().is_empty() || !seen || !folder.is_absolute() {
            return None;
        }
        // Where the links lead now: one that is pointed elsewhere later is another folder.
        let folder = crate::files::dunce_canon(folder).ok()?;
        let folder = folder.to_str()?.to_owned();
        if visible(&folder) != folder {
            return None;
        }
        let rest = settings(rest);
        // `git`, a build tool or a script starts what the files of a project name.
        let everywhere = rest.is_empty() && crate::limits::only_reads(command);
        Some(Self {
            key: json!(["command", who, tool, command, rest, folder]).to_string(),
            kind: "command",
            text: command.to_owned(),
            folder: Some(folder),
            by: format!("{}, {tool}", called(who)),
            everywhere,
            also: if everywhere { "" } else { FILES },
        })
    }

    /// The tool `tool` of the tool server `server`, as `who` names them. `is` tells a server apart
    /// from another one of this name, if that is known: only then can it be the same in every
    /// project, unless it `starts_in` the folder of the thread, where files can make it another.
    pub fn tool(
        who: &str,
        server: &str,
        tool: &str,
        is: Option<&Value>,
        starts_in: bool,
    ) -> Option<Self> {
        let text = format!("{server}: {tool}");
        if server.is_empty() || tool.is_empty() || text.len() > 300 || visible(&text) != text {
            return None;
        }
        Some(Self {
            key: json!(["tool", who, server, tool, is, starts_in]).to_string(),
            kind: "tool",
            text,
            folder: None,
            by: called(who).to_owned(),
            everywhere: is.is_some() && !starts_in,
            also: match is {
                None => "Also if the agent's settings have another tool server by that name then",
                Some(_) if starts_in => FILES,
                Some(_) => "",
            },
        })
    }

    /// A yes covers this too, as the agent does not say when it is so.
    pub fn also(self, also: &'static str) -> Self {
        Self { also, ..self }
    }

    /// What a yes covers, for the card.
    fn covers(&self) -> String {
        let what = match &self.folder {
            Some(folder) => format!("Exactly this command in {folder}, {UNTIL}"),
            None => format!("This tool, whatever it is asked to do, {UNTIL}"),
        };
        match self.also {
            "" => what,
            also => format!("{what}. {also}"),
        }
    }
}

/// A harness as the user knows it.
fn called(who: &str) -> &str {
    match who {
        "opencode" => "OpenCode",
        "grok" => "Grok Build",
        _ => who,
    }
}

/// What of a call's other fields says more than leaving it out would.
fn settings(rest: &Value) -> serde_json::Map<String, Value> {
    let mut rest = rest.as_object().cloned().unwrap_or_default();
    rest.retain(|_, v| !v.is_null() && *v != false);
    rest
}

/// The input of a call without `names`.
pub fn without(input: &Value, names: &[&str]) -> Value {
    let mut rest = input.clone();
    if let Some(rest) = rest.as_object_mut() {
        rest.retain(|name, _| !names.contains(&name.as_str()));
    }
    rest
}

/// What only Bunshn says on a card.
pub const ONLY_OURS: [&str; 3] = [ALWAYS, OFFERS, FROM_SCRIPT];

/// Take out of a card what only Bunshn says there: an agent writes the rest of it.
pub fn clean(card: &mut Value) {
    if let Some(card) = card.as_object_mut() {
        card.retain(|name, _| !ONLY_OURS.contains(&name.as_str()));
    }
}

/// A call that waits for the user's answer.
pub struct Open {
    approval: ApprovalId,
    thread: ThreadId,
    call: Call,
    scopes: Vec<AllowScope>,
    since: Instant,
    /// A yes for it is on its way to the harness.
    answering: bool,
}

/// A line that an answer put on the list.
pub struct Added(ApprovalId, Option<i64>);

impl Store {
    /// Whether the user has allowed `call` for this thread. In plan mode nothing runs by itself.
    pub fn allows(&self, thread: &ThreadId, call: Option<&Call>) -> bool {
        let Some(call) = call else { return false };
        let found = || -> Result<bool, ProtoError> {
            let t = self.ctx(thread)?.thread;
            if t.permission_mode == PermissionMode::Plan {
                return Ok(false);
            }
            let sql = "SELECT 1 FROM allowed WHERE key = ?1 AND ((scope = 0 AND of = ?2)
                       OR (scope = 1 AND of = ?3) OR (scope = 2 AND ?4))";
            let its = params![call.key, t.id.0, t.project_id.0, call.everywhere];
            let line = self.db().query_row(sql, its, |_| Ok(())).optional();
            Ok(line.map_err(internal)?.is_some())
        };
        found().unwrap_or_else(|e| {
            eprintln!("the allow list: {}", e.message);
            false
        })
    }

    /// The user is about to be asked about `call`, with `card`: say there what "always" can be, and
    /// know it when the answer comes.
    pub fn offer(
        &mut self,
        thread: &ThreadId,
        approval: &ApprovalId,
        call: Option<Call>,
        card: &mut Value,
    ) {
        clean(card);
        let (Some(call), Some(fields)) = (call, card.as_object_mut()) else {
            return;
        };
        let mut scopes = vec![AllowScope::Thread];
        // "No project" is none: its threads have nothing to do with each other.
        let loose = self.ctx(thread).and_then(|c| self.no_project(&c.thread));
        if loose.is_ok_and(|loose| !loose) {
            scopes.push(AllowScope::Project);
        }
        if call.everywhere {
            scopes.push(AllowScope::Everywhere);
        }
        let words: Vec<_> = scopes.iter().map(|s| scope_word(*s)).collect();
        fields.insert(ALWAYS.to_owned(), json!(call.covers()));
        fields.insert(OFFERS.to_owned(), json!(words.join(", ")));
        // It would be cut, and the user not see all of it.
        if card.to_string().len() > crate::acp_adapter::APPROVAL_JSON_MAX {
            return clean(card);
        }
        // Those that ended without an answer.
        let mut open = std::mem::take(&mut self.open_calls);
        open.retain(|o| o.since.elapsed().as_secs() < 60 || self.waits(&o.approval));
        open.push(Open {
            approval: approval.clone(),
            thread: thread.clone(),
            call,
            scopes,
            since: Instant::now(),
            answering: false,
        });
        self.open_calls = open;
    }

    fn waits(&self, approval: &ApprovalId) -> bool {
        let sql = "SELECT 1 FROM approvals WHERE approval_id = ?1";
        let found = self.db().query_row(sql, [&approval.0], |_| Ok(()));
        found.optional().is_ok_and(|f| f.is_some())
    }

    /// Whether "always" to this approval is the list's: its harness then hears "once".
    pub fn lasting(&self, approval: &ApprovalId) -> bool {
        self.open_calls.iter().any(|o| o.approval == *approval)
    }

    /// Put what `approval` asks for on the list. Before the harness has the answer: it may ask the
    /// same again at once.
    pub fn add_allowed(
        &mut self,
        approval: &ApprovalId,
        scope: AllowScope,
    ) -> Result<Added, ProtoError> {
        let open = self.open_calls.iter().find(|o| o.approval == *approval);
        let Some(open) = open.filter(|_| self.waits(approval)) else {
            return Err(bad("no such pending approval"));
        };
        let Open { thread, call, .. } = open;
        if !open.scopes.contains(&scope) {
            return Err(bad("this cannot be allowed for that long; allow it once"));
        }
        if open.answering {
            return Err(bad("another device is answering this"));
        }
        self.room_for(1)?;
        let of = match scope {
            AllowScope::Thread => thread.0.clone(),
            AllowScope::Project => self.ctx(thread)?.thread.project_id.0,
            AllowScope::Everywhere => String::new(),
        };
        let sql = "INSERT OR IGNORE INTO allowed(scope, of, key, kind, text, folder, by, at)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
        let its = params![
            scope as i64,
            of,
            call.key,
            call.kind,
            call.text,
            call.folder,
            call.by,
            now_ms()
        ];
        let new = self.db().execute(sql, its).map_err(internal)? > 0;
        let id = new.then(|| self.db().last_insert_rowid());
        if new {
            self.kept(EphemeralEvent::AllowedChanged);
        }
        let mut open = self.open_calls.iter_mut();
        if let Some(open) = open.find(|o| o.approval == *approval) {
            open.answering = true;
        }
        Ok(Added(approval.clone(), id))
    }

    /// Whether the list can take so many more.
    pub fn room_for(&self, lines: usize) -> Result<(), ProtoError> {
        let count = "SELECT COUNT(*) FROM allowed";
        let count: i64 = (self.db().query_row(count, [], |r| r.get(0))).map_err(internal)?;
        match count + lines as i64 > LINES_MAX {
            true => Err(bad(
                "the list of what is allowed is full; take lines off it in Settings > Allowed",
            )),
            false => Ok(()),
        }
    }

    /// The answer that added it did not arrive, or another one was first.
    pub fn undo_allowed(&mut self, added: &Added) {
        let mut open = self.open_calls.iter_mut();
        if let Some(open) = open.find(|o| o.approval == added.0) {
            open.answering = false;
        }
        if let Some(id) = added.1
            && let Err(e) = self.take_back(id)
        {
            eprintln!("the allow list: {}", e.message);
        }
    }

    /// The approval has its answer.
    pub fn answered(&mut self, approval: &ApprovalId) {
        self.open_calls.retain(|o| o.approval != *approval);
    }

    pub fn take_back(&mut self, id: i64) -> Result<(), ProtoError> {
        let gone = self.db().execute("DELETE FROM allowed WHERE id = ?1", [id]);
        if gone.map_err(internal)? > 0 {
            self.right_gone();
            self.kept(EphemeralEvent::AllowedChanged);
        }
        Ok(())
    }

    /// The user has removed this tool server of Bunshn's own, and with it what it may do.
    pub fn server_gone(&self, server: &str) {
        let sql = "DELETE FROM allowed WHERE kind = 'tool' AND json_extract(key, '$[1]') = 'Bunshn'
                   AND json_extract(key, '$[2]') = ?1";
        match self.db().execute(sql, [server]) {
            Ok(0) => {}
            Ok(_) => self.kept(EphemeralEvent::AllowedChanged),
            Err(e) => eprintln!("the allow list: {e}"),
        }
    }

    pub fn allowed_lines(&self) -> Result<Vec<AllowedLine>, ProtoError> {
        let sql = "SELECT id, scope, of, kind, text, folder, by, at FROM allowed ORDER BY id";
        let mut stmt = self.db().prepare(sql).map_err(internal)?;
        let rows = stmt.query_map([], |r| {
            let (scope, of): (i64, String) = (r.get(1)?, r.get(2)?);
            let scope = match scope {
                0 => AllowScope::Thread,
                1 => AllowScope::Project,
                _ => AllowScope::Everywhere,
            };
            Ok(AllowedLine {
                id: r.get(0)?,
                scope,
                thread_id: (scope == AllowScope::Thread).then(|| ThreadId(of.clone())),
                project_id: (scope == AllowScope::Project).then_some(ProjectId(of)),
                kind: r.get(3)?,
                text: r.get(4)?,
                folder: r.get(5)?,
                by: r.get(6)?,
                added_at: r.get(7)?,
            })
        });
        let rows = rows.map_err(internal)?.collect::<rusqlite::Result<_>>();
        rows.map_err(internal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::temp_dir;

    #[test]
    fn what_looks_the_same_and_is_not_has_another_key() {
        let dir = temp_dir("allowed");
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let none = json!({});
        let call = |who, tool, command, rest: &Value, at: &Path| {
            Call::command(who, tool, command, rest, at).map(|c| c.key)
        };
        let first = call("Claude Code", "Bash", "cargo test -p shop", &none, &a);
        assert!(first.is_some());
        // The same one, said in another way.
        let quiet = json!({"run_in_background": false, "x": null});
        let again = a.join("..").join("a");
        let same = call("Claude Code", "Bash", "cargo test -p shop", &quiet, &again);
        assert_eq!(first, same);
        let out = json!({"dangerouslyDisableSandbox": true});
        for other in [
            call("Claude Code", "Bash", "cargo test -p \"shop\"", &none, &a),
            call("Claude Code", "Bash", "cargo  test -p shop", &none, &a),
            call("Claude Code", "Bash", "cargo test -p shop ", &none, &a),
            call("Claude Code", "Bash", "Cargo test -p shop", &none, &a),
            call("Claude Code", "Bash", "cargo test -p shop", &out, &a),
            call("Claude Code", "Bash", "cargo test -p shop", &none, &b),
            call("Claude Code", "PowerShell", "cargo test -p shop", &none, &a),
            call("Codex", "Bash", "cargo test -p shop", &none, &a),
        ] {
            assert!(other.is_some() && other != first, "{other:?}");
        }
        // Not seen as it is, or the folder is not known for sure.
        let long = "x".repeat(COMMAND_MAX + 1);
        for (command, at) in [
            ("", &*a),
            ("ls \u{202e}x", &a),
            ("ls \u{200b}", &a),
            (&long, &a),
            ("ls", Path::new("a")),
            ("ls", &dir.join("gone")),
        ] {
            assert_eq!(call("Codex", "shell", command, &none, at), None);
        }
    }

    #[test]
    fn a_link_that_is_pointed_elsewhere_is_another_folder() {
        let dir = temp_dir("allowed");
        for d in ["a", "b"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let link = dir.join("link");
        let at = |to: &str| {
            #[cfg(unix)]
            let made = std::os::unix::fs::symlink(dir.join(to), &link);
            #[cfg(windows)]
            let made = std::os::windows::fs::symlink_dir(dir.join(to), &link);
            made.ok()?;
            let call = Call::command("Codex", "shell", "make", &Value::Null, &link);
            #[cfg(unix)]
            std::fs::remove_file(&link).unwrap();
            #[cfg(windows)]
            std::fs::remove_dir(&link).unwrap();
            call
        };
        // Windows lets not every account make links.
        let (Some(a), Some(b)) = (at("a"), at("b")) else {
            return;
        };
        assert_ne!(a.key, b.key);
    }

    #[test]
    fn what_a_project_can_change_is_not_for_everywhere() {
        let dir = temp_dir("allowed");
        let wide = |c: &str, rest| {
            let call = Call::command("Codex", "shell", c, &rest, &dir);
            call.expect("a command").everywhere
        };
        assert!(wide("ls -la src", json!({})));
        for c in [
            "git status",
            "cargo test",
            "./x",
            "ls; x",
            "ls $(x)",
            "npm test",
            "rg --pre x y",
        ] {
            assert!(!wide(c, json!({})), "{c}");
        }
        assert!(!wide("ls", json!({"env": "PATH=."})));
        // Two projects can each have a server by this name.
        let tool = |is| Call::tool("Claude Code", "linear", "get", is, false).unwrap();
        assert!(!tool(None).everywhere);
        let (one, two) = (json!("npx a"), json!("npx b"));
        assert!(tool(Some(&one)).everywhere);
        assert_ne!(tool(Some(&one)).key, tool(Some(&two)).key);
        // One that starts in the folder of the thread is what is there.
        let there = Call::tool("Bunshn", "x", "get", Some(&one), true).unwrap();
        assert!(!there.everywhere && there.covers().contains("files"));
    }
}
