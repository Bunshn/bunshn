//! What a thread can run with, and the names of it: the same in every Bunshn app.

use bunshn_protocol::{Effort, ModelInfo, PermissionMode, Provider};

/// Well-known MCP servers on the web, to pick by name. All let an app they do not know sign the
/// user in, except GitHub, which needs a key. The ignored server test
/// `real_sites_say_how_to_sign_in` checks them.
pub const KNOWN_TOOLS: [(&str, &str); 14] = [
    ("Atlassian", "https://mcp.atlassian.com/v1/mcp/authv2"),
    ("GitHub", "https://api.githubcopilot.com/mcp/"),
    ("GitLab", "https://gitlab.com/api/v4/mcp"),
    ("Linear", "https://mcp.linear.app/mcp"),
    ("Notion", "https://mcp.notion.com/mcp"),
    ("Sentry", "https://mcp.sentry.dev/mcp"),
    ("Airtable", "https://mcp.airtable.com/mcp"),
    ("ClickUp", "https://mcp.clickup.com/mcp"),
    ("Cloudflare", "https://mcp.cloudflare.com/mcp"),
    // Without the ending it asks for the sign-in only when a tool runs.
    (
        "AWS",
        "https://aws-mcp.us-east-1.api.aws/mcp?oauth=initialize",
    ),
    ("DigitalOcean", "https://mcp.digitalocean.com/mcp"),
    ("Stripe", "https://mcp.stripe.com"),
    ("Supabase", "https://mcp.supabase.com/mcp"),
    ("Vercel", "https://mcp.vercel.com"),
];

/// A harness. Which ones are installed comes from each server (`Request::ListHarnesses`).
pub struct Harness {
    pub name: &'static str,
    pub provider: Provider,
    /// For settings files.
    pub key: &'static str,
}

pub static HARNESSES: [Harness; 5] = [
    Harness {
        name: "Claude Code",
        provider: Provider::ClaudeCode,
        key: "claude",
    },
    Harness {
        name: "OpenCode",
        provider: Provider::OpenCode,
        key: "opencode",
    },
    Harness {
        name: "Codex",
        provider: Provider::Codex,
        key: "codex",
    },
    Harness {
        name: "Grok Build",
        provider: Provider::Grok,
        key: "grok",
    },
    Harness {
        name: "Antigravity",
        provider: Provider::Antigravity,
        key: "antigravity",
    },
];

fn harness(p: Provider) -> Option<&'static Harness> {
    HARNESSES.iter().find(|h| h.provider == p)
}

pub fn harness_name(p: Provider) -> &'static str {
    harness(p).map_or("", |h| h.name)
}

pub fn harness_key(p: Provider) -> &'static str {
    harness(p).map_or("", |h| h.key)
}

pub const MODES: [(&str, PermissionMode); 5] = [
    ("Default", PermissionMode::Default),
    ("Accept edits", PermissionMode::AcceptEdits),
    ("Plan", PermissionMode::Plan),
    ("Auto", PermissionMode::Auto),
    ("Bypass", PermissionMode::BypassPermissions),
];

pub fn mode_label(mode: PermissionMode) -> &'static str {
    let its = MODES.iter().find(|(_, m)| *m == mode);
    its.map_or("Default", |(l, _)| l)
}

/// `name` of [`MODES`] as the pickers show it, which says where a harness does more in that mode.
pub fn mode_name(p: Provider, mode: PermissionMode) -> &'static str {
    match mode_note(p, mode) {
        Some(_) => "Default (edits workspace files)",
        None => mode_label(mode),
    }
}

/// The mode that a picker shows as `name` ([`mode_name`]).
pub fn mode_named(p: Provider, name: &str) -> Option<PermissionMode> {
    let mut modes = MODES.iter().map(|(_, m)| *m);
    modes.find(|m| mode_name(p, *m) == name)
}

/// Plain note when a harness handles a permission mode differently from the usual promise.
pub fn mode_note(p: Provider, mode: PermissionMode) -> Option<&'static str> {
    match (p, mode) {
        (Provider::Antigravity, PermissionMode::Default) => {
            Some("Antigravity edits workspace files without asking in Default mode.")
        }
        _ => None,
    }
}

/// Effort choices; the first is the harness default.
pub const EFFORTS: [(&str, Option<Effort>); 6] = [
    ("Default", None),
    ("Low", Some(Effort::Low)),
    ("Medium", Some(Effort::Medium)),
    ("High", Some(Effort::High)),
    ("Extra high", Some(Effort::XHigh)),
    ("Max", Some(Effort::Max)),
];

pub fn effort_label(e: Option<Effort>) -> &'static str {
    let its = EFFORTS.iter().find(|(_, x)| *x == e);
    its.map_or("Default", |(l, _)| l)
}

/// A harness's own word for an effort (`Response::DefaultModel`) as the choices name it.
pub fn effort_word(word: &str) -> String {
    let mut c = word.chars();
    match c.next() {
        _ if word == "xhigh" => "Extra high".to_owned(),
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

pub const DEFAULT_MODEL: &str = "Default";

/// "Default (Opus 5.5 · Medium)": what the harness runs when nothing is picked, as far as it says.
pub fn default_label(model: Option<&ModelInfo>, effort: Option<&str>) -> String {
    let model = model.map(|m| m.name.clone());
    let parts: Vec<String> = model.into_iter().chain(effort.map(effort_word)).collect();
    match parts.is_empty() {
        true => DEFAULT_MODEL.to_owned(),
        false => format!("{DEFAULT_MODEL} ({})", parts.join(" · ")),
    }
}

/// The models of a harness that did not list them.
fn models_for(p: Provider) -> &'static [&'static str] {
    match p {
        Provider::ClaudeCode => &["haiku", "sonnet", "opus"],
        Provider::OpenCode => &[
            "opencode-go/glm-5.3-flash",
            "opencode-go/deepseek-v4.1-flash",
            "opencode/claude-haiku-5-5",
            "opencode/claude-sonnet-5-5",
            "opencode/gpt-6-luna",
        ],
        Provider::Codex => &["gpt-6-luna", "gpt-5.6-terra", "gpt-5.6-luna"],
        Provider::Grok => &["grok-4.7", "grok-4.7-build-fast", "grok-4.6", "grok-4.5"],
        Provider::Antigravity => &[
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-helium",
            "gemini-4-hydrogen",
            "gemini-pro-orchestrator-neon",
            "gemini-pro-orchestrator",
        ],
    }
}

/// Model choices as `(label, model id)`: those the harness `listed`, else the built-in ones. The
/// first entry is the harness default (`None`), labelled `default`.
pub fn model_list(
    p: Provider,
    listed: Option<&[ModelInfo]>,
    default: String,
) -> Vec<(String, Option<String>)> {
    let list = listed.unwrap_or_default();
    // OpenCode lists the same model under several providers: there the id tells them apart.
    let once = |m: &ModelInfo| list.iter().filter(|o| o.name == m.name).count() == 1;
    let named = |m: &ModelInfo| (if once(m) { &m.name } else { &m.id }).clone();
    let mut out = vec![(default, None)];
    match listed {
        Some(_) => out.extend(list.iter().map(|m| (named(m), Some(m.id.clone())))),
        None => {
            let built_in = models_for(p).iter().map(|m| (*m).to_owned());
            out.extend(built_in.map(|m| (m.clone(), Some(m))));
        }
    }
    out
}

/// Whether `name` has every word of the search `query`, in any order and case.
pub fn matches(name: &str, query: &str) -> bool {
    let name = name.to_lowercase();
    let query = query.to_lowercase();
    query.split_whitespace().all(|w| name.contains(w))
}

/// Where a new thread works.
pub const LOCAL: &str = "Local checkout";
pub const NEW_WORKTREE: &str = "New worktree";

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, name: &str) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn models_with_the_same_name_go_by_their_id() {
        let listed = [
            model("opus", "Opus 5.5"),
            model("a/glm", "GLM"),
            model("b/glm", "GLM"),
        ];
        let labels = |listed| {
            let list = model_list(Provider::Codex, listed, "Default".into());
            list.into_iter().map(|(l, _)| l).collect::<Vec<_>>()
        };
        assert_eq!(
            labels(Some(&listed[..])),
            ["Default", "Opus 5.5", "a/glm", "b/glm"]
        );
        assert_eq!(labels(None)[..2], ["Default", "gpt-6-luna"]);
    }

    #[test]
    fn search_finds_every_word() {
        assert!(matches("opencode/Claude-Sonnet-5-5", "sonnet claude"));
        assert!(!matches("gpt-6-luna", "sonnet"));
        assert!(matches("anything", "  "));
    }

    #[test]
    fn a_default_says_what_it_is() {
        let opus = model("opus", "Opus 5.5");
        let label = |m, e| default_label(m, e);
        assert_eq!(label(None, None), "Default");
        assert_eq!(
            label(Some(&opus), Some("xhigh")),
            "Default (Opus 5.5 · Extra high)"
        );
        assert_eq!(label(None, Some("ultra")), "Default (Ultra)");
        assert_eq!(effort_label(None), "Default");
        assert_eq!(effort_label(Some(Effort::XHigh)), "Extra high");
        assert!(mode_note(Provider::Antigravity, PermissionMode::Default).is_some());
        assert!(mode_note(Provider::Antigravity, PermissionMode::Plan).is_none());
        assert!(mode_note(Provider::ClaudeCode, PermissionMode::Default).is_none());
        let name = |p| mode_name(p, PermissionMode::Default);
        assert!(name(Provider::Antigravity).contains("edits workspace files"));
        assert_eq!(name(Provider::ClaudeCode), "Default");
        for p in [Provider::Antigravity, Provider::ClaudeCode] {
            for (_, m) in MODES {
                assert_eq!(mode_named(p, mode_name(p, m)), Some(m));
            }
        }
    }
}
