//! What an agent did, asked and answered, in words: the same in every Bunshn app.

use serde_json::Value;

/// `38s` under a minute, then `2m 5s`.
pub fn fmt_secs(s: i64) -> String {
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

/// Replace the project path with nothing (or `.`) so rows show project-relative paths.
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

/// ASCII case-insensitive replace (lowercasing ASCII keeps byte offsets).
fn replace_ci(text: &str, from: &str, to: &str) -> String {
    let (lt, lf) = (text.to_ascii_lowercase(), from.to_ascii_lowercase());
    let mut out = String::new();
    let mut at = 0;
    while let Some(p) = lt[at..].find(&lf) {
        out.push_str(&text[at..at + p]);
        out.push_str(to);
        at += p + from.len();
    }
    out.push_str(&text[at..]);
    out
}

/// A tool call in words: "Ran cargo test".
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

/// What goes with a thread that is deleted, for the user to read before they say yes.
pub fn deleted_with(sub_threads: usize, worktree: bool) -> String {
    let what = match sub_threads {
        0 => "Its conversation, checkpoints and history are deleted".to_owned(),
        n => format!(
            "It and its {n} sub-thread{} are deleted with their conversations, checkpoints and \
             history",
            if n == 1 { "" } else { "s" }
        ),
    };
    let tree = if worktree {
        ", and its worktree and branch are removed"
    } else {
        ""
    };
    format!("{what}{tree}. This cannot be undone. Files in the project folder are untouched.")
}

/// The first of `keys` that `v` has as a text.
pub fn field<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str))
}

/// A call to one of Bunshn's agent tools, in words.
pub struct BunshnCall {
    pub glyph: &'static str,
    /// The approval question.
    pub ask: &'static str,
    pub verb: &'static str,
    pub verb_run: &'static str,
    pub target: String,
    /// Labelled details for the approval card.
    pub fields: Vec<(&'static str, String)>,
}

/// One of Bunshn's own tools without its harness's prefix: `mcp__bunshn__x` (Claude), `bunshn__x`
/// (Grok and approvals), `bunshn_x` (OpenCode), `bunshn.x` (Codex).
pub fn own_tool(name: &str) -> Option<&str> {
    ["mcp__bunshn__", "bunshn__", "bunshn_", "bunshn."]
        .iter()
        .find_map(|p| name.strip_prefix(p))
}

/// The Bunshn tool a harness tool call is: [`own_tool`], or OpenCode's code-mode `execute`
/// running `tools.bunshn.x(..)`.
fn bunshn_tool(name: &str, v: &Value) -> Option<String> {
    if let Some(b) = own_tool(name) {
        return Some(b.to_owned());
    }
    let code = field(v, &["code"])?;
    let rest = &code[code.find("tools.bunshn.")? + "tools.bunshn.".len()..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| rest[..end].to_owned())
}

/// Describe a Bunshn tool call; `thread` names a thread id (its title when known).
pub fn bunshn_call(name: &str, v: &Value, thread: &dyn Fn(&str) -> String) -> Option<BunshnCall> {
    let tool = bunshn_tool(name, v)?;
    // Grok wraps the call: `{"tool": .., "arguments": {..}}`.
    let v = v.get("arguments").filter(|a| a.is_object()).unwrap_or(v);
    let s = |k: &str| field(v, &[k]).unwrap_or_default().to_owned();
    let th = || thread(field(v, &["thread_id"]).unwrap_or_default());
    let first_line = |t: String| t.lines().next().unwrap_or_default().to_owned();
    let mut fields = Vec::new();
    let (glyph, ask, verb, verb_run, target) = match tool.as_str() {
        "list_threads" => (
            "list-tree",
            "List threads?",
            "Listed threads",
            "Listing threads",
            String::new(),
        ),
        "read_thread" => (
            "book-open",
            "Read a thread?",
            "Read thread",
            "Reading thread",
            th(),
        ),
        "spawn_thread" => {
            fields.push(("Prompt", s("prompt")));
            for (label, key) in [("Harness", "harness"), ("Model", "model")] {
                if !s(key).is_empty() {
                    fields.push((label, s(key)));
                }
            }
            if v["worktree"] == true {
                fields.push(("Worktree", "its own".to_owned()));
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
            fields.push(("Message", s("text")));
            ("send", "Message a thread?", "Messaged", "Messaging", th())
        }
        "interrupt_thread" => (
            "square",
            "Stop a thread's turn?",
            "Stopped",
            "Stopping",
            th(),
        ),
        "wait_thread" => (
            "hourglass",
            "Wait on a thread?",
            "Waited on",
            "Waiting on",
            th(),
        ),
        "create_automation" => {
            let when = if let Some(m) = v["every_minutes"].as_u64() {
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
            fields.push(("When", when));
            fields.push(("Prompt", s("prompt")));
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
        _ => (
            "bot",
            "Use a Bunshn tool?",
            "Used Bunshn",
            "Using Bunshn",
            tool.clone(),
        ),
    };
    fields.retain(|(_, v)| !v.is_empty());
    // OpenCode's code-mode call carries JavaScript, not arguments: show the code.
    if fields.is_empty()
        && let Some(code) = field(v, &["code"])
    {
        fields.push(("Code", code.to_owned()));
    }
    Some(BunshnCall {
        glyph,
        ask,
        verb,
        verb_run,
        target,
        fields,
    })
}

/// How many lines `s` has.
pub fn nlines(s: &str) -> usize {
    if s.is_empty() { 0 } else { s.lines().count() }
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
            target: c.target,
            scope: None,
            added: 0,
            removed: 0,
        };
    }
    let path = field(&v, &["file_path", "filePath", "path", "notebook_path"]);
    let (mut added, mut removed) = (0, 0);
    let (icon, verb, verb_run, target, scope) = match name.to_ascii_lowercase().as_str() {
        "read" | "view" | "cat" => (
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
        n @ ("edit" | "multiedit" | "write" | "notebookedit" | "patch" | "apply_patch") => {
            if let (Some(o), Some(n2)) = (field(&v, &["old_string"]), field(&v, &["new_string"])) {
                (removed, added) = (nlines(o), nlines(n2));
            } else if let Some(edits) = v.get("edits").and_then(Value::as_array) {
                for e in edits {
                    removed += nlines(field(e, &["old_string"]).unwrap_or(""));
                    added += nlines(field(e, &["new_string"]).unwrap_or(""));
                }
            } else if let Some(c) = field(&v, &["content"]) {
                added = nlines(c);
            }
            let write = n == "write";
            (
                "file-pen",
                if write { "Wrote" } else { "Edited" },
                if write { "Writing" } else { "Editing" },
                path.unwrap_or(summary).to_owned(),
                None,
            )
        }
        // The plan card shows the entries.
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
        "bash" | "shell" | "execute" | "run" => (
            "terminal",
            "Ran",
            "Running",
            field(&v, &["command", "cmd"])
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
        "websearch" => (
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

/// `(old, new)` text of an edit-like tool input; `Write` has only new text.
pub fn edit_texts(v: &Value) -> (String, String) {
    if let Some(edits) = v.get("edits").and_then(Value::as_array) {
        let join = |k| {
            edits
                .iter()
                .filter_map(|e| e.get(k).and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        };
        return (join("old_string"), join("new_string"));
    }
    // Codex sends a unified diff.
    if let Some(d) = field(v, &["diff"]) {
        return unified_texts(d);
    }
    let g = |keys: &[&str]| field(v, keys).unwrap_or_default().to_owned();
    (
        g(&["old_string", "oldString"]),
        g(&["new_string", "newString", "content"]),
    )
}

/// The old and new sides of a unified diff body (hunk headers dropped).
fn unified_texts(diff: &str) -> (String, String) {
    let (mut old, mut new) = (Vec::new(), Vec::new());
    for l in diff.lines() {
        if ["@@", "\\", "---", "+++"].iter().any(|p| l.starts_with(p)) {
            continue;
        }
        match l.split_at_checked(1) {
            Some(("-", rest)) => old.push(rest),
            Some(("+", rest)) => new.push(rest),
            Some((_, rest)) => {
                old.push(rest);
                new.push(rest);
            }
            None => {}
        }
    }
    (old.join("\n"), new.join("\n"))
}

/// A message in one line: its closing question if it ends on one, else its first line of prose.
pub fn one_line(text: &str) -> String {
    let mut lines = text
        .lines()
        .map(|l| l.trim_start_matches(['#', '>', '-', '*', ' ']).trim())
        .filter(|l| !l.is_empty() && !l.starts_with(['|', '`']));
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
        .is_some_and(|n| n.starts_with(" finished") || n == " stopped without finishing.")
}

/// Why a turn did not end well, from its error.
pub fn error_text(err: &str) -> String {
    match err {
        "interrupted" => "Interrupted".to_owned(),
        UNFINISHED => "Did not finish".to_owned(),
        _ => format!("Turn failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(c.fields[1], ("Harness", "codex".to_owned()));
        assert_eq!(c.fields[2], ("Worktree", "its own".to_owned()));
        // Grok: wrapped arguments.
        let c = bunshn_call(
            "bunshn__wait_thread",
            &serde_json::json!({"tool": "bunshn__wait_thread", "arguments": {"thread_id": "t1"}}),
            &name,
        )
        .unwrap();
        assert_eq!((c.verb_run, c.target.as_str()), ("Waiting on", "<t1>"));
        // Codex: the server and the tool joined by a dot.
        let c = bunshn_call(
            "bunshn.read_thread",
            &serde_json::json!({"thread_id": "t1"}),
            &name,
        )
        .unwrap();
        assert_eq!((c.verb, c.target.as_str()), ("Read thread", "<t1>"));
        // OpenCode code mode: the code is shown.
        let c = bunshn_call(
            "execute",
            &serde_json::json!({"code": "await tools.bunshn.send_message({thread_id: 'x'})"}),
            &name,
        )
        .unwrap();
        assert_eq!(c.ask, "Message a thread?");
        assert_eq!(c.fields[0].0, "Code");
        assert!(bunshn_call("bash", &serde_json::json!({"command": "ls"}), &name).is_none());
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
        // A project added with forward slashes, a path from the agent with backslashes.
        assert_eq!(
            shorten(r"C:\Users\me\proj\hello.txt", "C:/Users/me/proj"),
            "hello.txt"
        );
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
}
