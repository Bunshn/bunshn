//! What an agent may ask of the layout of the computer's app, as JSON: the one reader of it, for
//! the server, which refuses what is wrong and says why, and for the app, which does it.
//!
//! Only what is in [`Tool`] and [`SETTINGS`] can be changed. Permission mode, access, model,
//! shell, allow list, trust and a widget's rights are the user's alone, so there is no word for
//! them here.

use serde_json::{Value, json};

/// The most steps in one change.
pub const MAX_STEPS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Changes,
    Files,
    Terminal,
    SubThreads,
    Scratchpad,
    Preview,
    Code,
    Session,
    Activity,
}

impl Tool {
    pub const ALL: [Self; 9] = [
        Self::Changes,
        Self::Files,
        Self::Terminal,
        Self::SubThreads,
        Self::Scratchpad,
        Self::Preview,
        Self::Code,
        Self::Session,
        Self::Activity,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Changes => "changes",
            Self::Files => "files",
            Self::Terminal => "terminal",
            Self::SubThreads => "sub-threads",
            Self::Scratchpad => "scratchpad",
            Self::Preview => "preview",
            Self::Code => "code",
            Self::Session => "session",
            Self::Activity => "activity",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }
}

/// On which side of another group a new one goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Above,
    Under,
}

/// Where a tool goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// A tab in the section beside the chat.
    Beside,
    /// A tab in the group under the chat.
    Below,
    /// A tab in the group of this tool.
    With(Tool),
    /// A new group at the edge of this tool's.
    Split(Edge, Tool),
}

/// A setting that an agent may change, and the values it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    SideBySide(bool),
    WrapLines(bool),
    GroupThreads(GroupBy),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    State,
    Project,
    Computer,
    None,
}

impl GroupBy {
    pub const ALL: [Self; 4] = [Self::State, Self::Project, Self::Computer, Self::None];

    pub fn name(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Project => "project",
            Self::Computer => "computer",
            Self::None => "none",
        }
    }
}

/// Name, values.
pub const SETTINGS: [(&str, &str); 3] = [
    ("changes.side_by_side", "true or false"),
    ("changes.wrap_lines", "true or false"),
    ("threads.group", "state, project, computer or none"),
];

impl Setting {
    /// Its name and value, as `layout_read` gives them.
    pub fn told(self) -> (&'static str, Value) {
        match self {
            Self::SideBySide(on) => (SETTINGS[0].0, json!(on)),
            Self::WrapLines(on) => (SETTINGS[1].0, json!(on)),
            Self::GroupThreads(by) => (SETTINGS[2].0, json!(by.name())),
        }
    }

    fn read(name: &str, value: &Value) -> Result<Self, String> {
        let Some((_, values)) = SETTINGS.iter().find(|(n, _)| *n == name) else {
            let all: Vec<&str> = SETTINGS.iter().map(|(n, _)| *n).collect();
            return Err(format!(
                "no setting `{name}` that an agent may change; these are: {}. Permission mode, \
                 access, model, shell, what runs without asking, trust and a widget's rights are \
                 set by the user alone",
                all.join(", ")
            ));
        };
        let wrong = || format!("{name} takes {values}");
        let on = || value.as_bool().ok_or_else(wrong);
        Ok(match name {
            "changes.side_by_side" => Self::SideBySide(on()?),
            "changes.wrap_lines" => Self::WrapLines(on()?),
            _ => {
                let by = GroupBy::ALL
                    .into_iter()
                    .find(|g| Some(g.name()) == value.as_str());
                Self::GroupThreads(by.ok_or_else(wrong)?)
            }
        })
    }
}

/// The buttons, the drags and an agent all change the layout with these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Open the tool, or bring it to the front of its group.
    Open(Tool),
    /// Move it there, opening it if it is closed.
    Move(Tool, To),
    Close(Tool),
    Set(Setting),
}

/// `EphemeralEvent::ArrangeLayout`'s `change`: `{"steps": [..]}` as the agent gave them, or
/// `{"undo": true}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// All of them or none.
    Steps(Vec<Step>),
    /// Take back the last change that an agent made.
    Undo,
}

impl Change {
    pub fn read(text: &str) -> Result<Self, String> {
        let all: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        match all["undo"].as_bool() {
            Some(true) => Ok(Self::Undo),
            _ => steps(&all["steps"]).map(Self::Steps),
        }
    }
}

/// The `steps` of a `layout_change` call: objects with `do` (`open`, `move`, `close` or `set`),
/// `tool`, `to` (`beside`, `below`, `with`, `left`, `right`, `above` or `under`), `of` (the other
/// tool, for the last five), `setting` and `value`. The error says which step and why.
pub fn steps(all: &Value) -> Result<Vec<Step>, String> {
    let list = all.as_array().ok_or("steps: a list is needed")?;
    if list.is_empty() || list.len() > MAX_STEPS {
        return Err(format!("steps: 1 to {MAX_STEPS} are needed"));
    }
    let read = |(i, step): (usize, &Value)| one(step).map_err(|e| format!("steps[{i}]: {e}"));
    list.iter().enumerate().map(read).collect()
}

fn one(step: &Value) -> Result<Step, String> {
    let has = step.as_object().ok_or("an object is needed")?;
    let what = step["do"].as_str().unwrap_or_default();
    let may: &[&str] = match what {
        "open" | "close" => &["do", "tool"],
        "move" => &["do", "tool", "to", "of"],
        "set" => &["do", "setting", "value"],
        _ => return Err("`do` is open, move, close or set".into()),
    };
    if let Some(other) = has.keys().find(|k| !may.contains(&k.as_str())) {
        return Err(format!("`{what}` takes no `{other}`"));
    }
    let tool = |key: &str| {
        let name = step[key].as_str().unwrap_or_default();
        Tool::named(name).ok_or_else(|| {
            let all: Vec<&str> = Tool::ALL.iter().map(|t| t.name()).collect();
            format!("`{key}` is one of {}", all.join(", "))
        })
    };
    Ok(match what {
        "open" => Step::Open(tool("tool")?),
        "close" => Step::Close(tool("tool")?),
        "set" => Step::Set(Setting::read(
            step["setting"].as_str().unwrap_or_default(),
            &step["value"],
        )?),
        _ => {
            let moved = tool("tool")?;
            let edge = match step["to"].as_str().unwrap_or_default() {
                "beside" | "below" if has.contains_key("of") => {
                    return Err("`of` goes with with, left, right, above or under".into());
                }
                "beside" => return Ok(Step::Move(moved, To::Beside)),
                "below" => return Ok(Step::Move(moved, To::Below)),
                "with" => None,
                "left" => Some(Edge::Left),
                "right" => Some(Edge::Right),
                "above" => Some(Edge::Above),
                "under" => Some(Edge::Under),
                _ => {
                    return Err("`to` is beside, below, with, left, right, above or under".into());
                }
            };
            let of = tool("of")?;
            if of == moved {
                return Err("`of` is another tool than `tool`".into());
            }
            Step::Move(moved, edge.map_or(To::With(of), |e| To::Split(e, of)))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_read_and_wrong_ones_say_why() {
        let good = json!([
            {"do": "open", "tool": "files"},
            {"do": "move", "tool": "terminal", "to": "below"},
            {"do": "move", "tool": "changes", "to": "under", "of": "files"},
            {"do": "close", "tool": "sub-threads"},
            {"do": "set", "setting": "threads.group", "value": "project"},
        ]);
        let all = steps(&good).unwrap();
        assert_eq!(
            all,
            [
                Step::Open(Tool::Files),
                Step::Move(Tool::Terminal, To::Below),
                Step::Move(Tool::Changes, To::Split(Edge::Under, Tool::Files)),
                Step::Close(Tool::SubThreads),
                Step::Set(Setting::GroupThreads(GroupBy::Project)),
            ]
        );
        let sent = json!({ "steps": good }).to_string();
        assert_eq!(Change::read(&sent), Ok(Change::Steps(all)));
        assert_eq!(Change::read(r#"{"undo":true}"#), Ok(Change::Undo));
        assert!(Change::read("{}").is_err());

        for (step, why) in [
            (json!({"do": "hide", "tool": "files"}), "`do` is"),
            (json!({"do": "open", "tool": "chat"}), "`tool` is one of"),
            (
                json!({"do": "open", "tool": "files", "to": "below"}),
                "takes no `to`",
            ),
            (
                json!({"do": "move", "tool": "files", "to": "window"}),
                "`to` is",
            ),
            (
                json!({"do": "move", "tool": "files", "to": "with"}),
                "`of` is one of",
            ),
            (
                json!({"do": "move", "tool": "files", "to": "with", "of": "files"}),
                "another tool",
            ),
            (
                json!({"do": "set", "setting": "changes.wrap_lines", "value": "yes"}),
                "true or false",
            ),
            (json!(3), "an object"),
        ] {
            let e = steps(&json!([step])).unwrap_err();
            assert!(e.starts_with("steps[0]: ") && e.contains(why), "{e}");
        }
        assert!(steps(&json!([])).is_err());
    }

    #[test]
    fn what_only_the_user_sets_is_refused() {
        for name in [
            "permission_mode",
            "access",
            "message_box.model",
            "terminal.shell",
            "allowed",
            "trust",
            "widget.rights",
        ] {
            let step = json!([{"do": "set", "setting": name, "value": true}]);
            assert!(
                steps(&step).unwrap_err().contains("by the user alone"),
                "{name}"
            );
        }
    }
}
