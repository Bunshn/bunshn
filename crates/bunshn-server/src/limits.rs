//! What a thread that an agent started may do at most: its permission mode, its access and its
//! tools (`Thread.tools`). Bunshn's own tools and the shared ones are held back here on the
//! server, a harness's built-in ones by its adapter.

use bunshn_client::choices::nearest_level;
use bunshn_protocol::{
    AgentAccess, ChildEffort, Effort, HarnessModel, PermissionMode, ProtoError, Provider, Thread,
};
use serde::Serialize;

use crate::store::bad;

/// Files changed, commands run, the web read: the built-in tools of every harness.
pub const BUILT_IN: [&str; 3] = ["edit", "shell", "web"];
/// The server asks the user about these itself, so harnesses do not. They are no reading tools.
const ASK_THEMSELVES: [&str; 4] = [
    "add_mcp_server",
    "set_mcp_server",
    "remove_mcp_server",
    "remove_project",
];

/// Whether a thread with these limits may use `tool`: one of `BUILT_IN`, or a tool of Bunshn's
/// MCP server.
pub fn permits(tools: Option<&[String]>, tool: &str) -> bool {
    let Some(tools) = tools else { return true };
    let has = |name: &str| tools.iter().any(|t| t == name);
    if BUILT_IN.contains(&tool) || ASK_THEMSELVES.contains(&tool) {
        has(tool)
    } else if tool.ends_with("_command") {
        has("shell")
    } else if let Some((server, _)) = tool.split_once("__") {
        has(tool) || has(&format!("{server}__*"))
    } else {
        crate::mcp::is_free_tool(tool) || has(tool)
    }
}

/// Whether the harness can hold its built-in tools to these limits.
pub fn fits(provider: Provider, tools: Option<&[String]>) -> Result<(), String> {
    if tools.is_none() {
        return Ok(());
    }
    match provider {
        Provider::ClaudeCode | Provider::OpenCode => Ok(()),
        // Codex reads and edits through its shell; only its sandbox tells them apart.
        Provider::Codex if permits(tools, "edit") == permits(tools, "shell") => Ok(()),
        Provider::Codex => {
            Err("Codex cannot tell edit and shell apart: give both of them or neither".into())
        }
        Provider::Grok => Err("Grok cannot be held to a list of tools".into()),
        Provider::Antigravity => Err("Antigravity cannot be held to a list of tools".into()),
    }
}

/// `t`, then its parent, and so on to the top of its tree.
pub fn upward<'a>(threads: &'a [Thread], t: &'a Thread) -> impl Iterator<Item = &'a Thread> {
    let above = |t: &&Thread| {
        let parent = t.parent_id.as_ref()?;
        threads.iter().find(|x| &x.id == parent)
    };
    std::iter::successors(Some(t), above).take(threads.len() + 1)
}

/// Whether a command surely only reads in its folder, so that Auto need not ask where no reviewer
/// does the judging. What is not plain words (quotes, pipes, redirects, variables, lists) is not
/// sure, and neither is `git`, which starts whatever programs the repository's settings name.
pub fn only_reads(command: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || " _./\\-=+".contains(c);
    if !command.chars().all(plain) {
        return false;
    }
    // A shell drops a backslash: `\.\./x` is `../x`. On Windows it is in most paths.
    if command.contains(if cfg!(windows) { "\\." } else { "\\" }) {
        return false;
    }
    let mut words = command.split(' ').filter(|w| !w.is_empty());
    let known = ["ls", "pwd", "cat", "head", "tail", "wc", "grep", "rg"];
    let known = words.next().is_some_and(|w| known.contains(&w));
    // Options that write a file or run a program, and what is outside of the folder.
    let risky = |w: &str| {
        ["--pre", "--hostname-bin"].iter().any(|o| w.starts_with(o))
            || ["..", "\\\\", "=/", "=\\"].iter().any(|o| w.contains(o))
            || w.starts_with(['/', '\\'])
            // A path that is written onto its option.
            || w.starts_with('-') && w.contains(['/', '\\'])
    };
    known && !words.any(risky)
}

/// What a thread may do without the user.
pub struct Limits<'a> {
    pub provider: Provider,
    pub mode: PermissionMode,
    pub access: AgentAccess,
    pub tools: Option<&'a [String]>,
}

impl<'a> Limits<'a> {
    pub fn of(t: &'a Thread, access: AgentAccess) -> Self {
        Self {
            provider: t.provider,
            mode: t.permission_mode,
            access,
            tools: t.tools.as_deref(),
        }
    }

    /// What of these goes beyond `own`, in words.
    pub fn beyond(&self, own: &Limits) -> Option<&'static str> {
        if self.mode.rank() > own.mode.rank() {
            return Some("a wider permission mode");
        }
        if rank(self.provider, self.mode) > rank(own.provider, own.mode) {
            return Some(
                "a wider permission mode (Antigravity edits files without asking in default mode)",
            );
        }
        // The levels are declared from the narrowest to the widest.
        if self.access as u8 > own.access as u8 {
            return Some("a wider access");
        }
        let more = match self.tools {
            None => own.tools.is_some(),
            Some(tools) => tools.iter().any(|t| !permits(own.tools, t)),
        };
        more.then_some("more tools")
    }
}

/// What `spawn_thread` asks for its child; `None` is what the parent has (of `access`, the
/// default; of `model`, that of another harness).
#[derive(Default)]
pub struct ChildSetup {
    pub provider: Option<Provider>,
    /// `default`: the harness's default model.
    pub model: Option<String>,
    pub mode: Option<PermissionMode>,
    pub access: Option<AgentAccess>,
    pub tools: Option<Vec<String>>,
    /// `Some(None)`: the model's default.
    pub effort: Option<Option<Effort>>,
    pub extra: bool,
}

/// One setting of a new thread that goes beyond what the agent has or may give by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Beyond {
    pub setting: &'static str,
    pub wanted: String,
    pub own: String,
    /// Of `own`, where a setting has an order.
    #[serde(skip)]
    pub rank: Option<u8>,
}

/// Whether the user, who said yes to `shown`, said yes to all of `now`: nothing new, and nothing
/// that the agent's own has since fallen below.
pub fn covered(shown: &[Beyond], now: &[Beyond]) -> bool {
    now.iter().all(|n| {
        let mut shown = shown.iter();
        shown.any(|s| {
            (s.setting, &s.wanted) == (n.setting, &n.wanted)
                && match (s.rank, n.rank) {
                    (Some(was), Some(is)) => is >= was,
                    _ => s.own == n.own,
                }
        })
    })
}

pub fn effort_word(e: Effort) -> &'static str {
    match e {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::XHigh => "xhigh",
        Effort::Max => "max",
    }
}

/// What an effort that is not known counts as.
const UNKNOWN_EFFORT: Effort = Effort::Medium;

/// What runs for `wanted` on `model`; `None`: it has no levels.
fn on(model: Option<&HarnessModel>, wanted: Effort) -> Option<Effort> {
    nearest_level(wanted, model.and_then(|m| m.efforts.as_deref()))
}

fn default_of(model: Option<&HarnessModel>) -> Effort {
    model
        .and_then(|m| m.default_effort)
        .unwrap_or(UNKNOWN_EFFORT)
}

/// How hard a thread thinks: its own level, and the most it may hand on, which is all there is
/// while an extra mode replaces its effort.
pub fn own_effort(
    effort: Option<Effort>,
    extra_on: bool,
    model: Option<&HarnessModel>,
) -> (Effort, Effort) {
    let level = match effort {
        Some(e) => on(model, e).unwrap_or(UNKNOWN_EFFORT),
        None => default_of(model),
    };
    let replaced = extra_on && replaces_effort(model);
    (level, if replaced { Effort::Max } else { level })
}

pub fn replaces_effort(model: Option<&HarnessModel>) -> bool {
    model
        .and_then(|m| m.extra.as_ref())
        .is_some_and(|x| x.replaces_effort)
}

/// A model name that carries an effort or a mode of its own would go round the card.
pub fn check_model_name(model: &str) -> Result<(), String> {
    const HIDDEN: [&str; 10] = [
        "none",
        "minimal",
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "ultra",
        "persistent",
        "ultracode",
    ];
    if model.len() > crate::store::MAX_MODEL {
        return Err("that model name is too long".into());
    }
    let lower = model.to_lowercase();
    let tail = lower.trim().trim_end_matches([')', ']']);
    let tail = tail.rsplit([':', '@', '(', '[']).next().unwrap_or_default();
    let hidden = tail.len() < lower.trim().len() && HIDDEN.contains(&tail.trim());
    if model.contains('#') || hidden {
        return Err(
            "give the model's name alone: effort and extra_mode have parameters of their own"
                .into(),
        );
    }
    Ok(())
}

fn lower(a: Effort, b: Effort) -> Effort {
    if (a as u8) < (b as u8) { a } else { b }
}

/// What the server knows that a check needs.
#[derive(Default)]
pub struct Facts<'a> {
    pub parent_model: Option<&'a HarnessModel>,
    /// Of what the child would run on.
    pub child_model: Option<&'a HarnessModel>,
    /// The parent's extra mode is on.
    pub parent_extra: bool,
    pub children: ChildEffort,
    /// The child's harness and model are the parent's, or the user said that they want them.
    pub wanted_model: bool,
}

/// What a child starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub provider: Provider,
    pub model: Option<String>,
    pub mode: PermissionMode,
    pub access: Option<AgentAccess>,
    pub tools: Option<Vec<String>>,
    pub effort: Option<Effort>,
    pub extra: bool,
    pub beyond: Vec<Beyond>,
}

/// [`PermissionMode::rank`] by what the harness really does: Antigravity edits files without asking
/// in Default too.
fn rank(provider: Provider, mode: PermissionMode) -> u8 {
    match (provider, mode) {
        (Provider::Antigravity, PermissionMode::Default) => PermissionMode::AcceptEdits.rank(),
        _ => mode.rank(),
    }
}

/// Whether an agent in `me` may give a thread that runs `was` the harness `to`; its mode stays.
pub fn may_switch(
    me: &Thread,
    was: (Provider, PermissionMode),
    to: Provider,
) -> Result<(), String> {
    let own = rank(me.provider, me.permission_mode);
    if rank(to, was.1) > own.max(rank(was.0, was.1)) {
        return Err(
            "Antigravity edits files without asking in default mode, which you cannot do: \
             choose another harness, or ask the user to switch the main thread"
                .into(),
        );
    }
    Ok(())
}

impl ChildSetup {
    /// The harness and model the child would run on.
    pub fn runs(&self, parent: &Thread) -> (Provider, Option<String>) {
        let provider = self.provider.unwrap_or(parent.provider);
        let model = match self.model.as_deref() {
            Some("default") => None,
            Some(m) => Some(m.to_owned()),
            None => parent.model.clone().filter(|_| provider == parent.provider),
        };
        (provider, model)
    }

    /// What the child starts with and where that goes beyond the parent, or why it cannot be.
    pub fn check(
        &self,
        parent: &Thread,
        access: AgentAccess,
        facts: &Facts,
    ) -> Result<Plan, ProtoError> {
        let (provider, model) = self.runs(parent);
        if let Some(m) = &self.model {
            check_model_name(m).map_err(bad)?;
        }
        let own = parent.tools.as_deref();
        for t in self.tools.iter().flatten() {
            if !crate::mcp::is_tool(t) {
                return Err(bad(format!("unknown tool {t} in tools")));
            }
        }
        let tools = self.tools.as_deref().or(own);
        fits(provider, tools).map_err(bad)?;
        let mut beyond = Vec::new();
        let mut over = |setting, wanted: String, own: String, rank| {
            beyond.push(Beyond {
                setting,
                wanted,
                own,
                rank,
            });
        };
        let named = |provider, model: Option<&str>| {
            let harness = crate::mcp::harness_str(provider);
            format!("{harness}, {}", model.unwrap_or("default model"))
        };
        if !facts.wanted_model {
            let setting = if provider == parent.provider {
                "model"
            } else {
                "harness"
            };
            let mine = named(parent.provider, parent.model.as_deref());
            over(setting, named(provider, model.as_deref()), mine, None);
        }
        let mode = self.mode.unwrap_or(parent.permission_mode);
        let mine = rank(parent.provider, parent.permission_mode);
        let mode_word = crate::mcp::mode_str;
        if mode.rank() > parent.permission_mode.rank() || rank(provider, mode) > mine {
            let mut wanted = mode_word(mode).to_owned();
            if mode.rank() <= parent.permission_mode.rank() {
                wanted += " (Antigravity edits files without asking in default mode)";
            }
            let was = mode_word(parent.permission_mode).to_owned();
            over("permission_mode", wanted, was, Some(mine));
        }
        // A child that is given none has `Tree`.
        let given = self.access.unwrap_or(AgentAccess::Tree);
        // The levels are declared from the narrowest to the widest.
        if given as u8 > access as u8 {
            let word = |a| crate::mcp::access_str(a).to_owned();
            over("access", word(given), word(access), Some(access as u8));
        }
        if self.tools.iter().flatten().any(|t| !permits(own, t)) {
            let list = |l: Option<&[String]>| l.map_or_else(|| "all".into(), |l| l.join(", "));
            over("tools", list(tools), list(own), None);
        }
        if self.extra {
            if facts.child_model.is_none_or(|m| m.extra.is_none()) {
                return Err(bad(
                    "extra_mode: this model has none, or Bunshn does not know yet that it has one",
                ));
            }
            if tools.is_some() {
                return Err(bad("extra_mode: not for a child held to a list of tools"));
            }
            if !facts.parent_extra {
                over("extra_mode", "on".into(), "off".into(), Some(0));
            }
        }
        let (level, cap) = own_effort(parent.effort, facts.parent_extra, facts.parent_model);
        let child = facts.child_model;
        let effort = on(
            child,
            match self.effort {
                Some(Some(e)) => e,
                Some(None) => default_of(child),
                None => match facts.children {
                    ChildEffort::ModelDefault => lower(default_of(child), cap),
                    ChildEffort::Parent => level,
                },
            },
        );
        let replaced = self.extra && replaces_effort(child);
        let runs = if replaced { Some(Effort::Max) } else { effort };
        if let Some(runs) = runs.filter(|e| *e as u8 > cap as u8) {
            let (runs, own) = (effort_word(runs), effort_word(cap));
            over("effort", runs.into(), own.into(), Some(cap as u8));
        }
        Ok(Plan {
            provider,
            model,
            mode,
            access: self.access,
            tools: self.tools.clone(),
            effort,
            extra: self.extra,
            beyond,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use bunshn_protocol::{
        EffortLevel, ExtraMode, ProjectId, ThreadId, ThreadOrigin, ThreadStatus, Workspace,
    };

    use super::*;

    /// A parent with a child and a grandchild, side chats about it and its child, and a fork of
    /// the first side chat.
    pub(crate) fn family() -> Vec<Thread> {
        use ThreadOrigin::{Agent, Fork, Side, Spawn};
        [
            ("parent", None),
            ("child", Some(("parent", Spawn))),
            ("grandchild", Some(("child", Agent))),
            ("side", Some(("parent", Side))),
            ("side-fork", Some(("side", Fork))),
            ("side-of-child", Some(("child", Side))),
        ]
        .into_iter()
        .map(|(id, from)| Thread {
            id: ThreadId(id.into()),
            project_id: ProjectId("p".into()),
            title: id.into(),
            created_at: 0,
            updated_at: 0,
            status: ThreadStatus::Idle,
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
            parent_id: from.map(|(parent, _)| ThreadId(parent.into())),
            origin: from.map(|(_, origin)| origin),
            workspace: Workspace::Main,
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
        })
        .collect()
    }

    #[test]
    fn limits_beyond_ones_own() {
        use AgentAccess::{All, Project, Tree};
        use PermissionMode::{BypassPermissions, Default, Plan};
        let list = |l: &[&str]| l.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
        let (few, more) = (list(&["shell"]), list(&["shell", "web"]));
        let beyond = |of: (_, _, Option<&Vec<String>>), own: (_, _, Option<&Vec<String>>)| {
            let limits = |(mode, access, tools): (_, _, Option<&Vec<String>>)| {
                let mut t = family().remove(0);
                t.permission_mode = mode;
                t.tools = tools.cloned();
                (t, access)
            };
            let ((of, a), (own, b)) = (limits(of), limits(own));
            Limits::of(&of, a).beyond(&Limits::of(&own, b))
        };
        let me = (Default, Project, Some(&few));
        assert_eq!(beyond(me, me), None);
        assert_eq!(beyond((Plan, Tree, Some(&few)), me), None);
        assert_eq!(beyond((Plan, Tree, Some(&vec![])), me), None);
        let mode = Some("a wider permission mode");
        assert_eq!(beyond((BypassPermissions, Tree, Some(&few)), me), mode);
        assert_eq!(
            beyond((Default, All, Some(&few)), me),
            Some("a wider access")
        );
        // One without a list has every tool.
        for tools in [None, Some(&more)] {
            assert_eq!(beyond((Default, Tree, tools), me), Some("more tools"));
            assert_eq!(beyond((Default, Tree, tools), (Default, Tree, None)), None);
        }
        // In Default, Antigravity does what others do in Accept edits.
        let with = |provider, mode| Limits {
            provider,
            mode,
            access: Tree,
            tools: None,
        };
        let agy = with(Provider::Antigravity, Default);
        let more = agy.beyond(&with(Provider::ClaudeCode, Default));
        assert!(more.is_some_and(|m| m.contains("Antigravity")));
        let edits = with(Provider::ClaudeCode, PermissionMode::AcceptEdits);
        assert_eq!(agy.beyond(&edits), None);
        assert_eq!(agy.beyond(&agy), None);
    }

    #[test]
    fn an_antigravity_child_edits_no_more_than_its_parent() {
        use PermissionMode::{AcceptEdits, BypassPermissions, Default, Plan};
        use Provider::{Antigravity, ClaudeCode};
        let ok = |own: (Provider, PermissionMode), child, mode| {
            let mut parent = family().remove(0);
            (parent.provider, parent.permission_mode) = own;
            let setup = ChildSetup {
                provider: child,
                mode,
                ..ChildSetup::default()
            };
            setup
                .check(&parent, AgentAccess::Tree, &wanted())
                .is_ok_and(|p| p.beyond.is_empty())
        };
        let agy = Some(Antigravity);
        // In Default, said or inherited, it would edit without asking.
        assert!(!ok((ClaudeCode, Default), agy, None));
        assert!(!ok((ClaudeCode, Default), agy, Some(Default)));
        assert!(!ok((ClaudeCode, Plan), agy, Some(Default)));
        assert!(ok((ClaudeCode, Default), agy, Some(Plan)));
        assert!(ok((ClaudeCode, Plan), agy, None));
        for mode in [AcceptEdits, BypassPermissions] {
            assert!(ok((ClaudeCode, mode), agy, None));
            assert!(ok((ClaudeCode, mode), agy, Some(Default)));
        }
        // One of its own kind has the same, and still gives no wider mode by name.
        assert!(ok((Antigravity, Default), None, None));
        assert!(ok((Antigravity, Default), Some(ClaudeCode), None));
        assert!(!ok((Antigravity, Default), None, Some(AcceptEdits)));
    }

    #[test]
    fn a_switch_to_antigravity_gives_no_more_than_the_agent_has() {
        use PermissionMode::{AcceptEdits, Auto, BypassPermissions, Default, Plan};
        use Provider::{Antigravity, ClaudeCode, Codex};
        let ok = |own: (Provider, PermissionMode), was, to| {
            let mut me = family().remove(0);
            (me.provider, me.permission_mode) = own;
            may_switch(&me, was, to).is_ok()
        };
        for mode in [Plan, Default] {
            assert!(!ok((ClaudeCode, mode), (Codex, Default), Antigravity));
            // These do there what they did before.
            for was in [Plan, AcceptEdits, Auto, BypassPermissions] {
                assert!(ok((ClaudeCode, mode), (Codex, was), Antigravity));
            }
            assert!(ok((ClaudeCode, mode), (Antigravity, Default), Antigravity));
            assert!(ok((ClaudeCode, mode), (Antigravity, Default), Codex));
        }
        assert!(ok((ClaudeCode, AcceptEdits), (Codex, Default), Antigravity));
        assert!(ok((Antigravity, Default), (Codex, Default), Antigravity));
    }

    #[test]
    fn only_plain_reading_commands_pass() {
        for yes in [
            "ls -la src",
            "head -n 5 src/a.rs",
            "rg --max-count=3 foo src",
            "rg -n foo src/a.rs",
        ] {
            assert!(only_reads(yes), "{yes}");
        }
        for no in [
            "",
            "rm -rf x",
            "git push",
            "git status",
            "git diff",
            "cat a,b",
            r"cat a,\\host\share\x",
            r"cat a\\b",
            r"rg --file=\x y",
            "grep -f/etc/passwd x",
            r"grep -f\x y",
            r"cat \.\./secret",
            r"cat a/.\./.\./secret",
            "git -c a=b status",
            "ls; rm x",
            "ls\nrm x",
            "cat a > b",
            "cat $HOME",
            "cat ../secret",
            "cat /etc/passwd",
            "cat ~/.ssh/id",
            "git diff --output=x",
            "rg --pre=sh x",
            "lsof",
        ] {
            assert!(!only_reads(no), "{no}");
        }
    }

    #[test]
    fn a_list_of_tools_leaves_only_what_it_names() {
        let list = |l: &[&str]| l.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
        let some = list(&["shell", "docs__*", "mail__read"]);
        let some = Some(&some[..]);
        for yes in [
            "shell",
            "run_command",
            "read_thread",
            "docs__find",
            "docs__*",
            "mail__read",
        ] {
            assert!(permits(some, yes), "{yes}");
        }
        for no in [
            "edit",
            "web",
            "spawn_thread",
            "remove_project",
            "add_mcp_server",
            "mail__send",
            "mail__*",
        ] {
            assert!(!permits(some, no), "{no}");
            assert!(permits(None, no), "{no}");
        }
        assert!(!permits(Some(&[]), "run_command"));
        assert!(fits(Provider::ClaudeCode, some).is_ok());
        assert!(fits(Provider::Codex, some).is_err());
        assert!(fits(Provider::Codex, Some(&list(&["edit", "shell"]))).is_ok());
        assert!(fits(Provider::Codex, Some(&[])).is_ok());
        assert!(fits(Provider::Grok, Some(&[])).is_err());
        assert!(fits(Provider::Grok, None).is_ok());
        assert!(fits(Provider::Antigravity, Some(&[])).is_err());
        assert!(fits(Provider::Antigravity, None).is_ok());
    }

    fn wanted() -> Facts<'static> {
        Facts {
            wanted_model: true,
            ..Facts::default()
        }
    }

    fn model(efforts: &[Effort], default: Option<Effort>, extra: Option<bool>) -> HarnessModel {
        let level = |e: &Effort| EffortLevel {
            effort: *e,
            word: String::new(),
        };
        HarnessModel {
            id: "m".into(),
            name: "M".into(),
            efforts: Some(efforts.iter().map(level).collect()),
            default_effort: default,
            extra: extra.map(|replaces_effort| ExtraMode {
                name: "X".into(),
                note: String::new(),
                replaces_effort,
            }),
        }
    }

    const ALL: [Effort; 5] = [
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::XHigh,
        Effort::Max,
    ];

    fn said(beyond: &[Beyond]) -> Vec<(&str, &str, &str)> {
        beyond
            .iter()
            .map(|b| (b.setting, b.wanted.as_str(), b.own.as_str()))
            .collect()
    }

    /// The design's table of what an agent may ask for.
    #[test]
    fn what_a_child_may_ask_for() {
        use PermissionMode::{BypassPermissions, Plan};
        let list = |l: &[&str]| Some(l.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>());
        let mut parent = family().remove(0);
        parent.effort = Some(Effort::Medium);
        parent.tools = list(&["shell", "spawn_thread"]);
        let all = model(&ALL, Some(Effort::Medium), Some(false));
        let check = |setup: ChildSetup, wanted_model| {
            let facts = Facts {
                parent_model: Some(&all),
                child_model: Some(&all),
                wanted_model,
                ..Facts::default()
            };
            setup.check(&parent, AgentAccess::Project, &facts)
        };
        let ask = ChildSetup::default;
        // The same or less starts.
        for setup in [
            ask(),
            ChildSetup {
                mode: Some(Plan),
                access: Some(AgentAccess::Tree),
                tools: list(&["shell"]),
                effort: Some(Some(Effort::Low)),
                ..ask()
            },
            ChildSetup {
                effort: Some(None),
                ..ask()
            },
        ] {
            assert_eq!(said(&check(setup, true).unwrap().beyond), []);
        }
        for (setup, want) in [
            (
                ChildSetup {
                    mode: Some(BypassPermissions),
                    ..ask()
                },
                ("permission_mode", "bypass", "default"),
            ),
            (
                ChildSetup {
                    access: Some(AgentAccess::All),
                    ..ask()
                },
                ("access", "all", "project"),
            ),
            (
                ChildSetup {
                    tools: list(&["shell", "web"]),
                    ..ask()
                },
                ("tools", "shell, web", "shell, spawn_thread"),
            ),
            (
                ChildSetup {
                    effort: Some(Some(Effort::High)),
                    ..ask()
                },
                ("effort", "high", "medium"),
            ),
        ] {
            assert_eq!(said(&check(setup, true).unwrap().beyond), [want]);
        }
        // Another harness or model that the user did not name.
        let other = |model: Option<&str>, provider| ChildSetup {
            provider,
            model: model.map(str::to_owned),
            ..ask()
        };
        let mut free = parent.clone();
        free.tools = None;
        let codex = other(None, Some(Provider::Codex));
        let facts = Facts::default();
        let plan = codex.check(&free, AgentAccess::Tree, &facts).unwrap();
        assert_eq!(
            said(&plan.beyond),
            [("harness", "codex, default model", "claude, default model")]
        );
        let plan = other(Some("opus"), None).check(&free, AgentAccess::Tree, &facts);
        let plan = plan.unwrap();
        assert_eq!(
            said(&plan.beyond),
            [("model", "claude, opus", "claude, default model")]
        );
        assert_eq!(plan.model.as_deref(), Some("opus"));
        let named = other(Some("opus"), None).check(&free, AgentAccess::Tree, &wanted());
        assert_eq!(said(&named.unwrap().beyond), []);
        // Naming a model does not cover what else goes beyond.
        let more = ChildSetup {
            effort: Some(Some(Effort::Max)),
            ..other(Some("opus"), None)
        };
        let more = more.check(&free, AgentAccess::Tree, &wanted()).unwrap();
        assert_eq!(said(&more.beyond), [("effort", "max", "medium")]);
        // Refused.
        for setup in [
            ChildSetup {
                tools: list(&["nonsense"]),
                ..ask()
            },
            other(None, Some(Provider::Grok)),
            other(Some("x#persistent"), None),
            other(Some("gpt:high"), None),
            other(Some("gpt (xhigh)"), None),
            other(Some(&"m".repeat(300)), None),
        ] {
            assert!(check(setup, true).is_err());
        }
    }

    /// The design's table of what a child gets for harness, model and effort.
    #[test]
    fn the_effort_of_a_child() {
        use ChildEffort::{ModelDefault, Parent};
        use Effort::{High, Low, Max, Medium, XHigh};
        let high = model(&ALL, Some(High), None);
        let replaces = model(&ALL, Some(Medium), Some(true));
        let two = model(&[High, Max], Some(High), None);
        let none = model(&[], None, None);
        let run = |own: Option<Effort>,
                   on: bool,
                   mine: Option<&HarnessModel>,
                   child: Option<&HarnessModel>,
                   asked: Option<Option<Effort>>,
                   children| {
            let mut parent = family().remove(0);
            parent.effort = own;
            let setup = ChildSetup {
                effort: asked,
                ..ChildSetup::default()
            };
            let facts = Facts {
                parent_model: mine,
                child_model: child,
                parent_extra: on,
                children,
                wanted_model: true,
            };
            let plan = setup.check(&parent, AgentAccess::Tree, &facts).unwrap();
            let beyond = plan
                .beyond
                .first()
                .map(|b| (b.wanted.clone(), b.own.clone()));
            (plan.effort, beyond)
        };
        let h = Some(&high);
        let over = |w: &str, o: &str| Some((w.to_owned(), o.to_owned()));
        // Not named: the model's default, never above the parent's.
        assert_eq!(
            run(Some(Low), false, h, h, None, ModelDefault),
            (Some(Low), None)
        );
        assert_eq!(
            run(Some(Max), false, h, h, None, ModelDefault),
            (Some(High), None)
        );
        assert_eq!(run(Some(Max), false, h, h, None, Parent), (Some(Max), None));
        // At Default the parent counts by its model's default, and as Medium if unknown.
        assert_eq!(run(None, false, h, h, None, Parent), (Some(High), None));
        assert_eq!(
            run(None, false, None, None, None, ModelDefault),
            (Some(Medium), None)
        );
        assert_eq!(
            run(None, false, None, h, None, ModelDefault),
            (Some(Medium), None)
        );
        // Named: asks when above.
        assert_eq!(
            run(Some(High), false, h, h, Some(Some(Low)), ModelDefault),
            (Some(Low), None)
        );
        assert_eq!(
            run(Some(Medium), false, h, h, Some(Some(XHigh)), ModelDefault),
            (Some(XHigh), over("xhigh", "medium"))
        );
        assert_eq!(
            run(Some(Low), false, h, h, Some(None), ModelDefault),
            (Some(High), over("high", "low"))
        );
        assert_eq!(
            run(Some(Low), false, h, None, Some(None), ModelDefault),
            (Some(Medium), over("medium", "low"))
        );
        // What would really run counts.
        let t = Some(&two);
        assert_eq!(
            run(Some(XHigh), false, h, t, Some(Some(XHigh)), Parent),
            (Some(High), None)
        );
        assert_eq!(
            run(Some(Low), false, h, t, None, ModelDefault),
            (Some(High), over("high", "low"))
        );
        assert_eq!(
            run(Some(Low), false, h, Some(&none), Some(Some(Max)), Parent),
            (None, None)
        );
        // An extra mode that replaces the effort counts as Max, for the effort only.
        let r = Some(&replaces);
        assert_eq!(
            run(Some(Low), true, r, h, Some(Some(Max)), ModelDefault),
            (Some(Max), None)
        );
        assert_eq!(run(Some(Low), true, r, h, None, Parent), (Some(Low), None));
    }

    #[test]
    fn the_extra_mode_of_a_child() {
        let mut parent = family().remove(0);
        parent.effort = Some(Effort::Max);
        let (with, without) = (model(&ALL, None, Some(false)), model(&ALL, None, None));
        let replaces = model(&ALL, None, Some(true));
        let extra = |parent: &Thread, model: Option<&HarnessModel>, on| {
            let setup = ChildSetup {
                extra: true,
                ..ChildSetup::default()
            };
            let facts = Facts {
                child_model: model,
                parent_extra: on,
                wanted_model: true,
                ..Facts::default()
            };
            setup.check(parent, AgentAccess::Tree, &facts)
        };
        let off = extra(&parent, Some(&with), false).unwrap();
        assert!(off.extra);
        assert_eq!(said(&off.beyond), [("extra_mode", "on", "off")]);
        assert_eq!(said(&extra(&parent, Some(&with), true).unwrap().beyond), []);
        assert!(extra(&parent, Some(&without), true).is_err());
        assert!(extra(&parent, None, true).is_err());
        let mut listed = parent.clone();
        listed.tools = Some(vec!["shell".into()]);
        assert!(extra(&listed, Some(&with), true).is_err());
        // One that runs at the highest effort asks for that too.
        parent.effort = Some(Effort::Low);
        let plan = extra(&parent, Some(&replaces), false).unwrap();
        let want = [("extra_mode", "on", "off"), ("effort", "max", "low")];
        assert_eq!(said(&plan.beyond), want);
        // Never unasked.
        let plan = ChildSetup::default().check(
            &parent,
            AgentAccess::Tree,
            &Facts {
                child_model: Some(&with),
                parent_extra: true,
                ..wanted()
            },
        );
        assert!(!plan.unwrap().extra);
    }

    #[test]
    fn a_yes_covers_only_what_was_shown() {
        let b = |setting, wanted: &str, own: &str, rank| Beyond {
            setting,
            wanted: wanted.into(),
            own: own.into(),
            rank,
        };
        let shown = [
            b("effort", "max", "medium", Some(1)),
            b("harness", "codex", "claude", None),
        ];
        assert!(covered(&shown, &shown));
        assert!(covered(&shown, &shown[..1]));
        assert!(covered(&shown, &[b("effort", "max", "high", Some(2))]));
        assert!(!covered(&shown, &[b("effort", "max", "low", Some(0))]));
        assert!(!covered(&shown, &[b("effort", "xhigh", "medium", Some(1))]));
        assert!(!covered(&shown, &[b("access", "all", "tree", Some(1))]));
        assert!(!covered(&shown, &[b("harness", "codex", "grok", None)]));
    }
}
