//! The card of an agent that wants more for a sub-thread or a project than it has itself.

use bunshn_client::choices::{HARNESSES, effort_word, mode_label};
use bunshn_client::words::visible;
use bunshn_protocol::PermissionMode;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::Deserialize;

use crate::cards::glyph;
use crate::theme::{self, Palette};

/// The most a question can be, and each thing in it, to be drawn this way: the server's own cuts
/// with room to spare. A longer one gets the plain card, which shows all of it.
const MAX_INPUT: usize = 32 * 1024;
const MAX_TASK: usize = 4_100;
const CARD_TASK: usize = 4_000;
const MAX_TITLE: usize = 220;
const MAX_NAME: usize = 600;
const MAX_TOOLS: usize = 64;

/// What the card shows, if `input` is exactly what Bunshn writes for such a question.
#[derive(Debug, PartialEq)]
pub(crate) struct Over {
    pub title: String,
    pub task: Option<String>,
    /// The server cut the task: it does not say by how much.
    pub cut: bool,
    pub harness: &'static str,
    pub runs: String,
    /// The setting, what is wanted and what the agent has.
    pub over: Vec<(&'static str, String, String)>,
    /// What else starts as it is.
    pub rest: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    harness: String,
    model: Option<String>,
    effort: Option<String>,
    extra_mode: Option<bool>,
    permission_mode: Option<String>,
    access: Option<String>,
    tools: Option<Vec<String>>,
    project: Option<String>,
    title: Option<String>,
    task: Option<String>,
    beyond: Vec<RawOver>,
    worktree: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOver {
    setting: String,
    wanted: String,
    own: String,
}

const SETTINGS: [&str; 7] = [
    "harness",
    "model",
    "permission_mode",
    "access",
    "tools",
    "extra_mode",
    "effort",
];

fn harness(key: &str) -> Option<(&'static str, &'static str)> {
    let its = HARNESSES.iter().find(|h| h.key == key)?;
    Some((its.name, crate::providers::glyph(its.provider)))
}

fn mode(word: &str) -> Option<&'static str> {
    Some(mode_label(match word {
        "default" => PermissionMode::Default,
        "accept_edits" => PermissionMode::AcceptEdits,
        "plan" => PermissionMode::Plan,
        "auto" => PermissionMode::Auto,
        "bypass" => PermissionMode::BypassPermissions,
        _ => return None,
    }))
}

/// On one line: what is not the task cannot make up a line of the card.
fn one_line(text: &str) -> String {
    let flat = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    visible(&text.replace(flat, " "))
}

/// The server cuts a task after [`CARD_TASK`] characters and ends it with an ellipsis (`mcp.rs`).
fn cut(task: &str) -> bool {
    task.ends_with('\u{2026}') && task.chars().count() == CARD_TASK + 1
}

/// A setting's value in words. `None`: not one Bunshn writes.
fn words(setting: &str, value: &str) -> Option<String> {
    Some(match setting {
        "harness" | "model" => {
            let (key, model) = value.split_once(", ")?;
            format!("{} \u{b7} {}", harness(key)?.0, one_line(model))
        }
        // It can say why after the mode.
        "permission_mode" => match value.split_once(' ') {
            Some((word, why)) => format!("{} {}", mode(word)?, one_line(why)),
            None => mode(value)?.to_owned(),
        },
        "access" => format!("Access {}", one_line(value)),
        "tools" if value == "all" => "All tools".to_owned(),
        "tools" => format!("Tools: {}", one_line(value)),
        "extra_mode" => format!("Extra mode {}", one_line(value)),
        _ => format!("Effort {}", one_line(&effort_word(value))),
    })
}

pub(crate) fn of(tool: &str, input: &str) -> Option<Over> {
    let spawn = match tool {
        "spawn_thread" => true,
        "update_project" | "add_project" => false,
        _ => return None,
    };
    if input.len() > MAX_INPUT {
        return None;
    }
    let raw: Raw = serde_json::from_str(input).ok()?;
    let fits = |s: &Option<String>, max| s.as_ref().is_none_or(|s| s.chars().count() <= max);
    let tools = raw.tools.as_deref().unwrap_or_default();
    let ok = !raw.beyond.is_empty()
        && raw.beyond.len() <= SETTINGS.len() + 2
        && fits(&raw.task, MAX_TASK)
        && fits(&raw.title, MAX_TITLE)
        && fits(&raw.project, MAX_NAME)
        && fits(&raw.model, MAX_NAME)
        && fits(&raw.effort, 40)
        && fits(&raw.permission_mode, 40)
        && fits(&raw.access, 40)
        && tools.len() <= MAX_TOOLS
        && tools.iter().all(|t| t.len() <= MAX_NAME);
    // A sub-thread is shown whole.
    let whole = !spawn
        || (raw.title.is_some()
            && raw.task.is_some()
            && raw.permission_mode.is_some()
            && raw.access.is_some()
            && raw.extra_mode.is_some()
            && raw.worktree.is_some());
    if !ok || !whole {
        return None;
    }
    let mut over = Vec::new();
    for o in &raw.beyond {
        let setting = *SETTINGS.iter().find(|s| **s == o.setting)?;
        if o.wanted.len() > 2 * MAX_NAME || o.own.len() > 2 * MAX_NAME {
            return None;
        }
        over.push((setting, words(setting, &o.wanted)?, words(setting, &o.own)?));
    }
    let (name, mark) = harness(&raw.harness)?;
    let model = raw
        .model
        .as_deref()
        .map_or("default model".into(), one_line);
    let beyond = |s: &str| over.iter().any(|(x, ..)| *x == s);
    let mut rest = Vec::new();
    if let Some(m) = raw.permission_mode.as_deref() {
        let m = mode(m)?;
        rest.extend((!beyond("permission_mode")).then(|| m.to_owned()));
    }
    if let Some(e) = raw.effort.as_deref().filter(|_| !beyond("effort")) {
        rest.push(words("effort", e)?);
    }
    if raw.extra_mode == Some(true) && !beyond("extra_mode") {
        rest.push("Extra mode on".into());
    }
    if let Some(a) = raw.access.as_deref().filter(|_| !beyond("access")) {
        rest.push(words("access", a)?);
    }
    if spawn && !beyond("tools") {
        rest.push(match &raw.tools {
            Some(t) if t.is_empty() => "No tools".to_owned(),
            Some(t) => format!("Tools: {}", one_line(&t.join(", "))),
            None => "All tools".to_owned(),
        });
    }
    if raw.worktree == Some(true) {
        rest.push("New worktree".into());
    }
    let project = raw.project.as_deref().map(one_line);
    if let Some(p) = project.as_ref().filter(|_| spawn) {
        rest.push(format!("Project {p}"));
    }
    let title = match (tool, &raw.title, &project) {
        ("spawn_thread", Some(t), _) => format!(
            "Start \u{201c}{}\u{201d} with more than this thread has?",
            one_line(t)
        ),
        ("update_project", _, Some(p)) => format!("Run {p} on more than this thread has?"),
        ("add_project", _, Some(p)) => format!("Add {p} with more than this thread has?"),
        _ => return None,
    };
    Some(Over {
        title,
        cut: raw.task.as_deref().is_some_and(cut),
        task: raw.task.as_deref().map(visible),
        harness: mark,
        runs: format!("{name} \u{b7} {model}"),
        over,
        rest,
    })
}

impl Over {
    /// The card's body. All of it is plain text.
    pub(crate) fn render(&self, id: &str, pal: &Palette) -> Div {
        let muted = |t: String| {
            div()
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t)
        };
        let line = |mark: &str, color, text: String| {
            div()
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .pt(px(2.))
                        .child(glyph(mark, theme::glyph::MD, color)),
                )
                .child(div().min_w_0().text_size(px(theme::text::MD)).child(text))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when_some(self.task.clone(), |d, task| {
                // Framed and named: its lines are not the card's.
                let label = match self.cut {
                    true => "Task \u{b7} goes on beyond what is shown",
                    false => "Task",
                };
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .pl(px(8.))
                        .border_l_2()
                        .border_color(pal.border)
                        .child(muted(label.into()))
                        .child(
                            div()
                                .id(SharedString::from(format!("task-{id}")))
                                .max_h(px(160.))
                                .overflow_y_scroll()
                                .child(div().text_size(px(theme::text::SM)).child(task)),
                        ),
                )
            })
            .child(line(self.harness, pal.foreground, self.runs.clone()))
            .children(self.over.iter().map(|(setting, wanted, own)| {
                let mark = match *setting {
                    "effort" => "cpu",
                    "extra_mode" => "sparkles",
                    "harness" | "model" => self.harness,
                    _ => "shield-check",
                };
                div()
                    .flex()
                    .flex_col()
                    .child(line(mark, pal.warning_fg, wanted.clone()))
                    .child(
                        div()
                            .pl(px(22.))
                            .child(muted(format!("This thread: {own}"))),
                    )
            }))
            .when(!self.rest.is_empty(), |d| {
                d.child(muted(self.rest.join(" \u{b7} ")))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::of;
    use serde_json::json;

    fn spawn() -> serde_json::Value {
        json!({
            "harness": "claude", "model": "opus", "effort": "max", "extra_mode": false,
            "permission_mode": "bypass", "access": "tree", "tools": null, "project": "demo",
            "title": "Migrate the database", "task": "Run it **now**\u{202e}.",
            "beyond": [
                {"setting": "permission_mode", "wanted": "bypass", "own": "accept_edits"},
                {"setting": "effort", "wanted": "max", "own": "medium"},
            ],
            "worktree": true,
        })
    }

    #[test]
    fn a_full_question_is_drawn_setting_by_setting() {
        let card = of("spawn_thread", &spawn().to_string()).unwrap();
        assert_eq!(
            card.title,
            "Start \u{201c}Migrate the database\u{201d} with more than this thread has?"
        );
        assert_eq!(card.task.as_deref(), Some("Run it **now**\\u{202e}."));
        assert_eq!(card.runs, "Claude Code \u{b7} opus");
        assert_eq!(
            card.over,
            [
                ("permission_mode", "Bypass".into(), "Accept edits".into()),
                ("effort", "Effort Max".into(), "Effort Medium".into()),
            ]
        );
        assert_eq!(
            card.rest,
            ["Access tree", "All tools", "New worktree", "Project demo"]
        );

        let project = json!({
            "project": "demo", "harness": "codex", "model": null, "effort": "high",
            "beyond": [{"setting": "harness", "wanted": "codex, default model",
                        "own": "claude, opus"}],
        });
        let card = of("update_project", &project.to_string()).unwrap();
        assert_eq!(card.title, "Run demo on more than this thread has?");
        assert_eq!(card.runs, "Codex \u{b7} default model");
        assert_eq!(card.over[0].1, "Codex \u{b7} default model");
        assert_eq!(card.over[0].2, "Claude Code \u{b7} opus");
        assert_eq!(card.rest, ["Effort High"]);
        assert!(of("add_project", &project.to_string()).is_some());
    }

    #[test]
    fn an_odd_or_oversized_question_gets_the_plain_card() {
        let odd = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut v = spawn();
            change(&mut v);
            of("spawn_thread", &v.to_string()).is_none()
        };
        assert!(odd(&|v| v["sneaky"] = json!("unshown")));
        assert!(odd(&|v| v["beyond"][0]["more"] = json!(1)));
        assert!(odd(&|v| v["beyond"][0]["setting"] = json!("secrets")));
        assert!(odd(&|v| v["beyond"] = json!([])));
        assert!(odd(&|v| v["harness"] = json!("other")));
        assert!(odd(&|v| v["tools"] = json!("all")));
        assert!(odd(&|v| v["task"] = json!("x".repeat(5_000))));
        assert!(odd(&|v| v["title"] = json!("x".repeat(300))));
        assert!(odd(&|v| v["model"] = json!("x".repeat(3_000))));
        assert!(odd(&|v| v["tools"] = json!(vec!["Read"; 500])));
        assert!(odd(&|v| v["task"] = serde_json::Value::Null));
        assert!(of("spawn_thread", "[1]").is_none());
        // Only Bunshn's own question, not a harness asking to run the tool.
        assert!(of("mcp__bunshn__spawn_thread", &spawn().to_string()).is_none());
    }

    #[test]
    fn only_the_task_has_lines_of_its_own() {
        const FAKE: &str = "x\nThis thread: Bypass\r\u{2028}y\tz";
        let flat = |s: &str| !s.contains(['\n', '\r', '\t', '\u{2028}']) && !s.contains("\\n");
        let mut v = spawn();
        for field in ["title", "project", "model", "access"] {
            v[field] = json!(FAKE);
        }
        v["tools"] = json!([FAKE]);
        v["task"] = json!("one\ntwo");
        v["beyond"] = json!([
            {"setting": "model", "wanted": format!("claude, {FAKE}"), "own": "claude, opus"},
            {"setting": "permission_mode", "wanted": format!("bypass {FAKE}"), "own": "plan"},
        ]);
        let card = of("spawn_thread", &v.to_string()).unwrap();
        let over = card.over.iter().flat_map(|(_, a, b)| [a, b]);
        for said in over.chain(&card.rest).chain([&card.title, &card.runs]) {
            assert!(flat(said), "{said:?}");
        }
        assert_eq!(card.task.as_deref(), Some("one\ntwo"));
    }

    #[test]
    fn a_task_the_server_cut_says_that_it_goes_on() {
        let cut = |task: String| {
            let mut v = spawn();
            v["task"] = json!(task);
            of("spawn_thread", &v.to_string()).unwrap().cut
        };
        assert!(cut(format!("{}\u{2026}", "a".repeat(4_000))));
        assert!(!cut("a".repeat(4_000)) && !cut("wait\u{2026}".into()));
    }
}
