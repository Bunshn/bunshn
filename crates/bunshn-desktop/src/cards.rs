//! Work log (grouped tool calls), approval cards and the plan card.
//! Sizes follow `docs/design/cards.js`.

use bunshn_protocol::{
    ApprovalDecision, ApprovalId, PlanEntry, PlanStatus, Request, Thread, Workspace,
};
use gpui_kit::component::{
    Icon, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputState},
    radio::Radio,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;
use std::ops::Range;

use crate::BunshnApp;
use crate::sidebar::icon;
use crate::sidebar::spinner;
use crate::theme::{self, Palette, palette};
use crate::timeline::{ApprovalItem, Item, TimelineState, ToolItem, now_ms};

pub(crate) fn glyph(name: &str, size: f32, color: Hsla) -> Icon {
    icon(name).with_size(Size::Size(px(size))).text_color(color)
}

pub(crate) fn mono(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .font_family(theme::mono())
        .text_size(px(size))
        .child(text.into())
}

/// `4.2s` under ten seconds, `38s` under a minute, then `2m 5s`.
pub fn fmt_ms(ms: i64) -> String {
    let ms = ms.max(0);
    let s = ms / 1000;
    if ms < 10_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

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

pub(crate) struct Described {
    pub(crate) icon: &'static str,
    pub(crate) verb: &'static str,
    /// Past or present participle for a running call.
    pub(crate) verb_run: &'static str,
    pub(crate) target: String,
    /// Text between target and `extra` (grep's path).
    pub(crate) scope: Option<String>,
    pub(crate) added: usize,
    pub(crate) removed: usize,
}

fn field<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str))
}

/// A call to one of Bunshn's agent tools, in words.
pub(crate) struct BunshnCall {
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
pub(crate) fn own_tool(name: &str) -> Option<&str> {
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
pub(crate) fn bunshn_call(
    name: &str,
    v: &Value,
    thread: &dyn Fn(&str) -> String,
) -> Option<BunshnCall> {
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

fn nlines(s: &str) -> usize {
    if s.is_empty() { 0 } else { s.lines().count() }
}

pub(crate) fn describe(t: &ToolItem, root: &str, thread: &dyn Fn(&str) -> String) -> Described {
    let v: Value = serde_json::from_str(&t.input_json).unwrap_or(Value::Null);
    if let Some(c) = bunshn_call(&t.name, &v, thread) {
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
    let (icon, verb, verb_run, target, scope) = match t.name.to_ascii_lowercase().as_str() {
        "read" | "view" | "cat" => (
            "file-text",
            "Read",
            "Reading",
            path.unwrap_or(&t.summary).to_owned(),
            None,
        ),
        "grep" | "glob" | "search" | "find" | "list" | "ls" => (
            "search",
            "Searched",
            "Searching",
            field(&v, &["pattern", "query"])
                .unwrap_or(&t.summary)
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
                path.unwrap_or(&t.summary).to_owned(),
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
            t.summary.clone(),
            None,
        ),
        "bash" | "shell" | "execute" | "run" => (
            "terminal",
            "Ran",
            "Running",
            field(&v, &["command", "cmd"])
                .unwrap_or(&t.summary)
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
            field(&v, &["url"]).unwrap_or(&t.summary).to_owned(),
            None,
        ),
        "websearch" => (
            "search",
            "Searched web",
            "Searching web",
            field(&v, &["query"]).unwrap_or(&t.summary).to_owned(),
            None,
        ),
        _ => (
            "wrench",
            "Used",
            "Using",
            {
                let s = if t.summary.is_empty() {
                    String::new()
                } else {
                    format!("{} {}", t.name, t.summary)
                };
                if s.is_empty() { t.name.clone() } else { s }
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

/// `Process exited with code 101`, `Exit code 1`.
fn exit_code(output: &str) -> Option<i32> {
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

const OUT_LINES: usize = 8;

fn lines_block(
    id: impl Into<ElementId>,
    text: &str,
    color: Hsla,
    limit: Option<usize>,
) -> (Stateful<Div>, usize) {
    let all: Vec<&str> = text.lines().collect();
    let shown = limit.map_or(all.len(), |l| l.min(all.len()));
    let hidden = all.len() - shown;
    let d = div()
        .id(id)
        .flex()
        .flex_col()
        .text_color(color)
        .font_family(theme::mono())
        .text_size(px(crate::theme::text::SM))
        .line_height(px(17.))
        .children(all[..shown].iter().map(|l| {
            div()
                .min_h(px(17.))
                .child(if l.is_empty() { " " } else { l }.to_string())
        }));
    (d, hidden)
}

impl BunshnApp {
    pub(crate) fn project_root(&self) -> String {
        let pid = self
            .selected_thread()
            .map(|t| &t.project_id)
            .or(self.draft.as_ref().map(|d| &d.project_id));
        pid.and_then(|id| self.projects.iter().find(|p| &p.id == id))
            .map(|p| p.path.clone())
            .unwrap_or_default()
    }

    /// The folder a thread's agent works in: its own worktree, else the project's.
    pub(crate) fn thread_dir(&self, t: &Thread) -> String {
        if let Workspace::Worktree { path, .. } = &t.workspace {
            return path.clone();
        }
        self.projects
            .iter()
            .find(|p| p.id == t.project_id)
            .map(|p| p.path.clone())
            .unwrap_or_default()
    }

    /// A "Thinking… Ns" row (`i` in `tl.thinking`) that opens to the streamed reasoning.
    /// No animation: the elapsed time moves with the one-second working tick.
    pub(crate) fn render_thinking(
        &self,
        i: usize,
        t: &crate::timeline::Thinking,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let secs = fmt_secs((t.ended.unwrap_or_else(now_ms) - t.started).max(0) / 1000);
        let title = match t.ended {
            None => format!("Thinking… {secs}"),
            Some(_) => format!("Thought for {secs}"),
        };
        let open = t.open;
        let header = div()
            .id(("thinking", i))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(22.))
            .cursor_pointer()
            .text_size(px(theme::text::SM))
            .text_color(pal.muted_fg)
            .on_click(cx.listener(move |app, _, _, cx| {
                if let Some(t) = app.tl.thinking.get_mut(i) {
                    t.open = !open;
                }
                cx.notify();
            }))
            .child(glyph(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                theme::glyph::MD,
                pal.muted_fg,
            ))
            .child(div().font_weight(FontWeight::MEDIUM).child(title));
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(header)
            .when(open, |d| {
                d.child(
                    div()
                        .pl(px(20.))
                        .text_size(px(theme::text::SM))
                        .text_color(pal.muted_fg)
                        .whitespace_normal()
                        .child(t.text.clone()),
                )
            })
            .into_any_element()
    }

    /// One "N steps" row over the tool calls at `range` of the item list.
    pub(crate) fn render_work_group(
        &self,
        range: Range<usize>,
        root: &str,
        working: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let kids = self.kid_cards();
        let turn = self.tl.turn_start(range.start);
        let tools: Vec<(usize, &ToolItem)> = self.tl.steps(range.clone(), turn, &kids).collect();
        // A step that a stopped turn left open is not running.
        let working = working && turn == self.tl.turn_start(self.tl.items.len());
        let running = working && tools.iter().any(|(_, t)| t.ok.is_none());
        let key = tools
            .first()
            .map(|(_, t)| t.call_id.clone())
            .unwrap_or_default();
        let open = self.tl.group_open.get(&key).copied().unwrap_or(running);
        let start = tools.iter().map(|(_, t)| t.started_at).min().unwrap_or(0);
        let end = tools.iter().filter_map(|(_, t)| t.finished_at).max();
        let steps = tools.len();
        // While steps run, the chat's last row says for how long.
        let took = end
            .map(|e| (e - start) / 1000)
            .filter(|s| !running && *s > 0);
        let header = div()
            .id(("group", range.start))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(22.))
            .cursor_pointer()
            .text_size(px(crate::theme::text::SM))
            .text_color(pal.muted_fg)
            .on_click(cx.listener(move |app, _, _, cx| {
                app.tl.group_open.insert(key.clone(), !open);
                cx.notify();
            }))
            .child(glyph(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                14.,
                pal.muted_fg,
            ))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{steps} step{}", if steps == 1 { "" } else { "s" })),
            )
            .children(took.map(fmt_secs));
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(header)
            .when(open, |d| {
                d.children(
                    tools
                        .iter()
                        .map(|(ix, t)| self.render_tool(*ix, t, root, working, &pal, cx)),
                )
            })
            .into_any_element()
    }

    fn render_tool(
        &self,
        ix: usize,
        t: &ToolItem,
        root: &str,
        working: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let d = describe(t, root, &|id| self.thread_label(id));
        let failed = t.ok == Some(false);
        let dur = t
            .finished_at
            .or((t.ok.is_none() && working).then(now_ms))
            .map(|e| fmt_ms(e - t.started_at));
        let code = failed
            .then(|| t.output.as_deref().and_then(exit_code))
            .flatten();
        // No result and no turn running (interrupted, server restarted): stopped, not spinning.
        let lead = if t.ok.is_none() && working {
            spinner(pal, 13.)
        } else {
            glyph(
                if failed { "circle-x" } else { d.icon },
                13.,
                if failed { pal.error_fg } else { pal.muted_fg },
            )
            .into_any_element()
        };
        let verb = if t.ok.is_none() {
            d.verb_run
        } else if failed && d.icon == "terminal" {
            "Failed"
        } else {
            d.verb
        };
        let row = div()
            .id(("tool", ix))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(22.))
            .pl(px(20.))
            .pr(px(4.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(pal.accent.opacity(0.4)))
            .text_size(px(crate::theme::text::SM))
            .text_color(pal.muted_fg)
            .on_click(cx.listener(move |app, _, _, cx| {
                if let Some(Item::Tool(t)) = app.tl.items.get_mut(ix) {
                    t.expanded = !t.expanded;
                }
                cx.notify();
            }))
            .child(lead)
            .child(
                div()
                    .flex_none()
                    .when(failed, |d| d.text_color(pal.error_fg))
                    .child(verb),
            )
            .child(
                mono(d.target.clone(), 12.)
                    .min_w_0()
                    .truncate()
                    .text_color(pal.foreground),
            )
            .when_some(d.scope.clone(), |r, s| {
                r.child(div().flex_none().child("in"))
                    .child(mono(s, 12.).min_w_0().truncate().text_color(pal.foreground))
            })
            .when(d.added + d.removed > 0, |r| {
                r.child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(4.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(
                            div()
                                .text_color(pal.success_fg)
                                .child(format!("+{}", d.added)),
                        )
                        .child(
                            div()
                                .text_color(pal.error_fg)
                                .child(format!("\u{2212}{}", d.removed)),
                        ),
                )
            })
            .when_some(code, |r, c| {
                r.child(
                    div()
                        .flex_none()
                        .px(px(6.))
                        .rounded(px(4.))
                        .bg(pal.error_fg.opacity(0.16))
                        .text_color(pal.error_fg)
                        .text_size(px(crate::theme::text::XS))
                        .child(format!("exit {c}")),
                )
            })
            .child(div().flex_1())
            .when_some(dur, |r, s| r.child(div().flex_none().child(s)))
            .child(div().flex_none().w(px(14.)).when_some(t.ok, |s, ok| {
                s.child(glyph(
                    if ok { "check" } else { "x" },
                    13.,
                    if ok { pal.success_fg } else { pal.error_fg },
                ))
            }));
        if !t.expanded {
            return row.into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(row)
            .child(self.render_tool_detail(ix, t, &d, pal, cx))
            .into_any_element()
    }

    fn render_tool_detail(
        &self,
        ix: usize,
        t: &ToolItem,
        d: &Described,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let failed = t.ok == Some(false);
        let root = self.project_root();
        let input = if d.icon == "terminal" {
            format!("$ {}", d.target)
        } else {
            let v: Option<Value> = serde_json::from_str(&t.input_json).ok();
            let text = match v.as_ref().and_then(Value::as_object) {
                Some(o) => o
                    .iter()
                    .map(|(k, v)| {
                        let s = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                        let mut it = s.lines();
                        let first = it.next().unwrap_or_default();
                        let more = if it.next().is_some() { " \u{2026}" } else { "" };
                        format!("{k}: {first}{more}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                None => t.input_json.clone(),
            };
            shorten(&text, &root)
        };
        let (input_block, _) = lines_block(("in", ix), &input, pal.muted_fg, Some(10));
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(14.))
            .py(px(8.))
            .bg(pal.code_bg)
            .child(input_block);
        if let Some(out) = t.output.as_deref().filter(|o| !o.trim().is_empty()) {
            let out = shorten(out, &root);
            let limit = (!t.show_all).then_some(OUT_LINES);
            let color = if failed { pal.error_fg } else { pal.foreground };
            let (block, hidden) = lines_block(("out", ix), &out, color, limit);
            body = body
                .child(div().h(px(1.)).bg(pal.border))
                .child(block)
                .when(hidden > 0, |b| {
                    b.child(
                        div()
                            .id(("more", ix))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .h(px(22.))
                            .cursor_pointer()
                            .text_size(px(crate::theme::text::SM))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.primary)
                            .on_click(cx.listener(move |app, _, _, cx| {
                                if let Some(Item::Tool(t)) = app.tl.items.get_mut(ix) {
                                    t.show_all = true;
                                }
                                cx.notify();
                            }))
                            .child(format!("Show {hidden} more lines"))
                            .child(glyph("chevron-down", 12., pal.primary)),
                    )
                });
        }
        div()
            .ml(px(20.))
            .mb(px(4.))
            .rounded(px(10.))
            .border_1()
            .border_color(if failed { pal.error_fg } else { pal.border })
            .overflow_hidden()
            .child(body)
            .into_any_element()
    }

    /// A thread id as its quoted title, or the id's start when the thread is unknown.
    pub(crate) fn thread_label(&self, id: &str) -> String {
        match self.threads.iter().find(|t| t.id.0 == id) {
            Some(t) => format!("\u{201c}{}\u{201d}", t.title),
            None => id.chars().take(8).collect(),
        }
    }

    /// An approval of `thread`: the open thread or one of its sub-threads.
    pub(crate) fn render_approval(
        &self,
        a: &ApprovalItem,
        thread: Option<&Thread>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let root = thread.map(|t| self.thread_dir(t)).unwrap_or_default();
        let lower = a.tool_name.to_ascii_lowercase();
        let v: Value = serde_json::from_str(&a.input_json).unwrap_or(Value::Null);
        let bunshn = bunshn_call(&a.tool_name, &v, &|id| self.thread_label(id));
        let asks = !a.questions.is_empty();
        if let Some(decision) = a.resolved {
            let (name, color, label) = match decision {
                ApprovalDecision::AllowOnce if asks => ("circle-check", pal.success_fg, "Answered"),
                ApprovalDecision::AllowOnce => ("circle-check", pal.success_fg, "Allowed"),
                ApprovalDecision::AllowAlways => ("circle-check", pal.success_fg, "Always allowed"),
                ApprovalDecision::Deny if asks => ("circle-x", pal.error_fg, "Declined"),
                ApprovalDecision::Deny => ("circle-x", pal.error_fg, "Denied"),
            };
            return div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(24.))
                .px(px(2.))
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(glyph(name, 14., color))
                .child(div().font_weight(FontWeight::MEDIUM).child(label))
                .child("\u{b7}")
                .child(match &bunshn {
                    Some(c) => div()
                        .min_w_0()
                        .truncate()
                        .child(format!("{} {}", c.verb, c.target)),
                    None => mono(shorten(&a.summary, &root), 12.).min_w_0().truncate(),
                })
                .into_any_element();
        }
        if asks {
            return self.render_question(a, cx);
        }
        let (glyph_name, title) = match (&bunshn, lower.as_str()) {
            (Some(c), _) => (c.glyph, c.ask.to_owned()),
            (None, "bash" | "shell" | "execute" | "run") => ("terminal", "Run command?".to_owned()),
            (None, "edit" | "multiedit" | "write" | "notebookedit" | "patch" | "apply_patch") => {
                ("file-pen", "Edit file?".to_owned())
            }
            (None, _) => ("wrench", format!("Use {}?", a.tool_name)),
        };
        let is_cmd = glyph_name == "terminal";
        let is_edit = glyph_name == "file-pen";
        let tile = div()
            .flex_none()
            .size(px(28.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .bg(pal.warning_fg.opacity(0.16))
            .child(glyph(glyph_name, 15., pal.warning_fg));
        let badge = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(18.))
            .px(px(7.))
            .rounded_full()
            .bg(pal.warning_fg.opacity(0.16))
            .text_size(px(crate::theme::text::XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.warning_fg)
            .child(div().size(px(5.)).rounded_full().bg(pal.warning_fg))
            .child("Needs you");
        let mut body = div().flex().flex_col().gap(px(8.)).px(px(14.)).pt(px(10.));
        if let Some(c) = &bunshn {
            if !c.target.is_empty() {
                body = body.child(
                    div()
                        .text_size(px(crate::theme::text::MD))
                        .font_weight(FontWeight::MEDIUM)
                        .child(c.target.clone()),
                );
            }
            let label_el = |label: &str| {
                div()
                    .text_size(px(crate::theme::text::XS))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.muted_fg)
                    .child(label.to_uppercase())
            };
            // Short settings (harness, model, schedule) share one row; prompts, messages and
            // code get a full block that keeps their line breaks and scrolls when long.
            let (long, short): (Vec<_>, Vec<_>) = c
                .fields
                .iter()
                .partition(|(l, _)| matches!(*l, "Prompt" | "Message" | "Code"));
            if !short.is_empty() {
                body = body.child(div().flex().flex_wrap().gap(px(16.)).children(
                    short.iter().map(|(label, value)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(label_el(label))
                            .child(
                                div()
                                    .text_size(px(crate::theme::text::SM))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(value.clone()),
                            )
                    }),
                ));
            }
            for (i, (label, value)) in long.iter().enumerate() {
                let lines = value.lines().count().max(1);
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(label_el(&format!(
                            "{label}{}",
                            if lines > 1 {
                                format!(" · {lines} lines")
                            } else {
                                String::new()
                            }
                        )))
                        .child(
                            div()
                                .id(SharedString::from(format!("bunshn-field-{}-{i}", a.id.0)))
                                .max_h(px(320.))
                                .overflow_y_scroll()
                                .pl(px(12.))
                                .pr(px(8.))
                                .py(px(6.))
                                .border_l_2()
                                .border_color(pal.primary.opacity(0.5))
                                .bg(pal.code_bg)
                                .rounded_r(px(6.))
                                .text_size(px(crate::theme::text::MD))
                                .line_height(px(20.))
                                .when(*label == "Code", |d| {
                                    d.font_family(theme::mono())
                                        .text_size(px(crate::theme::text::SM))
                                })
                                .children(value.lines().map(|l| {
                                    div().min_h(px(20.)).child(if l.is_empty() {
                                        " ".to_owned()
                                    } else {
                                        l.to_owned()
                                    })
                                })),
                        ),
                );
            }
        } else if is_cmd {
            let cmd = field(&v, &["command", "cmd"]).unwrap_or(&a.summary);
            body = body.child(
                mono(format!("$ {}", shorten_cmd(cmd, &root)), 12.5)
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(pal.code_bg)
                    .border_1()
                    .border_color(pal.border),
            );
        } else if is_edit {
            let path = field(&v, &["file_path", "filePath", "path", "notebook_path"])
                .unwrap_or(&a.summary);
            let (old, new) = edit_texts(&v);
            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(18.))
                        .text_size(px(crate::theme::text::SM))
                        .child(glyph("file-code", 13., pal.muted_fg))
                        .child(mono(shorten(path, &root), 12.).min_w_0().truncate())
                        .when(!old.is_empty() || !new.is_empty(), |r| {
                            r.child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.success_fg)
                                    .child(format!("+{}", nlines(&new))),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.error_fg)
                                    .child(format!("\u{2212}{}", nlines(&old))),
                            )
                        }),
                )
                .when(!old.is_empty() || !new.is_empty(), |b| {
                    b.child(diff_preview(&old, &new, &pal))
                });
        } else {
            body = body.child(
                mono(shorten(&a.summary, &root), 12.5)
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(pal.code_bg)
                    .border_1()
                    .border_color(pal.border),
            );
        }
        if !root.is_empty() && !is_edit && bunshn.is_none() {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(18.))
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(glyph("folder", 13., pal.muted_fg))
                    .child("in")
                    .child(mono(root.clone(), 12.).min_w_0().truncate()),
            );
        }
        let chip = |label: &'static str, bg: Hsla, fg: Hsla| {
            div()
                .flex_none()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(bg)
                .text_color(fg)
                .text_size(px(crate::theme::text::XS))
                .child(label)
        };
        // Enter and Esc answer the open thread only, so a sub-thread's approval does not show them.
        let keys = self.tl.pending_approval().is_some_and(|p| p.id == a.id);
        let id = a.id.clone();
        let (id2, id3) = (a.id.clone(), a.id.clone());
        let allow = Button::new("once")
            .primary()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child("Allow once")
                    .when(keys, |d| {
                        d.child(chip("Enter", pal.primary_fg.opacity(0.22), pal.primary_fg))
                    }),
            )
            .on_click(cx.listener(move |app, _, _, cx| {
                app.answer(id.clone(), ApprovalDecision::AllowOnce, None, cx)
            }));
        // Claude's rule is kept in server memory; Codex, OpenCode and Grok keep it per session.
        let always = Button::new("always")
            .outline()
            .label("Always allow")
            .tooltip("Until this thread's harness session ends or the server restarts")
            .on_click(cx.listener(move |app, _, _, cx| {
                app.answer(id2.clone(), ApprovalDecision::AllowAlways, None, cx)
            }));
        let deny = Button::new("deny")
            .ghost()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child("Deny")
                    .when(keys, |d| d.child(chip("Esc", pal.accent, pal.muted_fg))),
            )
            .on_click(cx.listener(move |app, _, _, cx| {
                app.answer(id3.clone(), ApprovalDecision::Deny, None, cx)
            }));
        div()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(pal.card)
            .border_1()
            .border_color(pal.warning_fg)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .pt(px(12.))
                    .child(tile)
                    .child(
                        div()
                            .text_size(px(crate::theme::text::LG))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(badge),
            )
            .child(body)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .pt(px(10.))
                    .pb(px(if keys { 6. } else { 10. }))
                    .child(allow)
                    .child(always)
                    .child(div().flex_1())
                    .child(deny),
            )
            .when(keys, |d| {
                d.child(
                    div()
                        .px(px(14.))
                        .pb(px(10.))
                        .text_size(px(crate::theme::text::XS))
                        .text_color(pal.muted_fg)
                        .child("Type a reply and press Enter to deny with feedback"),
                )
            })
            .into_any_element()
    }

    pub(crate) fn render_plan(
        &self,
        plan: &[PlanEntry],
        working: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let done = plan
            .iter()
            .filter(|e| e.status == PlanStatus::Completed)
            .count();
        let frac = if plan.is_empty() {
            0.
        } else {
            done as f32 / plan.len() as f32
        };
        let rows = plan.iter().map(|e| {
            let lead = match e.status {
                PlanStatus::Completed => {
                    glyph("circle-check", 16., pal.success_fg).into_any_element()
                }
                // A plan left in progress by an interrupted turn must not spin (a redraw a frame).
                PlanStatus::InProgress if working => spinner(&pal, 16.),
                PlanStatus::InProgress => glyph("circle-dot", 16., pal.muted_fg).into_any_element(),
                PlanStatus::Pending => glyph("circle", 16., pal.input).into_any_element(),
            };
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(26.))
                .child(div().flex_none().w(px(18.)).child(lead))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(crate::theme::text::MD))
                        .map(|d| match e.status {
                            PlanStatus::Completed => d.text_color(pal.muted_fg).line_through(),
                            PlanStatus::InProgress => d.font_weight(FontWeight::MEDIUM),
                            PlanStatus::Pending => d,
                        })
                        .child(e.content.clone()),
                )
                .when(e.status == PlanStatus::InProgress, |r| {
                    r.child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .rounded(px(5.))
                            .bg(pal.primary.opacity(0.16))
                            .text_color(pal.primary)
                            .text_size(px(crate::theme::text::XS))
                            .font_weight(FontWeight::MEDIUM)
                            .child("In progress"),
                    )
                })
        });
        div()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(pal.card)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .pt(px(12.))
                    .pb(px(8.))
                    .child(glyph("list-checks", 15., pal.muted_fg))
                    .child(
                        div()
                            .text_size(px(crate::theme::text::LG))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Plan"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(crate::theme::text::SM))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.muted_fg)
                            .child(format!("{done} of {}", plan.len())),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(3.))
                    .w_full()
                    .bg(pal.accent)
                    .child(div().h_full().w(relative(frac)).bg(pal.primary)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(14.))
                    .pt(px(8.))
                    .pb(px(12.))
                    .children(rows),
            )
            .into_any_element()
    }

    /// A pending question approval: each question with its options (radio buttons, or
    /// checkboxes for multi-select) and an "Other" field, then Submit and Decline.
    fn render_question(&self, a: &ApprovalItem, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let label_el = |label: &str| {
            div()
                .text_size(px(theme::text::XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .child(label.to_uppercase())
        };
        let mut body = div().flex().flex_col().gap(px(12.)).px(px(14.)).pt(px(10.));
        for (qi, q) in a.questions.iter().enumerate() {
            let picks = a.picks.get(qi).cloned().unwrap_or_default();
            let mut block = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .when(!q.header.is_empty(), |b| b.child(label_el(&q.header)))
                .child(
                    div()
                        .text_size(px(theme::text::MD))
                        .font_weight(FontWeight::MEDIUM)
                        .child(q.question.clone()),
                );
            for (oi, o) in q.options.iter().enumerate() {
                let on = picks.contains(&o.label);
                let (id, label, multi) = (a.id.clone(), o.label.clone(), q.multi_select);
                let pick = cx.listener(move |app, _: &bool, _, cx| {
                    app.toggle_pick(&id, qi, &label, multi, cx)
                });
                let key = SharedString::from(format!("q-{}-{qi}-{oi}", a.id.0));
                let control = if multi {
                    Checkbox::new(key)
                        .checked(on)
                        .label(o.label.clone())
                        .on_click(pick)
                        .into_any_element()
                } else {
                    Radio::new(key)
                        .checked(on)
                        .label(o.label.clone())
                        .on_click(pick)
                        .into_any_element()
                };
                block = block.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(theme::text::SM))
                        .child(control)
                        .when(!o.description.is_empty(), |r| {
                            r.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(pal.muted_fg)
                                    .child(o.description.clone()),
                            )
                        }),
                );
            }
            if let Some(Some(other)) = a.other.get(qi) {
                block = block.child(Input::new(other).small());
            }
            body = body.child(block);
        }
        let (id, id2) = (a.id.clone(), a.id.clone());
        div()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(pal.card)
            .border_1()
            .border_color(pal.warning_fg)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .pt(px(12.))
                    .child(glyph(
                        "message-circle-question-mark",
                        theme::glyph::MD,
                        pal.warning_fg,
                    ))
                    .child(
                        div()
                            .text_size(px(theme::text::LG))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("The agent asks"),
                    ),
            )
            .child(body)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .pt(px(12.))
                    .pb(px(12.))
                    .child(Button::new("q-submit").primary().label("Submit").on_click(
                        cx.listener(move |app, _, _, cx| app.submit_question(id.clone(), cx)),
                    ))
                    .child(div().flex_1())
                    .child(Button::new("q-decline").ghost().label("Decline").on_click(
                        cx.listener(move |app, _, _, cx| {
                            app.answer(id2.clone(), ApprovalDecision::Deny, None, cx)
                        }),
                    )),
            )
            .into_any_element()
    }

    /// The loaded chats: the open thread's, then its sub-threads'.
    fn chats_mut(&mut self) -> impl Iterator<Item = &mut TimelineState> {
        std::iter::once(&mut self.tl).chain(self.kids.tl.values_mut())
    }

    fn question_mut(&mut self, id: &ApprovalId) -> Option<&mut ApprovalItem> {
        self.chats_mut()
            .flat_map(|tl| &mut tl.items)
            .find_map(|i| match i {
                Item::Approval(a) if &a.id == id && a.resolved.is_none() => Some(a),
                _ => None,
            })
    }

    fn toggle_pick(
        &mut self,
        id: &ApprovalId,
        q: usize,
        label: &str,
        multi: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(picks) = self.question_mut(id).and_then(|a| a.picks.get_mut(q)) {
            let had = picks.iter().any(|p| p == label);
            if !multi {
                picks.clear();
            }
            if had {
                picks.retain(|p| p != label);
            } else {
                picks.push(label.to_owned());
            }
            cx.notify();
        }
    }

    /// Give pending questions that take free text their "Other" field.
    pub(crate) fn ensure_question_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for i in self.chats_mut().flat_map(|tl| &mut tl.items) {
            if let Item::Approval(a) = i
                && a.resolved.is_none()
                && a.other.len() != a.questions.len()
            {
                a.other = a
                    .questions
                    .iter()
                    .map(|q| {
                        q.allow_other.then(|| {
                            let hint = if q.options.is_empty() {
                                "Your answer"
                            } else {
                                "Other"
                            };
                            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
                        })
                    })
                    .collect();
            }
        }
    }

    pub(crate) fn submit_question(&mut self, approval_id: ApprovalId, cx: &mut Context<Self>) {
        let Some(answers) = self.question_mut(&approval_id).map(|a| a.answers(cx)) else {
            return;
        };
        self.fire(
            Request::AnswerQuestion {
                approval_id,
                answers,
            },
            cx,
        );
    }

    pub(crate) fn answer(
        &mut self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.fire(
            Request::AnswerApproval {
                approval_id,
                decision,
                message,
            },
            cx,
        );
    }
}

/// `(old, new)` text of an edit-like tool input; `Write` has only new text.
fn edit_texts(v: &Value) -> (String, String) {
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

const DIFF_MAX: usize = 12;

fn diff_preview(old: &str, new: &str, pal: &Palette) -> Div {
    let line = |marker: &'static str, text: &str, tint: Option<Hsla>, fg: Hsla| {
        div()
            .flex()
            .gap(px(8.))
            .px(px(12.))
            .min_h(px(19.))
            .when_some(tint, |d, t| d.bg(t.opacity(0.14)))
            .font_family(theme::mono())
            .text_size(px(crate::theme::text::SM))
            .line_height(px(19.))
            .child(div().flex_none().w(px(10.)).text_color(fg).child(marker))
            .child(div().min_w_0().child(text.to_owned()))
    };
    let mut d = div()
        .flex()
        .flex_col()
        .py(px(6.))
        .rounded(px(8.))
        .bg(pal.code_bg)
        .border_1()
        .border_color(pal.border)
        .overflow_hidden();
    for (marker, text, tint, fg) in [
        ("-", old, Some(pal.error_fg), pal.error_fg),
        ("+", new, Some(pal.success_fg), pal.success_fg),
    ] {
        let lines: Vec<&str> = text.lines().collect();
        for l in lines.iter().take(DIFF_MAX) {
            d = d.child(line(marker, l, tint, fg));
        }
        if lines.len() > DIFF_MAX {
            d = d.child(line(
                " ",
                &format!("\u{2026} {} more lines", lines.len() - DIFF_MAX),
                None,
                pal.muted_fg,
            ));
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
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

    #[core::prelude::v1::test]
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

    #[core::prelude::v1::test]
    fn formats_durations_and_exit_codes() {
        assert_eq!(fmt_ms(4200), "4.2s");
        assert_eq!(fmt_ms(38_400), "38s");
        assert_eq!(fmt_ms(125_000), "2m 5s");
        assert_eq!(exit_code("Process exited with code 101"), Some(101));
        assert_eq!(exit_code("ok"), None);
    }
}
