//! What a thread that an agent started may do at most: its permission mode, its access and its
//! tools (`Thread.tools`). Bunshn's own tools and the shared ones are held back here on the
//! server, a harness's built-in ones by its adapter.

use bunshn_protocol::{AgentAccess, PermissionMode, ProtoError, Provider, Thread};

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
/// does the judging. What is not plain words (quotes, pipes, redirects, variables) is not sure.
pub fn only_reads(command: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || " _./\\-=,+~".contains(c);
    if !command.chars().all(plain) {
        return false;
    }
    let mut words = command.split(' ').filter(|w| !w.is_empty());
    let known = match words.next() {
        Some("git") => matches!(words.next(), Some("status" | "diff" | "log" | "show")),
        Some(w) => ["ls", "pwd", "cat", "head", "tail", "wc", "grep", "rg"].contains(&w),
        None => false,
    };
    // Options that write a file or run a program, and what is outside of the folder.
    let risky = |w: &str| {
        [
            "--output",
            "--ext-diff",
            "--textconv",
            "--pre",
            "--hostname-bin",
        ]
        .iter()
        .any(|o| w.starts_with(o))
            || w.contains("..")
            || w.starts_with(['/', '\\', '~'])
            || w.contains("=/")
            || w.contains("=~")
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
    pub model: Option<String>,
    pub mode: Option<PermissionMode>,
    pub access: Option<AgentAccess>,
    pub tools: Option<Vec<String>>,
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
    /// Refuse what the parent does not have itself.
    pub fn check(&self, parent: &Thread, access: AgentAccess) -> Result<(), ProtoError> {
        if self
            .mode
            .is_some_and(|m| m.rank() > parent.permission_mode.rank())
        {
            return Err(bad("a child cannot have a wider permission mode than you"));
        }
        let provider = self.provider.unwrap_or(parent.provider);
        let mode = self.mode.unwrap_or(parent.permission_mode);
        if rank(provider, mode) > rank(parent.provider, parent.permission_mode) {
            return Err(bad(
                "Antigravity edits files without asking in default mode, which you cannot do: \
                 start it with permission_mode plan, or use another harness",
            ));
        }
        // The levels are declared from the narrowest to the widest.
        if self.access.is_some_and(|a| a as u8 > access as u8) {
            return Err(bad("a child cannot have a wider access than you"));
        }
        let own = parent.tools.as_deref();
        for t in self.tools.iter().flatten() {
            if !crate::mcp::is_tool(t) {
                return Err(bad(format!("unknown tool {t} in tools")));
            }
            if !permits(own, t) {
                return Err(bad(format!("a child cannot have {t}: you do not have it")));
            }
        }
        let tools = self.tools.as_deref().or(own);
        fits(provider, tools).map_err(bad)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use bunshn_protocol::{ProjectId, ThreadId, ThreadOrigin, ThreadStatus, Workspace};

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
            setup.check(&parent, AgentAccess::Tree).is_ok()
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
            "git status --short",
            "ls -la src",
            "git show HEAD~1",
            "rg -n foo src/a.rs",
        ] {
            assert!(only_reads(yes), "{yes}");
        }
        for no in [
            "",
            "rm -rf x",
            "git push",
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
}
