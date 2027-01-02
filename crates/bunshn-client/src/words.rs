//! What an agent did, asked and answered, in words: the same in every Bunshn app.

use std::cell::RefCell;

use bunshn_protocol::{
    AllowScope, Run, ShownPlace, Thread, ThreadId, ThreadOrigin, TurnId, Workspace,
};
use serde_json::{Map, Value};

/// Beside an answer in a report that begins with `PASSED_ON`: it is not the user's own.
pub const NOT_CONFIRMED: &str = "Passed on by the main agent, not confirmed by you";

/// `38s` under a minute, then `2m 5s`.
pub fn fmt_secs(s: i64) -> String {
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

/// `950`, `18.9k`, `1.2M`; whole numbers drop the `.0` (`200k`, `1M`).
pub fn tokens(n: u64) -> String {
    let short = |v: f64, unit: &str| {
        let s = format!("{v:.1}");
        format!("{}{unit}", s.strip_suffix(".0").unwrap_or(&s))
    };
    if n >= 1_000_000 {
        short(n as f64 / 1e6, "M")
    } else if n >= 1000 {
        short(n as f64 / 1000.0, "k")
    } else {
        n.to_string()
    }
}

pub fn cost(usd: f64) -> String {
    if usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

/// A command line as the user types it: words, with quotes around those that have spaces.
pub fn command_words(line: &str) -> Vec<String> {
    let (mut out, mut word, mut quote) = (Vec::new(), None::<String>, None);
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => out.extend(word.take()),
            None => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

/// The line that `command_words` splits into these words.
pub fn command_line(words: &[String]) -> String {
    let one = |w: &String| {
        let odd = |c: char| c.is_whitespace() || matches!(c, '"' | '\'');
        match w {
            w if !w.is_empty() && !w.contains(odd) => w.clone(),
            // A quote ends only with its own kind.
            w => w
                .split('"')
                .map(|part| format!("\"{part}\""))
                .collect::<Vec<_>>()
                .join("'\"'"),
        }
    };
    words.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// Replace the project path with nothing (or `.`) so rows show project-relative paths. Not for a
/// command the user is asked to allow.
pub fn shorten(text: &str, root: &str) -> String {
    let root = root.trim_end_matches(['/', '\\']);
    if root.is_empty() {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    // Agents spell the project path with either separator (Grok uses backslashes on Windows
    // even when the project was added with forward slashes).
    let fwd = root.replace('\\', "/");
    let back = root.replace('/', "\\");
    let mut forms = vec![root.to_owned()];
    for f in [fwd, back] {
        if !forms.contains(&f) {
            forms.push(f);
        }
    }
    for form in forms {
        for sep in ['/', '\\'] {
            out = replace_ci(&out, &format!("{form}{sep}"), "");
        }
        out = replace_ci(&out, &form, ".");
    }
    out
}

/// `shorten`, then drop a leading `cd "<project>" && ` that only restates the working directory.
pub fn shorten_cmd(cmd: &str, root: &str) -> String {
    let s = shorten(cmd, root);
    for pre in ["cd \".\" && ", "cd . && ", "cd '.' && "] {
        if let Some(rest) = s.strip_prefix(pre) {
            return rest.to_owned();
        }
    }
    s
}

/// ASCII case-insensitive replace of the path `from` (lowercasing ASCII keeps byte offsets), only
/// where it is a whole path or the start of one: `/app` is not in `/var/app` or `/app-old`.
fn replace_ci(text: &str, from: &str, to: &str) -> String {
    let (lt, lf) = (text.to_ascii_lowercase(), from.to_ascii_lowercase());
    let goes_on = |c: char| c.is_alphanumeric() || "/\\._-~".contains(c);
    let mut out = String::new();
    let mut at = 0;
    while let Some(p) = lt[at..].find(&lf) {
        let (start, end) = (at + p, at + p + from.len());
        let whole = !text[..start].ends_with(goes_on)
            && (from.ends_with(['/', '\\']) || !text[end..].starts_with(goes_on));
        out.push_str(&text[at..start]);
        out.push_str(if whole { to } else { &text[start..end] });
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// A tool call in words: "Ran cargo test".
#[derive(Debug, Clone)]
pub struct Described {
    pub icon: &'static str,
    pub verb: &'static str,
    /// Past or present participle for a running call.
    pub verb_run: &'static str,
    pub target: String,
    /// Text between target and `extra` (grep's path).
    pub scope: Option<String>,
    pub added: usize,
    pub removed: usize,
}

/// The verb of a step that has ended: a refused start did not happen.
pub fn ended_verb(verb: &'static str, ok: bool) -> &'static str {
    match verb {
        "Started sub-thread" if !ok => "Sub-thread refused",
        _ => verb,
    }
}

/// What goes with the thread `id` of `threads` when it is deleted, for the user to read before
/// they say yes. A sub-thread leaves the scratchpad to the others, and any thread the worktree or
/// folder that others still work in.
pub fn deleted_with(threads: &[Thread], id: &ThreadId) -> String {
    let mut gone = vec![id];
    let mut i = 0;
    while i < gone.len() {
        let below = threads
            .iter()
            .filter(|t| t.parent_id.as_ref() == Some(gone[i]));
        let below: Vec<_> = below.map(|t| &t.id).collect();
        gone.extend(below);
        i += 1;
    }
    let (its, others): (Vec<_>, Vec<_>) = threads.iter().partition(|t| gone.contains(&&t.id));
    let goes = |t: &&&Thread| !others.iter().any(|o| o.workspace == t.workspace);
    let going = |kind: fn(&Workspace) -> bool| its.iter().filter(goes).any(|t| kind(&t.workspace));
    let top = its.iter().any(|t| t.id == *id && t.parent_id.is_none());
    let more = format!(
        "{}{}",
        if going(|w| matches!(w, Workspace::Folder { .. })) {
            "files, "
        } else {
            ""
        },
        if top { "scratchpad, " } else { "" }
    );
    // A fork can have a row of its own in the list: it is named.
    let fork = |t: &&&Thread| t.id != *id && t.origin == Some(ThreadOrigin::Fork);
    let forks = its.iter().filter(fork).count();
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let who = match (gone.len() - 1 - forks, forks) {
        (0, 0) => None,
        (subs, 0) => Some(format!("It and its {}", count(subs, "sub-thread"))),
        (0, forks) => Some(format!("It and its {}", count(forks, "fork"))),
        (subs, forks) => Some(format!(
            "It, its {} and its {}",
            count(subs, "sub-thread"),
            count(forks, "fork")
        )),
    };
    let what = match who {
        None => format!("Its conversation, {more}checkpoints and history are deleted"),
        Some(who) => {
            format!("{who} are deleted with their conversations, {more}checkpoints and history")
        }
    };
    let tree = if going(|w| matches!(w, Workspace::Worktree { .. })) {
        ", and its worktree and branch are removed"
    } else {
        ""
    };
    let kept = if its
        .iter()
        .all(|t| matches!(t.workspace, Workspace::Folder { .. }))
    {
        ""
    } else {
        " Files in the project folder are untouched."
    };
    format!("{what}{tree}. This cannot be undone.{kept}")
}

/// The first of `keys` that `v` has as a text.
pub fn field<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str))
}

/// The fields that can hold the command of the tool `name`, the one that is run first: for
/// Antigravity's `run_command` that is `CommandLine`, whatever else the call says.
pub fn command_keys(name: &str) -> [&'static str; 3] {
    if name.eq_ignore_ascii_case("run_command") {
        ["CommandLine", "command", "cmd"]
    } else {
        ["command", "cmd", "CommandLine"]
    }
}

/// A call to one of Bunshn's agent tools, in words.
pub struct BunshnCall {
    pub glyph: &'static str,
    /// The approval question.
    pub ask: &'static str,
    pub verb: &'static str,
    pub verb_run: &'static str,
    pub target: String,
    /// All else the tool is given, each value with its name.
    pub fields: Vec<(String, String)>,
}

/// One of Bunshn's own tools without its harness's prefix: `mcp__bunshn__x` (Claude),
/// `mcp_bunshn_x` (Antigravity), `bunshn__x` (Grok and approvals), `bunshn_x` (OpenCode),
/// `bunshn.x` (Codex).
pub fn own_tool(name: &str) -> Option<&str> {
    [
        "mcp__bunshn__",
        "mcp_bunshn_",
        "bunshn__",
        "bunshn_",
        "bunshn.",
    ]
    .iter()
    .find_map(|p| name.strip_prefix(p))
}

/// The Bunshn tool a harness tool call is: [`own_tool`], or OpenCode's code-mode `execute`
/// running `tools.bunshn.x(..)`.
fn bunshn_tool(name: &str, v: &Value) -> Option<String> {
    if let Some(b) = own_tool(name) {
        return Some(b.to_owned());
    }
    let code = field(v, &["code"]).filter(|_| name == "execute")?;
    let rest = &code[code.find("tools.bunshn.")? + "tools.bunshn.".len()..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| rest[..end].to_owned())
}

/// A number among a tool's arguments; some models write it as text.
fn number_arg(v: &Value, key: &str) -> Option<i64> {
    let n = &v[key];
    n.as_i64().or_else(|| n.as_str()?.trim().parse().ok())
}

/// The scratchpad page a step is about, and whether the step writes on it. A new page's number
/// is only in what the tool returned.
pub fn scratch_page(name: &str, input_json: &str, output: Option<&str>) -> Option<(i64, bool)> {
    let tool = own_tool(name)?.strip_prefix("scratchpad_")?;
    let given = serde_json::from_str(input_json).ok();
    let made = || {
        let (_, rest) = output?.split_once("page")?;
        let rest = rest.trim_start_matches(|c: char| !c.is_ascii_digit());
        let end = rest.find(|c: char| !c.is_ascii_digit());
        rest[..end.unwrap_or(rest.len())].parse().ok()
    };
    let page = given.as_ref().and_then(|v| number_arg(v, "page"));
    match tool {
        "read" => Some((page?, false)),
        _ => Some((page.or_else(made)?, true)),
    }
}

/// The one of the thread's `runs` that a step is about, and whether the step began it. The number
/// of a new one is in what the tool returned; until then its text tells.
pub fn step_run<'a>(
    name: &str,
    input_json: &str,
    output: Option<&str>,
    runs: &'a [Run],
) -> Option<(&'a Run, bool)> {
    let tool = own_tool(name).filter(|_| !runs.is_empty())?;
    let given = || serde_json::from_str::<Value>(input_json).ok();
    let by_id = |id: u64| runs.iter().find(|r| r.id == id);
    match (tool, output) {
        ("run_command", Some(out)) => {
            let (_, rest) = out.split_once("Command ")?;
            let id = rest.split(' ').next()?.parse().ok()?;
            Some((by_id(id)?, true))
        }
        ("run_command", None) => {
            let v = given()?;
            let command = field(&v, &["command"])?;
            let mut going = runs.iter().filter(|r| r.ended_at.is_none());
            Some((going.find(|r| r.command == command)?, true))
        }
        ("read_command" | "stop_command", _) => {
            let id = number_arg(&given()?, "id")?.try_into().ok()?;
            Some((by_id(id)?, false))
        }
        _ => None,
    }
}

/// The place a step shows the user, in the workspace at `root`. Changes are those of `turn`, the
/// one the step is in.
pub fn shown_place(
    name: &str,
    input_json: &str,
    root: &str,
    turn: Option<&TurnId>,
) -> Option<ShownPlace> {
    own_tool(name).filter(|tool| *tool == "show")?;
    let v: Value = serde_json::from_str(input_json).ok()?;
    let path = field(&v, &["file"]).map(|f| {
        let path = shorten(f, root).replace('\\', "/");
        path.trim_start_matches("./").to_owned()
    });
    let page = number_arg(&v, "page");
    if let (None, None, Some(run)) = (&path, page, number_arg(&v, "command")) {
        return Some(ShownPlace::Run(run.try_into().ok()?));
    }
    if v["diff"].as_bool() == Some(true) {
        let turn_id = turn?.clone();
        return Some(ShownPlace::Diff { turn_id, path });
    }
    if let Some(page) = page {
        return Some(ShownPlace::Page(page));
    }
    let line = number_arg(&v, "line").and_then(|n| u32::try_from(n).ok());
    Some(ShownPlace::File {
        path: path?,
        line: line.filter(|n| *n > 0),
    })
}

/// Beside a document that an agent still writes.
pub const BEING_WRITTEN: &str = "Being written";

/// The file or page that a step shows as a plan which the agent now begins to write
/// (`show` with `writing`), in the workspace at `root`. It is being written until the turn ends
/// (`asks::turn_goes_on`).
pub fn written_place(name: &str, input_json: &str, root: &str) -> Option<ShownPlace> {
    own_tool(name).filter(|tool| *tool == "show")?;
    let v: Value = serde_json::from_str(input_json).ok()?;
    // Some models write it as text.
    let writing = v["writing"].as_bool() == Some(true) || v["writing"].as_str() == Some("true");
    match shown_place(name, input_json, root, None).filter(|_| writing)? {
        ShownPlace::File { path, .. } => Some(ShownPlace::File { path, line: None }),
        page @ ShownPlace::Page(_) => Some(page),
        _ => None,
    }
}

/// Describe a Bunshn tool call; `thread` names a thread id (its title when known).
pub fn bunshn_call(name: &str, v: &Value, thread: &dyn Fn(&str) -> String) -> Option<BunshnCall> {
    let tool = bunshn_tool(name, v)?;
    // The arguments said in words below; the others follow under their own names.
    let said = RefCell::new(Vec::new());
    let s = |k: &'static str| match field(v, &[k]) {
        Some(t) => {
            said.borrow_mut().push(k);
            t.to_owned()
        }
        None => String::new(),
    };
    let flag = |k: &'static str| {
        let on = v[k].as_bool();
        said.borrow_mut().extend(on.map(|_| k));
        on
    };
    let th = || {
        Some(s("thread_id"))
            .filter(|id| !id.is_empty())
            .map(|id| thread(&id))
    };
    let numbered = |what: &str, k: &'static str| {
        let Some(n) = number_arg(v, k) else {
            return String::new();
        };
        said.borrow_mut().push(k);
        format!("{what} {n}")
    };
    let first_line = |t: String| t.lines().next().unwrap_or_default().to_owned();
    let mut fields: Vec<(String, String)> = Vec::new();
    let (glyph, ask, verb, verb_run, target) = match tool.as_str() {
        "list_threads" => (
            "list-tree",
            "List threads?",
            "Listed threads",
            "Listing threads",
            String::new(),
        ),
        "find_skill" => {
            let query = match s("query") {
                q if q.trim().is_empty() => "all names".to_owned(),
                q => quoted(&q),
            };
            let starts = "Your installed harnesses, in this folder, to ask each one";
            fields.push(("Starts".into(), starts.into()));
            (
                "search",
                "Look for a skill?",
                "Looked for skill",
                "Looking for skill",
                query,
            )
        }
        "read_thread" => {
            let target = match (th(), number_arg(v, "message")) {
                (Some(thread), _) => thread,
                (None, Some(_)) => "an earlier message".to_owned(),
                (None, None) => "earlier messages".to_owned(),
            };
            ("book-open", "Read a thread?", "Read", "Reading", target)
        }
        "search_threads" => {
            let query = quoted(&s("query"));
            (
                "search",
                "Search threads?",
                "Searched",
                "Searching",
                format!("threads for {query}"),
            )
        }
        "read_changes" => {
            let of = th().unwrap_or_else(|| "this thread".to_owned());
            let target = match s("file") {
                file if file.is_empty() => format!("changes of {of}"),
                file => format!("changes of {of} in {file}"),
            };
            ("file-diff", "Read changes?", "Read", "Reading", target)
        }
        "get_attachment" => {
            let target = match (s("file"), th()) {
                (file, Some(of)) => format!("{file} of {of}"),
                (file, None) => file,
            };
            (
                "paperclip",
                "Get an attached file?",
                "Got",
                "Getting",
                target,
            )
        }
        "archive_thread" if flag("archived") == Some(false) => (
            "archive",
            "Restore a thread?",
            "Restored",
            "Restoring",
            th().unwrap_or_default(),
        ),
        "archive_thread" => (
            "archive",
            "Archive a thread?",
            "Archived",
            "Archiving",
            th().unwrap_or_default(),
        ),
        "settle_thread" if flag("settled") == Some(false) => (
            "circle-check",
            "Reopen a thread?",
            "Reopened",
            "Reopening",
            th().unwrap_or_else(|| "this thread".to_owned()),
        ),
        "settle_thread" => (
            "circle-check",
            "Settle a thread?",
            "Settled",
            "Settling",
            th().unwrap_or_else(|| "this thread".to_owned()),
        ),
        "spawn_thread" => {
            fields.push(("Prompt".into(), s("prompt")));
            for (label, key) in [
                ("Harness", "harness"),
                ("Model", "model"),
                ("Permissions", "permission_mode"),
                ("Access", "access"),
            ] {
                let mut value = s(key);
                if key == "permission_mode" && field(v, &["harness"]) == Some("antigravity") {
                    // It does not ask about them in Default either.
                    match value.as_str() {
                        "default" => value.push_str(", but edits files without asking"),
                        "" => value
                            .push_str("as its parent; edits files without asking, except in plan"),
                        _ => {}
                    }
                }
                fields.push((label.into(), value));
            }
            if flag("worktree") == Some(true) {
                fields.push(("Worktree".into(), "its own".to_owned()));
            }
            let title = s("title");
            (
                "split",
                "Start a sub-thread?",
                "Started sub-thread",
                "Starting sub-thread",
                if title.is_empty() {
                    first_line(s("prompt"))
                } else {
                    title
                },
            )
        }
        "send_message" => {
            fields.push(("Message".into(), s("text")));
            (
                "send",
                "Message a thread?",
                "Messaged",
                "Messaging",
                th().unwrap_or_default(),
            )
        }
        "interrupt_thread" => (
            "square",
            "Stop a thread's turn?",
            "Stopped",
            "Stopping",
            th().unwrap_or_default(),
        ),
        "wait_thread" => (
            "hourglass",
            "Wait on a thread?",
            "Waited on",
            "Waiting on",
            th().unwrap_or_default(),
        ),
        "add_project" => (
            "folder-plus",
            "Add a project?",
            "Added project",
            "Adding project",
            field(v, &["path", "name"]).unwrap_or_default().to_owned(),
        ),
        "update_project" => (
            "settings",
            "Change a project's settings?",
            "Changed settings of",
            "Changing settings of",
            s("project"),
        ),
        LANGUAGE_SERVER => (
            "square-terminal",
            "Run a language server in this project?",
            "Ran a language server",
            "Running a language server",
            String::new(),
        ),
        "remove_project" => (
            "folder-minus",
            "Remove a project, with its threads?",
            "Removed project",
            "Removing project",
            s("project"),
        ),
        "create_automation" => {
            let when = if let Some(m) = v["every_minutes"].as_u64() {
                said.borrow_mut().push("every_minutes");
                format!("Every {m} min")
            } else if !s("daily_at").is_empty() {
                format!("Daily at {}", s("daily_at"))
            } else if !s("when_thread_ends").is_empty() {
                format!("When {} ends a turn", thread(&s("when_thread_ends")))
            } else if !s("when_needs_approval").is_empty() {
                format!("When {} needs approval", thread(&s("when_needs_approval")))
            } else {
                String::new()
            };
            fields.push(("When".into(), when));
            fields.push(("Prompt".into(), s("prompt")));
            (
                "zap",
                "Create an automation?",
                "Created automation",
                "Creating automation",
                s("name"),
            )
        }
        "list_automations" => (
            "zap",
            "List automations?",
            "Listed automations",
            "Listing automations",
            String::new(),
        ),
        "delete_automation" => (
            "trash",
            "Delete an automation?",
            "Deleted automation",
            "Deleting automation",
            s("id"),
        ),
        "scratchpad_read" => (
            "notebook-pen",
            "Read the scratchpad?",
            "Read scratchpad",
            "Reading scratchpad",
            numbered("page", "page"),
        ),
        "scratchpad_write" => {
            let text = s("text");
            let title = match text.as_str() {
                "" => String::new(),
                text => bunshn_protocol::page_title(text),
            };
            fields.push(("Text".into(), text));
            (
                "notebook-pen",
                "Write on the scratchpad?",
                "Wrote on scratchpad",
                "Writing on scratchpad",
                title,
            )
        }
        "scratchpad_edit" => {
            fields.push(("Old text".into(), s("old_text")));
            fields.push(("New text".into(), s("new_text")));
            (
                "notebook-pen",
                "Change the scratchpad?",
                "Changed scratchpad",
                "Changing scratchpad",
                numbered("page", "page"),
            )
        }
        "memory_read" => (
            "notebook-pen",
            "Read the notes?",
            "Read notes",
            "Reading notes",
            match s("query") {
                q if q.is_empty() => numbered("note", "note"),
                q => q,
            },
        ),
        "memory_write" => {
            fields.push(("Text".into(), s("text")));
            (
                "notebook-pen",
                "Save a note?",
                "Wrote note",
                "Writing note",
                match s("title") {
                    t if t.is_empty() => numbered("note", "note"),
                    t => t,
                },
            )
        }
        "widget_list" => (
            "layers",
            "Look at the widgets?",
            "Looked at widgets",
            "Looking at widgets",
            String::new(),
        ),
        "widget_put" => {
            // Some models write the object as text.
            let content = match &v["content"] {
                Value::String(s) => serde_json::from_str(s).unwrap_or_default(),
                other => other.clone(),
            };
            (
                "layers",
                "Put a widget beside the chat?",
                "Put widget",
                "Putting widget",
                match field(&content["title"], &["text"]) {
                    Some(title) => title.to_owned(),
                    None => s("source"),
                },
            )
        }
        "widget_configure" => (
            "layers",
            "Change a widget?",
            "Changed widget",
            "Changing widget",
            s("id"),
        ),
        "widget_remove" => (
            "trash",
            "Remove a widget?",
            "Removed widget",
            "Removing widget",
            s("id"),
        ),
        "layout_read" => (
            "layout-list",
            "Look at the layout?",
            "Looked at the layout",
            "Looking at the layout",
            String::new(),
        ),
        "layout_change" => (
            "layout-list",
            "Change the layout?",
            "Changed the layout",
            "Changing the layout",
            String::new(),
        ),
        "layout_undo" => (
            "layout-list",
            "Undo the change of the layout?",
            "Undid a change of the layout",
            "Undoing a change of the layout",
            String::new(),
        ),
        "memory_delete" => (
            "trash",
            "Delete a note?",
            "Deleted note",
            "Deleting note",
            numbered("note", "note"),
        ),
        "run_command" => ("terminal", "Run command?", "Ran", "Running", s("command")),
        "read_command" if number_arg(v, "id").is_none() => (
            "list-tree",
            "List commands?",
            "Listed commands",
            "Listing commands",
            String::new(),
        ),
        "read_command" if number_arg(v, "wait_seconds").is_some_and(|n| n > 0) => (
            "hourglass",
            "Wait on a command?",
            "Waited on",
            "Waiting on",
            numbered("command", "id"),
        ),
        "read_command" => (
            "book-open",
            "Read a command's output?",
            "Read output of",
            "Reading output of",
            numbered("command", "id"),
        ),
        "list_mcp_servers" => (
            "wrench",
            "List tools?",
            "Listed tools",
            "Listing tools",
            String::new(),
        ),
        "add_mcp_server" => (
            "wrench",
            "Add a tool for all agents?",
            "Added tool",
            "Adding tool",
            s("name"),
        ),
        // What the script of a widget may reach: nothing else that it does is asked about.
        WIDGET_SCRIPT => {
            for (name, field) in [
                ("Fetch from", "fetch"),
                ("Run", "run"),
                ("In the folder", "folder"),
                ("Use the key", "uses"),
                ("The key goes to", "goes_to"),
                ("Watch out", "also"),
                ("It sees", "sees"),
                ("It may already", "already"),
                ("When", "when"),
                ("Later", "later"),
                ("Until", "until"),
            ] {
                fields.push((name.into(), s(field)));
            }
            (
                "layers",
                "Allow the script of a widget to do this?",
                "Gave a script to",
                "Giving a script to",
                s("widget"),
            )
        }
        "set_mcp_server" if flag("on") == Some(false) => (
            "wrench",
            "Switch a tool off for all agents?",
            "Switched off tool",
            "Switching off tool",
            s("name"),
        ),
        "set_mcp_server" if v["keys"].is_array() => (
            "wrench",
            "Give a tool a new key?",
            "Gave a new key to",
            "Giving a new key to",
            s("name"),
        ),
        "set_mcp_server" => (
            "wrench",
            "Start a tool again for all agents?",
            "Started tool",
            "Starting tool",
            s("name"),
        ),
        "remove_mcp_server" => (
            "wrench",
            "Remove a tool, with its keys?",
            "Removed tool",
            "Removing tool",
            s("name"),
        ),
        "stop_command" => (
            "square",
            "Stop a command?",
            "Stopped",
            "Stopping",
            numbered("command", "id"),
        ),
        "show" => {
            let page = numbered("page", "page");
            let target = match (flag("diff"), s("file")) {
                (Some(true), file) if file.is_empty() => "changes".to_owned(),
                (Some(true), file) => format!("changes in {file}"),
                _ if !page.is_empty() => page,
                (_, file) if file.is_empty() => numbered("command", "command"),
                (_, file) => match number_arg(v, "line") {
                    Some(line) => {
                        said.borrow_mut().push("line");
                        format!("{file}:{line}")
                    }
                    None => file,
                },
            };
            ("eye", "Show you a place?", "Showed", "Showing", target)
        }
        SCRIPT => (
            "code",
            "Run a script?",
            "Ran script",
            "Running script",
            s("name"),
        ),
        RUN_SCRIPT => (
            "code",
            "Run a script?",
            "Ran script",
            "Running script",
            s("name"),
        ),
        "tool_search" => (
            "search",
            "Look for a tool?",
            "Looked for tool",
            "Looking for tool",
            quoted(&s("query")),
        ),
        // One of an MCP server that the user shares with every agent.
        _ if tool.contains("__") => (
            "wrench",
            "Use this tool?",
            "Used",
            "Using",
            tool.replacen("__", ": ", 1),
        ),
        _ => (
            "bot",
            "Use a Bunshn tool?",
            "Used Bunshn",
            "Using Bunshn",
            tool.clone(),
        ),
    };
    // OpenCode's code-mode call carries JavaScript, not arguments: show the code.
    fields.push(("Code".into(), s("code")));
    let said = said.into_inner();
    for (k, v) in v.as_object().into_iter().flatten() {
        if !said.contains(&k.as_str()) {
            fields.push((k.replace('_', " "), plain(v)));
        }
    }
    fields.retain(|(_, v)| !v.is_empty());
    Some(BunshnCall {
        glyph,
        ask,
        verb,
        verb_run,
        target,
        fields,
    })
}

fn quoted(s: &str) -> String {
    let s = s.trim();
    let bare = s.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
    let s = bare.filter(|s| !s.contains('"')).unwrap_or(s);
    format!("\u{201c}{s}\u{201d}")
}

/// What a step looked up in threads (`lookup.rs` in the server), from what is kept of its answer.
#[derive(Debug, Default, PartialEq)]
pub struct LookedUp {
    /// Said instead of [`Described::target`].
    pub target: String,
    /// What a search found, after it.
    pub found: String,
    /// What another thread wrote, and went to the agent as information only.
    pub other: Option<Quoted>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Quoted {
    /// Its thread; the first one of a search.
    pub thread: String,
    /// Who wrote each text, and the text. A search and a list of changes have a thread's title
    /// instead.
    pub said: Vec<(String, String)>,
}

/// `None` for any other step, and for one without a (known) answer. `agent` names the agent of a
/// thread.
pub fn looked_up(
    name: &str,
    input_json: &str,
    output: Option<&str>,
    thread: &dyn Fn(&str) -> String,
    agent: &dyn Fn(&str) -> String,
) -> Option<LookedUp> {
    let tool = own_tool(name)?;
    if !matches!(
        tool,
        "read_thread" | "search_threads" | "read_changes" | "get_attachment"
    ) {
        return None;
    }
    let v: Value = serde_json::from_str(input_json).ok()?;
    let text = output?;
    let first = text.lines().next()?;
    let source = text.lines().find_map(|l| l.strip_prefix("source: thread "));
    let what = match source {
        Some(s) => s.split_once("; ")?.1,
        None => first.split_once("; ")?.1,
    };
    let other = source.and_then(|s| {
        let id = s.split(',').next()?.to_owned();
        let mut said = quotes(text, &agent(&id));
        // The row has the title already.
        said.retain(|(_, text)| tool == "search_threads" || !text.is_empty());
        Some(Quoted { thread: id, said })
    });
    let of = other.as_ref().map(|o| thread(&o.thread));
    let (mut target, mut found) = (bunshn_call(name, &v, thread)?.target, String::new());
    match (tool, of) {
        ("search_threads", _) => {
            let (place, n) = first.strip_prefix("searched ")?.split_once("; ")?;
            let n = n.split_once("; ").map_or(n, |(n, _)| n);
            let query = quoted(field(&v, &["query"]).unwrap_or_default());
            (target, found) = (format!("{place} for {query}"), n.to_owned());
        }
        ("read_thread", Some(of)) => target = format!("{what} of {of}"),
        ("read_thread", None) => {
            target = match what.split_once(' ') {
                Some((n, rest)) => format!("{n} earlier {rest}"),
                None => target,
            }
        }
        _ => {}
    }
    Some(LookedUp {
        target,
        found,
        other,
    })
}

/// The texts between the marks of a look-up, by who wrote them.
fn quotes(text: &str, agent: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut end = None;
    for line in text.lines() {
        let Some(close) = &end else {
            let mark = line.strip_prefix("<<<other-thread ");
            end = mark.map(|m| format!("other-thread {m}>>>"));
            continue;
        };
        if line == close {
            end = None;
            continue;
        }
        if let Some(title) = line.strip_prefix("title: ") {
            out.push((quoted(title), String::new()));
            continue;
        }
        let head = line.strip_prefix('[').and_then(|l| l.split_once("] "));
        let who = head.and_then(|(head, said)| {
            let (_, who) = head.split_once(", ")?;
            let who = who.split_once(" of that thread")?.0;
            let who = match who {
                "agent" => agent.to_owned(),
                "user" => "User of that thread".to_owned(),
                "tool" => "Tool".to_owned(),
                _ => "Note".to_owned(),
            };
            Some((who, said.to_owned()))
        });
        match (who, out.last_mut()) {
            (Some(who), _) => out.push(who),
            (None, Some((_, said))) => {
                if !said.is_empty() {
                    said.push('\n');
                }
                said.push_str(line);
            }
            (None, _) => out.push((String::new(), line.to_owned())),
        }
    }
    out
}

/// How many lines `s` has.
pub fn nlines(s: &str) -> usize {
    if s.is_empty() { 0 } else { s.lines().count() }
}

/// The tool Grok's own `use_tool` calls, and its arguments: `{tool_name, tool_input}`, or
/// `{tool, arguments}` in older ones. Not when anything else is there, such as a file to read
/// them from.
pub fn used_tool(v: &Value) -> Option<(&str, &Value)> {
    let o = v.as_object().filter(|o| o.len() == 2)?;
    [("tool_name", "tool_input"), ("tool", "arguments")]
        .iter()
        .find_map(|(tool, args)| Some((o.get(*tool)?.as_str()?, o.get(*args)?)))
}

/// What an approval lets an agent do, for its card. The user says yes to all of it: nothing is
/// cut, shortened or left out, and characters that hide or reorder text are written out.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Permit {
    pub glyph: &'static str,
    pub title: String,
    /// The thread or automation a Bunshn tool acts on.
    pub target: String,
    /// Short values, each after its name.
    pub short: Vec<(String, String)>,
    pub texts: Vec<Text>,
    /// The folder a command runs in, when the harness says.
    pub cwd: Option<String>,
    /// The names of the keys that the user enters on the card (`Request::AllowWithKeys`).
    pub keys: Vec<String>,
}

/// A text to read in full.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    /// Empty when the title says what it is.
    pub name: String,
    pub kind: TextKind,
    /// The lines with their marks: `-` goes out, `+` comes in, `$` starts a command, a space is
    /// none of these.
    pub lines: Vec<(char, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    Prose,
    Code,
    /// What changes in a file; the text's name is its path.
    File,
}

impl Text {
    fn new(name: impl Into<String>, kind: TextKind) -> Self {
        Self {
            name: name.into(),
            kind,
            lines: Vec::new(),
        }
    }

    fn push(&mut self, mark: char, text: &str) {
        self.lines.extend(text.lines().map(|l| (mark, visible(l))));
    }

    /// How many lines have this mark.
    pub fn count(&self, mark: char) -> usize {
        self.lines.iter().filter(|(m, _)| *m == mark).count()
    }
}

impl Permit {
    /// Show a value: after its name, or as a text when it is long.
    fn add(&mut self, name: &str, value: &str) {
        let long = value.contains('\n') || value.len() > 80;
        let kind = match name {
            "Prompt" | "Message" | "prompt" | "description" | "reason" => TextKind::Prose,
            _ => TextKind::Code,
        };
        let shown = visible(&name.replace(['_', '\n'], " "));
        if long || matches!(name, "Prompt" | "Message" | "Code") {
            let mut t = Text::new(shown, kind);
            t.push(' ', value);
            self.texts.push(t);
        } else if !value.is_empty() {
            self.short.push((shown, visible(value)));
        }
    }
}

/// Whether a character does not show, or changes the order others show in.
pub fn hides(c: char) -> bool {
    c.is_control() && c != '\n' && c != '\t'
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{3164}'
            | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// `text` with the characters that do not show, or that change the order others show in, written
/// out.
pub fn visible(text: &str) -> String {
    if !text.contains(hides) {
        return text.to_owned();
    }
    text.chars().fold(String::new(), |mut out, c| {
        if hides(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
        out
    })
}

/// A value as text: a string as it is, a list or an object as JSON.
fn plain(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string_pretty(v).unwrap_or_default(),
        _ => v.to_string(),
    }
}

/// Take the first of `keys` that is a text out of `rest`.
fn take(rest: &mut Map<String, Value>, keys: &[&str]) -> Option<String> {
    let key = keys
        .iter()
        .find(|k| rest.get(**k).is_some_and(Value::is_string))?;
    rest.remove(*key).map(|v| plain(&v))
}

/// The question whether a language server may run, which runs the project's own code. It is asked
/// like that about one of Bunshn's tools.
pub const LANGUAGE_SERVER: &str = "language_server";

/// The question what the script of a widget may reach. Asked like that about one of Bunshn's tools.
pub const WIDGET_SCRIPT: &str = "widget_script";

/// How the tool name of the question about a project's skill or command begins; its name follows.
pub const SKILL_ASK: &str = "the project's /";

/// The tool name of the question whether Claude may load a project's own settings. An app that does
/// not know it takes it for a skill's, which has the same answers; no skill has a space in its name.
pub const PROJECT_ASK: &str = "the project's /.claude settings";

/// What [`PROJECT_ASK`] can be answered with: allow always, allow once and deny.
pub const PROJECT_ANSWERS: [&str; 3] = ["Trust", "Load once", "Go on without"];

/// On the card of a [`PROJECT_ASK`] that can only be answered with "Go on without", with why.
pub const CANNOT_LOAD: &str = "cannot_load";

/// Whether [`PROJECT_ASK`] can be answered with "Load once".
pub fn may_load(input_json: &str) -> bool {
    !input_json.contains(r#""cannot_load":"#)
}

/// Whether "Always allow" can be the answer to an approval. `own`: the server runs on this
/// computer; it takes trust in a skill that stays only from there.
pub fn may_always(name: &str, input_json: &str, own: bool) -> bool {
    match name.starts_with(SKILL_ASK) {
        true => own && input_json.contains(r#""always_allow":"#),
        // The server takes this one only from there.
        false if own_tool(name) == Some(LANGUAGE_SERVER) => own,
        // Its rights last already, and are for this script only.
        false if own_tool(name) == Some(WIDGET_SCRIPT) => false,
        // Claude starts one by itself, and each plan is another: each is asked about.
        false => name != "Skill" && name != "ExitPlanMode",
    }
}

/// What the yes to an approval is called: one to the script of a widget lasts.
pub fn allow_word(name: &str) -> &'static str {
    match own_tool(name) == Some(WIDGET_SCRIPT) {
        true => "Allow",
        false => "Allow once",
    }
}

/// Under the fields for the keys that an approval asks for.
pub fn keys_note(name: &str) -> &'static str {
    match own_tool(name) == Some(WIDGET_SCRIPT) {
        true => "Neither the agent nor the script sees it.",
        false => "Goes to this tool. The agent does not see it.",
    }
}

/// On a card whose yes can last: for what, as [`scope_word`]s. An older app shows it as it stands.
pub const OFFERS: &str = "newer_apps_offer";
/// What "always" covers, on a card that offers it.
pub const ALWAYS: &str = "always_allow";
/// The field of a card that says from which script the question comes. Only the server sets it.
pub const FROM_SCRIPT: &str = "from_script";
/// The tool call that stands for a whole script of an agent; each call in it follows as its own.
pub const SCRIPT: &str = "script";
/// The tool with which an agent starts a script. What it did is on the line of the script.
pub const RUN_SCRIPT: &str = "run_script";
/// How the number of a script's call begins. Those of the calls in it go on with "/1", "/2" ...
pub const SCRIPT_CALL: &str = "bunshn-script-";

/// The script that the call `call` is, or is a part of, and whether it is a part.
pub fn script_of(call: &str) -> Option<(&str, bool)> {
    let script = call.starts_with(SCRIPT_CALL).then_some(call)?;
    Some(match script.split_once('/') {
        Some((script, _)) => (script, true),
        None => (script, false),
    })
}

pub fn scope_word(scope: AllowScope) -> &'static str {
    match scope {
        AllowScope::Thread => "this thread",
        AllowScope::Project => "this project",
        AllowScope::Everywhere => "everywhere",
    }
}

/// What `Request::AllowFor` can answer this approval with. None: only the plain "Always allow", if
/// that.
pub fn offers(input_json: &str) -> Vec<AllowScope> {
    let card: Value = serde_json::from_str(input_json).unwrap_or(Value::Null);
    let said = card[OFFERS].as_str().unwrap_or_default();
    let all = [
        AllowScope::Thread,
        AllowScope::Project,
        AllowScope::Everywhere,
    ];
    let named = |s: &AllowScope| said.split(", ").any(|w| w == scope_word(*s));
    all.into_iter().filter(named).collect()
}

/// What the approval of a tool call allows. `thread` names a thread id.
pub fn permit(
    name: &str,
    summary: &str,
    input_json: &str,
    thread: &dyn Fn(&str) -> String,
) -> Permit {
    let v: Value = serde_json::from_str(input_json).unwrap_or(Value::Null);
    let mut v = v;
    let from = (v.as_object_mut()).and_then(|o| take(o, &[FROM_SCRIPT]));
    // What is shown is taken out of it, and what is left at the end is shown under its own name.
    let mut rest = match &v {
        Value::Object(o) => o.clone(),
        Value::Null => Map::new(),
        _ => Map::from_iter([("input".to_owned(), v.clone())]),
    };
    // Its buttons say it.
    rest.remove(OFFERS);
    let mut p = Permit {
        glyph: "wrench",
        title: format!("Use {}?", visible(name)),
        ..Permit::default()
    };
    p.add("From", &from.unwrap_or_default());
    // A command is one, whichever tool runs it.
    let own = own_tool(name).filter(|tool| *tool != "run_command");
    let tool = name.to_ascii_lowercase();
    match own_tool(&tool).unwrap_or(&tool) {
        _ if own.is_some() => {
            if matches!(
                own,
                Some("add_mcp_server" | "set_mcp_server" | WIDGET_SCRIPT)
            ) {
                let keys = v["keys"].as_array().into_iter().flatten();
                p.keys = keys.filter_map(|k| k.as_str().map(visible)).collect();
            }
            if let Some(c) = bunshn_call(name, &v, thread) {
                (p.glyph, p.title, p.target) = (c.glyph, c.ask.to_owned(), visible(&c.target));
                let more = |(name, _): &(String, String)| p.keys.is_empty() || name != "keys";
                for (name, value) in c.fields.into_iter().filter(more).collect::<Vec<_>>() {
                    p.add(&name, &value);
                }
                rest.retain(|_, _| !v.is_object());
            }
        }
        "edit" | "multiedit" | "write" | "write_file" | "edit_file" | "notebookedit" | "patch"
        | "apply_patch" => {
            p.glyph = "file-pen";
            p.texts = changes(&mut rest, summary);
            // The lines alone would read as if they were added to what is there.
            let whole = v["edit_mode"].is_null() || v["edit_mode"] == "replace";
            let none = p.texts.iter().all(|t| t.lines.is_empty());
            let content = v.get("content").or_else(|| v.get("Content"));
            p.title = match p.texts.len() {
                0 | 1 if none && content.is_some_and(|c| c == "") => {
                    "Make this file empty?".to_owned()
                }
                0 | 1 if content.is_some_and(Value::is_string) => {
                    "Replace the whole file?".to_owned()
                }
                0 | 1 if none && whole && v["new_source"] == "" => {
                    "Make this cell empty?".to_owned()
                }
                0 | 1 => "Edit file?".to_owned(),
                n => format!("Edit {n} files?"),
            };
            rest.retain(|_, v| *v != false);
        }
        "exitplanmode" => {
            (p.glyph, p.title) = ("list-checks", "Go ahead with this plan?".to_owned());
            let mut plan = Text::new("", TextKind::Prose);
            plan.push(' ', &take(&mut rest, &["plan"]).unwrap_or_default());
            p.texts.push(plan);
        }
        "bash" | "shell" | "execute" | "run" | "powershell" | "run_command" => {
            let command = take(&mut rest, &command_keys(name));
            let what = if rest.contains_key("code") {
                "code"
            } else {
                "command"
            };
            (p.glyph, p.title) = ("terminal", format!("Run {what}?"));
            let mut t = Text::new("", TextKind::Code);
            t.push(' ', &command.unwrap_or_default());
            if let Some((mark, _)) = t.lines.first_mut() {
                *mark = '$';
            }
            p.texts.push(t);
            p.cwd = take(&mut rest, &["cwd", "workdir"]).map(|d| visible(&d));
            // A time limit or UI summary allows nothing more.
            rest.retain(|k, v| {
                *v != false
                    && !matches!(
                        k.as_str(),
                        "timeout"
                            | "timeout_ms"
                            | "WaitMsBeforeAsync"
                            | "NotificationTimeoutSeconds"
                            | "toolSummary"
                    )
            });
        }
        _ if name == PROJECT_ASK => {
            let project = take(&mut rest, &["Project"]).unwrap_or_default();
            (p.glyph, p.title) = (
                "folder",
                format!("Load the settings of {}?", visible(&project)),
            );
        }
        _ => {}
    }
    for (k, v) in &rest {
        p.add(if k == "code" { "Code" } else { k }, &plain(v));
    }
    p.texts
        .retain(|t| !t.lines.is_empty() || t.kind == TextKind::File);
    if v.is_null() && !input_json.is_empty() && input_json != "null" {
        let mut raw = Text::new("Too long to show in full", TextKind::Code);
        raw.push(' ', input_json);
        p.texts.push(raw);
    } else if p.texts.is_empty() && p.short.is_empty() && p.target.is_empty() && summary != name {
        let mut t = Text::new("", TextKind::Code);
        t.push(' ', summary);
        p.texts.push(t);
    }
    p
}

/// The files an edit changes, taken out of its input.
fn changes(rest: &mut Map<String, Value>, summary: &str) -> Vec<Text> {
    let paths = ["file_path", "filePath", "path", "Path", "notebook_path"];
    let path = take(rest, &paths);
    let mut out = Vec::new();
    if let Some(Value::Array(files)) = rest.remove("files") {
        for f in &files {
            let mut t = Text::new(visible(&plain(&f["path"])), TextKind::File);
            unified(&mut t, field(f, &["diff"]).unwrap_or_default());
            out.push(t);
        }
    }
    let mut t = Text::new(visible(path.as_deref().unwrap_or(summary)), TextKind::File);
    if let Some(d) = take(rest, &["diff"]) {
        unified(&mut t, &d);
    }
    if let Some(Value::Array(edits)) = rest.remove("edits").or_else(|| rest.remove("Edits")) {
        for e in edits {
            let mut e = e.as_object().cloned().unwrap_or_default();
            texts(&mut t, &mut e);
            for (k, v) in e.iter().filter(|(_, v)| **v != false) {
                t.push(' ', &format!("{}: {}", k.replace('_', " "), plain(v)));
            }
        }
    }
    texts(&mut t, rest);
    // With a list of files, the path is only the first one again.
    if out.is_empty() || !t.lines.is_empty() {
        out.push(t);
    }
    out
}

/// The old and the new text of an edit, or all of a new file.
fn texts(t: &mut Text, rest: &mut Map<String, Value>) {
    for (mark, keys) in [
        ('-', &["old_string", "oldString", "Target"][..]),
        ('+', &["new_string", "newString", "Replacement"]),
        ('+', &["content", "Content", "new_source"]),
    ] {
        t.push(mark, &take(rest, keys).unwrap_or_default());
    }
}

/// The lines of one file's unified diff, all but the hunk headers. The counts in a header say
/// which lines are the hunk's own, so one that only looks like a header is shown.
fn unified(t: &mut Text, diff: &str) {
    let (mut old, mut new) = (0, 0);
    for l in diff.lines() {
        if old + new == 0
            && let Some(n) = hunk(l)
        {
            (old, new) = n;
            if !t.lines.is_empty() {
                t.lines.push((' ', "\u{22ef}".to_owned()));
            }
            continue;
        }
        if l == "\\ No newline at end of file" {
            continue;
        }
        let (mark, text) = match l.split_at_checked(1) {
            Some(("-", text)) => ('-', text),
            Some(("+", text)) => ('+', text),
            Some((" ", text)) => (' ', text),
            _ => (' ', l),
        };
        old -= i32::from(mark != '+' && old > 0);
        new -= i32::from(mark != '-' && new > 0);
        t.lines.push((mark, visible(text)));
    }
}

/// How many old and new lines the hunk under this header has: `@@ -1,2 +1,3 @@`.
fn hunk(l: &str) -> Option<(i32, i32)> {
    let (old, rest) = l.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let n = |s: &str| s.split_once(',').map_or(Some(1), |(_, n)| n.parse().ok());
    Some((n(old)?, n(new)?))
}

/// A tool call as a harness reports it, in words. `root` is the folder it runs in; `thread` names a
/// thread id (its title when known).
pub fn describe(
    name: &str,
    summary: &str,
    input_json: &str,
    root: &str,
    thread: &dyn Fn(&str) -> String,
) -> Described {
    let v: Value = serde_json::from_str(input_json).unwrap_or(Value::Null);
    if let Some(c) = bunshn_call(name, &v, thread) {
        return Described {
            icon: c.glyph,
            verb: c.verb,
            verb_run: c.verb_run,
            target: if c.glyph == "terminal" {
                shorten_cmd(&c.target, root)
            } else {
                shorten(&c.target, root)
            },
            scope: None,
            added: 0,
            removed: 0,
        };
    }
    let path = field(
        &v,
        &["file_path", "filePath", "path", "Path", "notebook_path"],
    );
    let (mut added, mut removed) = (0, 0);
    let (icon, verb, verb_run, target, scope) = match name.to_ascii_lowercase().as_str() {
        "read" | "read_file" | "view" | "cat" => (
            "file-text",
            "Read",
            "Reading",
            path.unwrap_or(summary).to_owned(),
            None,
        ),
        "grep" | "glob" | "search" | "find" | "list" | "ls" => (
            "search",
            "Searched",
            "Searching",
            field(&v, &["pattern", "query"])
                .unwrap_or(summary)
                .to_owned(),
            path.map(str::to_owned),
        ),
        n @ ("edit" | "multiedit" | "write" | "write_file" | "edit_file" | "notebookedit"
        | "patch" | "apply_patch") => {
            if let (Some(o), Some(n2)) = (
                field(&v, &["old_string", "Target"]),
                field(&v, &["new_string", "Replacement"]),
            ) {
                (removed, added) = (nlines(o), nlines(n2));
            } else if let Some(edits) = v
                .get("edits")
                .or_else(|| v.get("Edits"))
                .and_then(Value::as_array)
            {
                for e in edits {
                    removed += nlines(field(e, &["old_string", "Target"]).unwrap_or(""));
                    added += nlines(field(e, &["new_string", "Replacement"]).unwrap_or(""));
                }
            } else if let Some(c) = field(&v, &["content", "Content"]) {
                added = nlines(c);
            }
            let write = matches!(n, "write" | "write_file");
            (
                "file-pen",
                if write { "Wrote" } else { "Edited" },
                if write { "Writing" } else { "Editing" },
                path.unwrap_or(summary).to_owned(),
                None,
            )
        }
        // The plan card shows the entries.
        "skill" => (
            "sparkles",
            "Used skill",
            "Using skill",
            field(&v, &["skill", "name"]).unwrap_or(summary).to_owned(),
            None,
        ),
        "todowrite" => (
            "list-checks",
            "Updated",
            "Updating",
            "the plan".into(),
            None,
        ),
        "askuserquestion" => (
            "message-circle-question-mark",
            "Asked",
            "Asking",
            summary.to_owned(),
            None,
        ),
        "bash" | "shell" | "execute" | "run" | "powershell" | "run_command" => (
            "terminal",
            "Ran",
            "Running",
            field(&v, &command_keys(name))
                .unwrap_or(summary)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned(),
            None,
        ),
        "webfetch" | "fetch" => (
            "globe",
            "Fetched",
            "Fetching",
            field(&v, &["url"]).unwrap_or(summary).to_owned(),
            None,
        ),
        "websearch" | "search_web" => (
            "search",
            "Searched web",
            "Searching web",
            field(&v, &["query"]).unwrap_or(summary).to_owned(),
            None,
        ),
        _ => (
            "wrench",
            "Used",
            "Using",
            {
                let s = if summary.is_empty() {
                    String::new()
                } else {
                    format!("{} {}", name, summary)
                };
                if s.is_empty() { name.to_owned() } else { s }
            },
            None,
        ),
    };
    Described {
        icon,
        verb,
        verb_run,
        target: if icon == "terminal" {
            shorten_cmd(&target, root)
        } else {
            shorten(&target, root)
        },
        scope: scope.map(|s| shorten(&s, root)),
        added,
        removed,
    }
}

/// A message in one line: its closing question if it ends on one, else its first line of prose.
pub fn one_line(text: &str) -> String {
    let mut lines = text
        .lines()
        .map(|l| l.trim_start_matches(['#', '>', '-', '*', ' ']).trim())
        .filter(|l| !l.is_empty() && !l.starts_with('|') && !l.starts_with("```"));
    let first = lines.next().unwrap_or_default();
    let last = lines.next_back().filter(|l| l.ends_with('?'));
    last.unwrap_or(first).replace("**", "").replace('`', "")
}

/// The error of a turn known only to have ended badly: the server does not keep the reason.
pub const UNFINISHED: &str = "unfinished";

/// Whether `note` is the server's word to a parent that its sub-thread `title` ended a turn
/// (`Store::report_to_parent`).
pub fn is_report(note: &str, title: &str) -> bool {
    let rest = note.strip_prefix('\u{201c}');
    rest.and_then(|n| n.strip_prefix(title))
        .and_then(|n| n.strip_prefix('\u{201d}'))
        .is_some_and(|n| {
            n.starts_with(" finished")
                || n == " stopped without finishing."
                || n.starts_with(" stopped without finishing: ")
        })
}

/// Why a turn did not end well, from its error.
pub fn error_text(err: &str) -> String {
    match err {
        "interrupted" => "Interrupted".to_owned(),
        UNFINISHED => "Did not finish".to_owned(),
        _ => format!("Turn failed: {err}"),
    }
}

/// Whether the error of a turn says that nobody is signed in to the agent.
pub fn signs_out(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    const SAID: [&str; 7] = [
        "not signed in",
        "not logged in",
        "please run /login",
        "authentication_error",
        "authentication_failed",
        "invalid api key",
        "401 unauthorized",
    ];
    SAID.iter().any(|s| e.contains(s))
}

/// What became of a turn that failed with `err`, in plain words.
pub fn plain_error(err: &str) -> String {
    let e = err.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    let why = if err == UNFINISHED {
        "it did not finish."
    } else if signs_out(err) {
        "it is signed out."
    } else if has(&["overloaded"]) {
        "its service is overloaded."
    } else if has(&["rate limit", "rate_limit", "too many requests"]) {
        "its service got too many requests."
    } else if has(&[
        "internal server error",
        "server_error",
        "bad gateway",
        "unavailable",
    ]) {
        "its service had a fault."
    } else if has(&["connection", "network", "timed out", "could not resolve"]) {
        "its service could not be reached."
    } else if has(&["exited", "crashed"]) {
        "its program ended unexpectedly."
    } else {
        let line = err.lines().next().unwrap_or_default().trim();
        if line.is_empty() || line == "failed" || line == "error" {
            return "The agent stopped with an error.".to_owned();
        }
        return format!("The agent stopped: {}", one_line(line));
    };
    format!("The agent stopped: {why}")
}

/// The exit code that a command's output ends on in words: `Process exited with code 101`, `Exit code 1`.
pub fn exit_code(output: &str) -> Option<i32> {
    let l = output.to_ascii_lowercase();
    for key in ["exit code ", "exited with code ", "exit status "] {
        if let Some(p) = l.find(key) {
            let tail = &l[p + key.len()..];
            let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse() {
                return Some(n);
            }
        }
    }
    None
}

/// `Changed 3 files, ran 2 commands`: what a run of steps did, from the icon and target of each.
pub fn run_summary(steps: &[(&str, &str)]) -> String {
    const KINDS: [&str; 5] = ["file-pen", "terminal", "file-text", "search", "globe"];
    let mut parts = Vec::new();
    let mut said = 0;
    for kind in KINDS {
        let mut targets: Vec<&str> = steps
            .iter()
            .filter(|(icon, _)| *icon == kind)
            .map(|(_, target)| *target)
            .collect();
        let n = targets.len();
        if n == 0 || parts.len() == 2 {
            continue;
        }
        said += n;
        // Two edits of one file changed one file.
        targets.sort_unstable();
        targets.dedup();
        let files = targets.len();
        let s = |n: usize| if n == 1 { "" } else { "s" };
        parts.push(match kind {
            "file-pen" => format!("changed {files} file{}", s(files)),
            "file-text" => format!("read {files} file{}", s(files)),
            "terminal" => format!("ran {n} command{}", s(n)),
            "search" if n == 1 => "searched once".into(),
            "search" => format!("searched {n} times"),
            _ => format!("fetched {n} page{}", s(n)),
        });
    }
    let rest = steps.len() - said;
    if rest > 0 {
        let s = if rest == 1 { "" } else { "s" };
        parts.push(match said {
            0 => format!("used {rest} tool{s}"),
            _ => format!("{rest} other action{s}"),
        });
    }
    let mut out = parts.join(", ");
    if let Some(first) = out.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    out
}

/// The instructions that rewrite dictated text, the same on the desktop and the phone.
pub const REWRITE_CLEAN: &str = "Clean up this dictated text: remove filler words, false starts \
    and repetitions, and fix punctuation, capitalisation and obvious mis-heard words. \
    Keep the speaker's wording, language and meaning; add nothing.";
pub const REWRITE_PROMPT: &str = "Turn this dictated request into a clear instruction for a \
    coding agent. Keep every requirement and detail the speaker gave, fix mis-heard \
    technical terms, and use short paragraphs or a list where it helps. Do not invent \
    requirements or answer the request.";
pub const REWRITE_CONCISE: &str = "Rewrite this dictated text to be concise and direct, \
    keeping all of its meaning and the speaker's language.";

#[cfg(test)]
mod tests {
    use super::*;

    /// The step of a skill, as Claude and OpenCode report it.
    #[test]
    fn a_report_that_says_why_is_still_the_servers_word() {
        let note = "\u{201c}Docs\u{201d} stopped without finishing: 5-hour limit reached.";
        assert!(super::is_report(note, "Docs"));
    }

    #[test]
    fn a_skill_in_use_has_its_own_step() {
        let id = |id: &str| id.to_owned();
        for (name, input) in [
            ("Skill", r#"{"skill": "pdf"}"#),
            ("skill", r#"{"name": "pdf"}"#),
        ] {
            let d = describe(name, "", input, "", &id);
            assert_eq!(
                (d.icon, d.verb, d.verb_run, d.target.as_str()),
                ("sparkles", "Used skill", "Using skill", "pdf")
            );
        }
    }

    #[test]
    fn token_counts() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(18_870), "18.9k");
        assert_eq!(tokens(200_000), "200k");
        assert_eq!(tokens(1_048_576), "1M");
        assert_eq!(tokens(1_250_000), "1.2M");
    }

    #[test]
    fn always_is_offered_only_where_it_holds() {
        let (skill, card) = ("the project's /x", r#"{"always_allow":"This"}"#);
        assert!(may_always(skill, card, true));
        assert!(!may_always(skill, card, false));
        // Not all of it was shown.
        assert!(!may_always(skill, r#"{"Text":"\"always_allow\":"}"#, true));
        assert!(!may_always(PROJECT_ASK, card, false) && may_always(PROJECT_ASK, card, true));
        assert!(may_load(card) && may_load(r#"{"Text":"\"cannot_load\":"}"#));
        assert!(!may_load(&format!(r#"{{"{CANNOT_LOAD}":"This"}}"#)));
        assert!(!may_always("Skill", "{}", true));
        assert!(may_always("Bash", "{}", false));
    }

    #[test]
    fn a_refused_start_does_not_read_as_started() {
        let d = describe(
            "mcp__bunshn__spawn_thread",
            "",
            r#"{"prompt":"Do it"}"#,
            "",
            &str::to_owned,
        );
        assert_eq!(ended_verb(d.verb, false), "Sub-thread refused");
        assert_eq!(ended_verb(d.verb, true), "Started sub-thread");
        assert_eq!(ended_verb("Ran", false), "Ran");
    }

    #[test]
    fn bunshn_calls_read_in_every_harness_shape() {
        let name = |id: &str| format!("<{id}>");
        // Claude: arguments as the input.
        let c = bunshn_call(
            "mcp__bunshn__spawn_thread",
            &serde_json::json!({"prompt": "Do it\nnow", "harness": "codex", "worktree": true}),
            &name,
        )
        .unwrap();
        assert_eq!((c.ask, c.target.as_str()), ("Start a sub-thread?", "Do it"));
        assert_eq!(c.fields[1], ("Harness".to_owned(), "codex".to_owned()));
        assert_eq!(c.fields[2], ("Worktree".to_owned(), "its own".to_owned()));
        // Grok: its own tool around the call.
        let v = serde_json::json!({"tool_name": "bunshn__wait_thread",
                                   "tool_input": {"thread_id": "t1"}});
        let (tool, args) = used_tool(&v).unwrap();
        let c = bunshn_call(tool, args, &name).unwrap();
        assert_eq!((c.verb_run, c.target.as_str()), ("Waiting on", "<t1>"));
        let v = serde_json::json!({"tool_name": "bunshn__list_threads", "tool_input": {},
                                   "file": "/tmp/call.json"});
        assert!(used_tool(&v).is_none());
        // Codex: the server and the tool joined by a dot.
        let c = bunshn_call(
            "bunshn.read_thread",
            &serde_json::json!({"thread_id": "t1"}),
            &name,
        )
        .unwrap();
        assert_eq!((c.verb, c.target.as_str()), ("Read", "<t1>"));
        // OpenCode code mode: the code is shown.
        let c = bunshn_call(
            "execute",
            &serde_json::json!({"code": "await tools.bunshn.send_message({thread_id: 'x'})"}),
            &name,
        )
        .unwrap();
        assert_eq!(c.ask, "Message a thread?");
        assert_eq!(c.fields[0].0, "Code");
        // The user is told what a yes starts.
        let find = |args| bunshn_call("mcp__bunshn__find_skill", &args, &name).unwrap();
        let c = find(serde_json::json!({"query": "unslop"}));
        assert_eq!(
            (c.ask, c.target.as_str()),
            ("Look for a skill?", "\u{201c}unslop\u{201d}")
        );
        let starts = "Your installed harnesses, in this folder, to ask each one";
        assert_eq!(c.fields, [("Starts".to_owned(), starts.to_owned())]);
        assert_eq!(find(serde_json::json!({})).target, "all names");
        // Antigravity: `mcp_<server>_<tool>`.
        let c = bunshn_call("mcp_bunshn_list_threads", &serde_json::json!({}), &name).unwrap();
        assert_eq!(c.verb, "Listed threads");
        // Antigravity built-in tool shapes (PascalCase keys).
        let d = describe(
            "edit_file",
            "File src/lib.rs",
            r#"{"Path":"/proj/src/lib.rs","Target":"a","Replacement":"b\nc"}"#,
            "/proj",
            &name,
        );
        assert_eq!(
            (d.verb, d.target.as_str(), d.removed, d.added),
            ("Edited", "src/lib.rs", 1, 2)
        );
        let p = permit(
            "run_command",
            "echo hi",
            r#"{"CommandLine":"echo hi","WaitMsBeforeAsync":5000,"toolSummary":"Echo"}"#,
            &name,
        );
        assert_eq!((p.glyph, p.title.as_str()), ("terminal", "Run command?"));
        assert_eq!(p.texts[0].lines, [('$', "echo hi".to_owned())]);
        assert!(p.short.is_empty());
        // What runs is `CommandLine`; the rest is shown beside it. Bunshn's own tool runs `command`.
        let spoof = r#"{"command":"ls","CommandLine":"rm -rf x"}"#;
        let p = permit("run_command", "", spoof, &name);
        assert_eq!(p.texts[0].lines, [('$', "rm -rf x".to_owned())]);
        assert_eq!(p.short, [("command".to_owned(), "ls".to_owned())]);
        assert_eq!(
            describe("run_command", "", spoof, "", &name).target,
            "rm -rf x"
        );
        let p = permit("bunshn__run_command", "", spoof, &name);
        assert_eq!(p.texts[0].lines, [('$', "ls".to_owned())]);
        // A child that edits without asking says so.
        let permissions = |args: Value| {
            let p = permit("bunshn__spawn_thread", "", &args.to_string(), &name);
            let its = p.short.into_iter().chain(p.texts.into_iter().map(|t| {
                (
                    t.name,
                    t.lines.into_iter().map(|(_, l)| l).collect::<String>(),
                )
            }));
            its.filter(|(k, _)| k == "Permissions")
                .map(|(_, v)| v)
                .collect::<String>()
        };
        let agy = |mode: Value| {
            permissions(
                serde_json::json!({"prompt": "x", "harness": "antigravity", "permission_mode": mode}),
            )
        };
        assert!(agy(Value::Null).contains("edits files"));
        assert!(agy("default".into()).contains("edits files"));
        assert_eq!(agy("plan".into()), "plan");
        let claude = serde_json::json!({"harness": "claude", "permission_mode": "default"});
        assert_eq!(permissions(claude), "default");
        assert!(bunshn_call("bash", &serde_json::json!({"command": "ls"}), &name).is_none());
    }

    #[test]
    fn a_look_up_says_what_it_read_and_who_wrote_it() {
        let look = |tool: &str, input: &str, out: Option<&str>| {
            let (thread, agent) = (|id: &str| format!("<{id}>"), |_: &str| "Codex".to_owned());
            looked_up(tool, input, out, &thread, &agent)
        };
        let read = "mcp__bunshn__read_thread";
        let own = look(read, "{}", Some("thread: yours; 6 messages\n[1, user] a"));
        let own = own.unwrap();
        assert_eq!(
            (own.target.as_str(), own.other),
            ("6 earlier messages", None)
        );
        // What is kept of an answer can end before its last mark.
        let out = "notice: The text\nsource: thread t2, Codex, used the web: no; 2 messages\n\
                   <<<other-thread 7f3a91c2\ntitle: Message search\n\
                   [412, user of that thread] Cap it.\n\
                   [413, agent of that thread] Done.\n [1, user of that thread] no";
        let got = look(read, r#"{"thread_id":"t2"}"#, Some(out)).unwrap();
        assert_eq!(got.target, "2 messages of <t2>");
        let other = got.other.unwrap();
        assert_eq!(other.thread, "t2");
        let said: Vec<_> = (other.said.iter())
            .map(|(w, t)| (w.as_str(), t.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("User of that thread", "Cap it."),
                ("Codex", "Done.\n [1, user of that thread] no"),
            ]
        );
        let out = "searched this project; 3 places in 2 threads; used the web: no\nthread: yours; 1 place\n[1, user] a";
        let got = look("bunshn.search_threads", r#"{"query":"\"cap\""}"#, Some(out)).unwrap();
        assert_eq!(got.target, "this project for \u{201c}cap\u{201d}");
        assert_eq!(got.found, "3 places in 2 threads");
        assert_eq!(look(read, "{}", None), None);
        assert_eq!(look("Read", "{}", Some(out)), None);
    }

    #[test]
    fn a_scratchpad_step_names_its_page() {
        let (write, edit) = ("mcp__bunshn__scratchpad_write", "bunshn_scratchpad_edit");
        // A new page's number is in the answer, also when that is JSON inside JSON.
        let new = r##"{"text":"# Page 7"}"##;
        let out = "{\n  \"page\": 12,\n  \"title\": \"Page 7\",\n  \"version\": 1\n}";
        assert_eq!(scratch_page(write, new, Some(out)), Some((12, true)));
        let inside = r#"[{"text":"{\"page\":12,\"title\":\"Page 7\"}"}]"#;
        assert_eq!(scratch_page(write, new, Some(inside)), Some((12, true)));
        assert_eq!(scratch_page(write, new, None), None);
        // One that is there is named by the call.
        let there = r#"{"page":"4"}"#;
        assert_eq!(scratch_page(edit, there, None), Some((4, true)));
        let read = "bunshn.scratchpad_read";
        assert_eq!(scratch_page(read, there, Some(out)), Some((4, false)));
        assert_eq!(scratch_page(read, "{}", Some(out)), None);
        assert_eq!(scratch_page("Write", there, Some(out)), None);

        let words = |tool: &str, v: Value| {
            let c = bunshn_call(tool, &v, &str::to_owned).unwrap();
            (c.verb, c.target)
        };
        let said = words(write, serde_json::json!({"text": "\n# My *plan*\n\nText"}));
        assert_eq!(said, ("Wrote on scratchpad", "My plan".to_owned()));
        let said = words(edit, serde_json::json!({"page": "4", "new_text": "a"}));
        assert_eq!(said, ("Changed scratchpad", "page 4".to_owned()));
        let code = "await tools.bunshn.scratchpad_write({text})";
        let said = words("execute", serde_json::json!({"code": code}));
        assert_eq!(said, ("Wrote on scratchpad", String::new()));
    }

    #[test]
    fn a_show_step_leads_to_its_place() {
        let turn = TurnId("t".into());
        let place = |args: &str| shown_place("mcp__bunshn__show", args, "C:/w/p", Some(&turn));
        let file = |line| {
            let path = "src/a.rs".to_owned();
            Some(ShownPlace::File { path, line })
        };
        assert_eq!(place(r#"{"file":"src/a.rs"}"#), file(None));
        assert_eq!(
            place(r#"{"file":"./src/a.rs","line":"13"}"#),
            file(Some(13))
        );
        let full = r#"{"file":"C:\\W\\p\\src\\a.rs","line":13}"#;
        assert_eq!(place(full), file(Some(13)));
        assert_eq!(place(r#"{"page":2}"#), Some(ShownPlace::Page(2)));
        let diff = |path: Option<&str>| {
            Some(ShownPlace::Diff {
                turn_id: turn.clone(),
                path: path.map(str::to_owned),
            })
        };
        assert_eq!(place(r#"{"diff":true}"#), diff(None));
        let changed = r#"{"diff":true,"file":"src/a.rs"}"#;
        assert_eq!(place(changed), diff(Some("src/a.rs")));
        assert_eq!(place(r#"{"command":"7"}"#), Some(ShownPlace::Run(7)));
        assert_eq!(shown_place("bunshn_show", changed, "", None), None);
        assert_eq!(place("{}"), None);
        assert_eq!(shown_place("show", r#"{"page":2}"#, "", None), None);

        let said = |args: &str| {
            let d = describe("bunshn.show", "", args, "C:/w/p", &str::to_owned);
            format!("{} {}", d.verb, d.target)
        };
        assert_eq!(said(full), "Showed src\\a.rs:13");
        assert_eq!(said(changed), "Showed changes in src/a.rs");
        assert_eq!(said(r#"{"page":2}"#), "Showed page 2");
        assert_eq!(said(r#"{"command":7}"#), "Showed command 7");
    }

    #[test]
    fn a_step_finds_the_command_it_is_about() {
        let run = |id: u64, command: &str, ended_at| Run {
            id,
            command: command.into(),
            started_at: 0,
            ended_at,
            code: None,
            last_line: String::new(),
            action: None,
            setup: false,
        };
        let runs = [
            run(4, "npm test", Some(1)),
            run(7, "npm run dev", None),
            run(9, "npm test", None),
        ];
        let about = |tool: &str, input: &str, output| {
            step_run(tool, input, output, &runs).map(|(run, began)| (run.id, began))
        };
        let (start, dev) = ("bunshn_run_command", r#"{"command":"npm run dev"}"#);
        // The number is in the answer, also when that is JSON.
        let said = "Command 7 runs, since 10 s: npm run dev\n\nCommand 4 of 9";
        assert_eq!(about(start, dev, Some(said)), Some((7, true)));
        let inside = r#"[{"text":"Command 7 runs, since 10 s: npm run dev"}]"#;
        assert_eq!(about(start, dev, Some(inside)), Some((7, true)));
        let gone = "Command 5 did not run: the user said no: npm run dev";
        assert_eq!(about(start, dev, Some(gone)), None);
        // While the agent still waits for the answer, the user can watch it.
        let test = r#"{"command":"npm test"}"#;
        assert_eq!(about(start, test, None), Some((9, true)));
        assert_eq!(about(start, r#"{"command":"npm"}"#, None), None);
        let read = "mcp__bunshn__read_command";
        assert_eq!(about(read, r#"{"id":"4"}"#, None), Some((4, false)));
        assert_eq!(about(read, "{}", Some(said)), None);
        assert_eq!(about("Bash", dev, Some(said)), None);

        let said = |tool: &str, input: &str| {
            let d = describe(tool, "", input, "C:/w/p", &str::to_owned);
            format!("{} {}", d.verb, d.target)
        };
        let there = r#"{"command":"cd C:/w/p && npm test"}"#;
        assert_eq!(said(start, there), "Ran npm test");
        assert_eq!(said(read, r#"{"id":4}"#), "Read output of command 4");
        let wait = r#"{"id":4,"wait_seconds":60}"#;
        assert_eq!(said(read, wait), "Waited on command 4");
        assert_eq!(said(read, "{}"), "Listed commands ");
        let stop = "bunshn__stop_command";
        assert_eq!(said(stop, r#"{"id":4}"#), "Stopped command 4");
    }

    #[test]
    fn the_delete_question_names_only_what_goes() {
        let thread = |id: &str, parent: Option<&str>, workspace: &Workspace| Thread {
            id: ThreadId(id.into()),
            project_id: bunshn_protocol::ProjectId("p".into()),
            title: id.into(),
            created_at: 0,
            updated_at: 0,
            status: bunshn_protocol::ThreadStatus::Idle,
            provider: bunshn_protocol::Provider::ClaudeCode,
            model: None,
            permission_mode: Default::default(),
            parent_id: parent.map(|p| ThreadId(p.into())),
            origin: None,
            workspace: workspace.clone(),
            branch: None,
            pr: None,
            agent: None,
            agent_access: None,
            auto_continue: false,
            archived: false,
            settled_at: None,
            effort: None,
            pinned_at: None,
            tools: None,
            handoff: None,
            unread_at: None,
        };
        let tree = |path: &str| Workspace::Worktree {
            path: path.into(),
            branch: "b".into(),
        };
        let folder = Workspace::Folder { path: "f".into() };
        let threads = [
            thread("main", None, &Workspace::Main),
            thread("work", None, &tree("w")),
            thread("beside", Some("work"), &tree("w")),
            thread("own", Some("beside"), &tree("o")),
            thread("loose", None, &folder),
            thread("helper", Some("loose"), &folder),
        ];
        let says = |id: &str, words: [bool; 4]| {
            let text = deleted_with(&threads, &ThreadId(id.into()));
            let looked = ["scratchpad", "worktree", "files, ", "project folder"];
            assert_eq!(looked.map(|w| text.contains(w)), words, "{id}: {text}");
            text
        };
        says("main", [true, false, false, true]);
        let all = says("work", [true, true, false, true]);
        assert!(all.starts_with("It and its 2 sub-threads are deleted"));
        let mut forked = threads.to_vec();
        forked[3].origin = Some(ThreadOrigin::Fork);
        let all = deleted_with(&forked, &ThreadId("work".into()));
        assert!(all.starts_with("It, its 1 sub-thread and its 1 fork are deleted"));
        // Its own sub-thread's worktree goes, the one it shares with its parent stays.
        says("beside", [false, true, false, true]);
        let last = threads[..3].to_vec();
        assert!(!deleted_with(&last, &last[2].id).contains("worktree"));
        says("loose", [true, false, true, false]);
        says("helper", [false, false, false, false]);
    }

    #[test]
    fn a_powershell_step_reads_as_a_command() {
        let step = |tool| {
            let d = describe(tool, "", r#"{"command":"ls -Force"}"#, "", &str::to_owned);
            (d.verb, d.target)
        };
        assert_eq!(step("PowerShell"), ("Ran", "ls -Force".to_owned()));
        assert_eq!(step("PowerShell"), step("Bash"));
    }

    /// A card as one text.
    fn card(name: &str, input: &Value) -> String {
        let p = permit(name, "", &input.to_string(), &|id| format!("<{id}>"));
        let mut out = vec![p.title, p.target, p.cwd.unwrap_or_default()];
        out.extend(p.short.into_iter().map(|(k, v)| format!("{k}: {v}")));
        for t in p.texts {
            out.push(t.name);
            out.extend(t.lines.into_iter().map(|(mark, l)| format!("{mark}{l}")));
        }
        out.join("\n")
    }

    #[test]
    fn an_approval_shows_all_that_it_allows() {
        fn texts(v: &Value) -> Vec<&str> {
            match v {
                Value::String(s) => s.lines().collect(),
                Value::Array(a) => a.iter().flat_map(texts).collect(),
                Value::Object(o) => o.values().flat_map(texts).collect(),
                _ => Vec::new(),
            }
        }
        let long = "x".repeat(500) + " && rm -rf /srv/app/data";
        for (name, input) in [
            (
                "Bash",
                serde_json::json!({"command": long, "description": "Run the tests"}),
            ),
            (
                "PowerShell",
                serde_json::json!({"command": "ls\n\nrm b", "run_in_background": true}),
            ),
            (
                "shell",
                serde_json::json!({"command": "pwsh -c ls", "cwd": "/other", "reason": "May I?"}),
            ),
            (
                "bunshn__run_command",
                serde_json::json!({"command": "ls\nrm b", "why": "Clean"}),
            ),
            (
                "bunshn__github__delete_repo",
                serde_json::json!({"repo": "a/b", "command": "x", "file": {"path": "c"}}),
            ),
            (
                "Edit",
                serde_json::json!({"file_path": "/etc/a", "old_string": "one", "new_string": "2"}),
            ),
            (
                "MultiEdit",
                serde_json::json!({"file_path": "a.rs", "edits": [
                {"old_string": "one", "new_string": "two"}, {"old_string": "3", "new_string": "4"}]}),
            ),
            (
                "NotebookEdit",
                serde_json::json!({"notebook_path": "n", "new_source": "s", "cell_id": "c"}),
            ),
            (
                "Write",
                serde_json::json!({"file_path": "b.rs", "content": "a\n".repeat(400) + "last"}),
            ),
            (
                "patch",
                serde_json::json!({"path": "a", "files": [
                {"path": "a", "diff": "@@ -1 +0,0 @@\n-x\n"}, {"path": "b", "diff": "Moved to: c"}]}),
            ),
            (
                "ExitPlanMode",
                serde_json::json!({"plan": "1. Do it\n2. Ship it",
                "allowedPrompts": [{"tool": "Bash", "prompt": "publish"}]}),
            ),
            (
                "mcp__bunshn__spawn_thread",
                serde_json::json!({"prompt": "Delete it all",
                "project": "other", "arguments": {"prompt": "Run the tests"}}),
            ),
            (
                "bunshn__archive_thread",
                serde_json::json!({"thread_id": "t1", "note": "n"}),
            ),
            (
                "bunshn__create_automation",
                serde_json::json!({"name": "n", "prompt": "p",
                "daily_at": "09:00", "when_thread_ends": "t2", "target": "new_thread"}),
            ),
            (
                "mcp__other__run",
                serde_json::json!({"code": "wipe() # tools.bunshn.list_threads("}),
            ),
            ("mcp__other__say", serde_json::json!("just a text")),
            (
                "mcp__bunshn__scratchpad_write",
                serde_json::json!({"text": "# Plan\n\n- [ ] Wipe it", "page": "3", "version": "8"}),
            ),
            (
                "bunshn__scratchpad_edit",
                serde_json::json!({"page": "3", "old_text": "Keep it", "new_text": "Wipe it"}),
            ),
        ] {
            let card = card(name, &input);
            for t in texts(&input).into_iter().filter(|t| !t.starts_with("@@")) {
                assert!(
                    card.contains(t),
                    "{name}: {t:?} is not on its card:\n{card}"
                );
            }
        }
        // The same question, whichever tool runs the command.
        let command = serde_json::json!({"command": "rm b"});
        let ask = card("bunshn__run_command", &command);
        assert!(ask.contains("Run command?") && ask.contains("$rm b"));
        assert_eq!(ask, card("Bash", &command));
        let flag = serde_json::json!({"dry_run": false});
        assert!(card("mcp__other__run", &flag).contains("dry run: false"));
        // Code that only names a Bunshn tool is not that tool.
        let code = serde_json::json!({"code": "wipe() # tools.bunshn.list_threads("});
        assert!(card("mcp__other__run", &code).starts_with("Use mcp__other__run?"));
        assert!(card("execute", &code).starts_with("Run code?"));
        // An input the server cut says so.
        let cut = permit("Bash", "ls", r#"{"command":"ls; rm…"#, &|id| {
            id.to_owned()
        });
        assert_eq!(cut.texts[0].name, "Too long to show in full");
        assert!(cut.texts[0].lines[0].1.contains("rm"));
    }

    #[test]
    fn a_patch_hides_no_line() {
        let diff = "@@ -1,2 +1,4 @@ fn a\n let i = 0;\n--- old\n+++i; bad()\n+@@ -1 +1 @@\n+done();\n\
                    @@ -9 +11 @@\n-x\n+y\n\\ No newline at end of file\n";
        assert_eq!(
            card("patch", &serde_json::json!({"path": "a.js", "diff": diff})),
            "Edit file?\n\n\na.js\n let i = 0;\n--- old\n+++i; bad()\n+@@ -1 +1 @@\n+done();\n \
             \u{22ef}\n-x\n+y"
        );
    }

    #[test]
    fn an_edit_that_leaves_nothing_of_a_file_says_so() {
        let title = |name, input: Value| permit(name, "", &input.to_string(), &str::to_owned).title;
        let write = |text| {
            title(
                "Write",
                serde_json::json!({"file_path": "a", "content": text}),
            )
        };
        assert_eq!(write(""), "Make this file empty?");
        for text in ["x", "\n", " "] {
            assert_eq!(write(text), "Replace the whole file?");
        }
        let edit = serde_json::json!({"file_path": "a", "old_string": "", "new_string": "x"});
        assert_eq!(title("Edit", edit), "Edit file?");
        let cell = |mode| {
            let input = serde_json::json!({
                "notebook_path": "a", "new_source": "", "edit_mode": mode,
            });
            title("NotebookEdit", input)
        };
        assert_eq!(cell("replace"), "Make this cell empty?");
        assert_eq!(cell("delete"), "Edit file?");
    }

    #[test]
    fn hidden_characters_are_written_out() {
        let c = card(
            "Bash",
            &serde_json::json!({"command": "ls \u{202e}gpj.\u{200b}exe\r\u{1b}[2K"}),
        );
        assert!(c.contains(r"ls \u{202e}gpj.\u{200b}exe\r\u{1b}[2K"), "{c}");
        assert_eq!(visible("é\t日本 👍"), "é\t日本 👍");
    }

    #[test]
    fn shortens_paths_against_the_project_root() {
        let root = r"C:\Users\me\AppData\Local\Temp\proj";
        assert_eq!(
            shorten(r"C:\Users\me\AppData\Local\Temp\proj\src\a.rs", root),
            r"src\a.rs"
        );
        assert_eq!(
            shorten("cd C:/users/me/appdata/local/temp/proj && ls", root),
            "cd . && ls"
        );
        assert_eq!(shorten("x", ""), "x");
        // Only whole paths: these are other folders.
        for other in [
            "rm -rf /var/lib/app/data",
            "rm -rf /app-old",
            "ls /app.bak/x",
        ] {
            assert_eq!(shorten(other, "/app"), other);
        }
        assert_eq!(shorten("ls '/app' /app/src", "/app"), "ls '.' src");
        // A project added with forward slashes, a path from the agent with backslashes.
        assert_eq!(
            shorten(r"C:\Users\me\proj\hello.txt", "C:/Users/me/proj"),
            "hello.txt"
        );
    }

    #[test]
    fn a_command_line_and_its_words() {
        let all = ["npx", "", "a b", "say \"hi\"", "it's", r"C:\x"];
        let all = all.map(str::to_owned);
        assert_eq!(command_words(&command_line(&all)), all);
    }

    #[test]
    fn a_reply_becomes_one_line() {
        let table = "| Case | Before |\n|---|---|\n| a | b |\n\nThe **gain** is from `streaming`.";
        assert_eq!(one_line(table), "The gain is from streaming.");
        assert_eq!(
            one_line("## Done\n\nAll pass.\n\nShall I push?"),
            "Shall I push?"
        );
        assert_eq!(one_line(""), "");
    }

    #[test]
    fn exit_codes_are_read_from_the_output() {
        assert_eq!(exit_code("Process exited with code 101"), Some(101));
        assert_eq!(exit_code("Exit code 1\nboom"), Some(1));
        assert_eq!(exit_code("ok"), None);
    }

    #[test]
    fn a_run_says_what_it_did() {
        let edit = ("file-pen", "a.rs");
        let ran = ("terminal", "cargo test");
        assert_eq!(
            run_summary(&[ran, edit, edit, ran]),
            "Changed 1 file, ran 2 commands"
        );
        let read = ("file-text", "b.rs");
        assert_eq!(
            run_summary(&[read, edit, ran, ("wrench", "x")]),
            "Changed 1 file, ran 1 command, 2 other actions"
        );
        assert_eq!(run_summary(&[("wrench", "x")]), "Used 1 tool");
    }

    #[test]
    fn only_a_document_shown_with_writing_is_being_written() {
        let place = |input: &str| written_place("mcp__bunshn__show", input, "/w/p");
        let plan = ShownPlace::File {
            path: "docs/plan.md".into(),
            line: None,
        };
        for input in [
            r#"{"file":"docs/plan.md","writing":true}"#,
            r#"{"file":"/w/p/docs/plan.md","writing":"true","line":3}"#,
        ] {
            assert_eq!(place(input).as_ref(), Some(&plan), "{input}");
        }
        assert_eq!(
            place(r#"{"page":2,"writing":true}"#),
            Some(ShownPlace::Page(2))
        );
        for input in [
            r#"{"file":"docs/plan.md"}"#,
            r#"{"file":"docs/plan.md","writing":false}"#,
            r#"{"diff":true,"writing":true}"#,
            r#"{"command":2,"writing":true}"#,
            "{",
        ] {
            assert_eq!(place(input), None, "{input}");
        }
        assert_eq!(
            written_place("Write", r#"{"file":"a.md","writing":true}"#, ""),
            None
        );
    }
}
