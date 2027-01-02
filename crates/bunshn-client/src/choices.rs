//! What a thread can run with, and the names of it: the same in every Bunshn app.

use bunshn_protocol::{
    Effort, EffortLevel, EphemeralEvent, HarnessModel, LimitState, ModelInfo, NOT_SIGNED_IN,
    PermissionMode, Provider, RunDefaults,
};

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

/// The words that sign in to `p`, after its program.
pub fn sign_in_words(p: Provider) -> &'static [&'static str] {
    match p {
        Provider::ClaudeCode => &["auth", "login"],
        Provider::OpenCode => &["auth", "login"],
        Provider::Codex | Provider::Grok | Provider::Antigravity => &["login"],
    }
}

pub fn program(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "claude",
        Provider::OpenCode => "opencode",
        Provider::Codex => "codex",
        Provider::Grok => "grok",
        Provider::Antigravity => "agy",
    }
}

/// What is typed on the computer to sign in to `p`.
pub fn sign_in_command(p: Provider) -> String {
    format!("{} {}", program(p), sign_in_words(p).join(" "))
}

fn harness(p: Provider) -> Option<&'static Harness> {
    HARNESSES.iter().find(|h| h.provider == p)
}

/// Whether anyone is signed in to `p`, by its plan reading; `None` when that cannot be told. Only
/// Claude Code and Codex say that nobody is. OpenCode works without its Console.
pub fn signed_in(p: Provider, state: &LimitState) -> Option<bool> {
    match (p, state) {
        (_, LimitState::Unknown(why)) if why.ends_with(NOT_SIGNED_IN) => Some(false),
        (Provider::Grok | Provider::Antigravity, LimitState::Unknown(_)) => None,
        _ => Some(true),
    }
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
    match (p, mode) {
        (Provider::Antigravity, PermissionMode::Default) => "Default (edits files)",
        _ => mode_label(mode),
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
        (Provider::OpenCode, m) if m != PermissionMode::BypassPermissions => Some(
            "Tools of your OpenCode plugins and tool servers ask first. What a plugin does \
             outside its tools does not ask.",
        ),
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

/// The steps of the Effort row under "Default", as `(label, level)`. `efforts` is
/// `HarnessModel::efforts`: `None` (not said) gives all of the scale, an empty list no row.
pub fn effort_levels(efforts: Option<&[EffortLevel]>) -> Vec<(String, Effort)> {
    let has = |e| efforts.is_none_or(|all| all.iter().any(|l| l.effort == e));
    let scale = EFFORTS.iter().filter_map(|(_, e)| *e);
    scale
        .filter(|e| has(*e))
        .map(|e| (level_label(e, efforts), e))
        .collect()
}

/// A step of the scale by name: "None" or "Minimal" where that word stands in for Low.
fn level_label(effort: Effort, efforts: Option<&[EffortLevel]>) -> String {
    let word = efforts
        .unwrap_or_default()
        .iter()
        .find(|l| l.effort == effort)
        .map(|l| l.word.as_str());
    match word {
        Some(w @ ("none" | "minimal")) => effort_word(w),
        _ => effort_label(Some(effort)).to_owned(),
    }
}

/// What runs for `wanted` on a model with `efforts`: that level, else the next lower one, else
/// the lowest it has. `None`: it has no levels.
pub fn nearest_level(wanted: Effort, efforts: Option<&[EffortLevel]>) -> Option<Effort> {
    let Some(all) = efforts else {
        return Some(wanted);
    };
    let has = || all.iter().map(|l| l.effort);
    let lower = has().filter(|e| *e as u8 <= wanted as u8);
    lower
        .max_by_key(|e| *e as u8)
        .or_else(|| has().min_by_key(|e| *e as u8))
}

/// "Default (Medium)", naming the level only when the model says it.
pub fn default_effort_label(default: Option<Effort>) -> String {
    match default {
        Some(_) => format!("Default ({})", effort_label(default)),
        None => effort_label(None).to_owned(),
    }
}

/// What the selector's button says after the model's name: the effort that will run, then the
/// extra mode's name when it is on. `model` is `None` while it is not listed.
pub fn effort_parts(
    model: Option<&HarnessModel>,
    picked: Option<Effort>,
    extra_on: bool,
) -> Vec<String> {
    let extra = model.and_then(|m| m.extra.as_ref()).filter(|_| extra_on);
    if let Some(x) = extra.filter(|x| x.replaces_effort) {
        return vec![x.name.clone()];
    }
    let efforts = model.and_then(|m| m.efforts.as_deref());
    let effort = match picked {
        Some(wanted) => nearest_level(wanted, efforts).map(|e| level_label(e, efforts)),
        None => model
            .and_then(|m| m.default_effort)
            .filter(|_| !efforts.is_some_and(<[_]>::is_empty))
            .map(|d| default_effort_label(Some(d))),
    };
    effort
        .into_iter()
        .chain(extra.map(|x| x.name.clone()))
        .collect()
}

/// What this connection's server said about what new threads run on. Make a new one for each
/// connection.
#[derive(Debug, Default)]
pub struct ServerRuns(Option<RunDefaults>);

impl ServerRuns {
    /// True if `event` was about this.
    pub fn hear(&mut self, event: &EphemeralEvent) -> bool {
        let EphemeralEvent::RunDefaults(runs) = event else {
            return false;
        };
        self.0 = Some(runs.clone());
        true
    }

    /// `None` until the server said it: only then may the requests of `RunDefaults` be sent, as
    /// an older server ends the connection on them.
    pub fn get(&self) -> Option<&RunDefaults> {
        self.0.as_ref()
    }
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

    /// Levels as a server sends them; a word other than the scale's stands in for Low.
    fn levels(words: &[&str]) -> Vec<EffortLevel> {
        let level = |w: &&str| EffortLevel {
            effort: match *w {
                "medium" => Effort::Medium,
                "high" => Effort::High,
                "xhigh" => Effort::XHigh,
                "max" => Effort::Max,
                _ => Effort::Low,
            },
            word: (*w).into(),
        };
        words.iter().map(level).collect()
    }

    #[test]
    fn the_effort_row_has_the_levels_of_the_model() {
        let all = ["Low", "Medium", "High", "Extra high", "Max"];
        let cases: [(Option<&[&str]>, &[&str]); 5] = [
            (None, &all),
            (Some(&[]), &[]),
            (Some(&["max", "high"]), &["High", "Max"]),
            (Some(&["none", "high"]), &["None", "High"]),
            (Some(&["minimal", "medium"]), &["Minimal", "Medium"]),
        ];
        for (has, want) in cases {
            let has = has.map(levels);
            let row = effort_levels(has.as_deref());
            let row: Vec<&str> = row.iter().map(|(l, _)| l.as_str()).collect();
            assert_eq!(row, want, "{has:?}");
        }
    }

    #[test]
    fn a_level_a_model_lacks_runs_the_next_lower_else_the_lowest() {
        use Effort::{High, Low, Max, Medium, XHigh};
        type Case<'a> = (Effort, Option<&'a [&'a str]>, Option<Effort>);
        let cases: [Case; 8] = [
            (Low, Some(&["high", "max"]), Some(High)),
            (XHigh, Some(&["high", "max"]), Some(High)),
            (Max, Some(&["max", "high"]), Some(Max)),
            (Medium, Some(&["none", "high"]), Some(Low)),
            (High, Some(&["none", "high"]), Some(High)),
            (High, Some(&[]), None),
            (XHigh, None, Some(XHigh)),
            (Low, None, Some(Low)),
        ];
        for (wanted, has, want) in cases {
            let has = has.map(levels);
            assert_eq!(
                nearest_level(wanted, has.as_deref()),
                want,
                "{wanted:?} {has:?}"
            );
        }
    }

    #[test]
    fn the_button_says_what_will_run() {
        use Effort::{High, Low, Medium};
        let model =
            |efforts: Option<&[&str]>, default_effort, replaces: Option<bool>| HarnessModel {
                id: "m".into(),
                name: "M".into(),
                efforts: efforts.map(levels),
                default_effort,
                extra: replaces.map(|replaces_effort| bunshn_protocol::ExtraMode {
                    name: "Ultra".into(),
                    note: String::new(),
                    replaces_effort,
                }),
            };
        let plain = model(None, Some(Medium), None);
        let high = model(Some(&["high", "max"]), None, None);
        let none = model(Some(&[]), Some(Medium), None);
        let beside = model(None, None, Some(false));
        let instead = model(None, None, Some(true));
        type Case<'a> = (
            Option<&'a HarnessModel>,
            Option<Effort>,
            bool,
            &'a [&'a str],
        );
        let cases: [Case; 11] = [
            (None, None, false, &[]),
            (None, Some(Low), false, &["Low"]),
            (Some(&plain), None, false, &["Default (Medium)"]),
            (Some(&plain), Some(High), true, &["High"]),
            (Some(&high), None, false, &[]),
            (Some(&high), Some(Low), false, &["High"]),
            (Some(&none), Some(High), false, &[]),
            (Some(&none), None, false, &[]),
            (Some(&beside), Some(High), true, &["High", "Ultra"]),
            (Some(&instead), Some(High), true, &["Ultra"]),
            (Some(&instead), Some(High), false, &["High"]),
        ];
        for (m, picked, on, want) in cases {
            assert_eq!(effort_parts(m, picked, on), want, "{m:?} {picked:?} {on}");
        }
        assert_eq!(default_effort_label(None), "Default");
        assert_eq!(default_effort_label(Some(Medium)), "Default (Medium)");
    }

    /// An older server never says `RunDefaults`, and ends the connection on the new requests.
    #[test]
    fn only_a_server_that_said_run_defaults_may_be_asked() {
        let mut runs = ServerRuns::default();
        assert!(!runs.hear(&EphemeralEvent::ListsSkills));
        assert!(runs.get().is_none());
        assert!(runs.hear(&EphemeralEvent::RunDefaults(RunDefaults::default())));
        assert_eq!(runs.get(), Some(&RunDefaults::default()));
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
        for (_, m) in MODES {
            let noted = mode_note(Provider::OpenCode, m).is_some();
            assert_eq!(noted, m != PermissionMode::BypassPermissions);
            assert_eq!(mode_name(Provider::OpenCode, m), mode_label(m));
        }
        let name = |p| mode_name(p, PermissionMode::Default);
        assert!(name(Provider::Antigravity).contains("edits files"));
        assert_eq!(name(Provider::ClaudeCode), "Default");
        for p in [Provider::Antigravity, Provider::ClaudeCode] {
            for (_, m) in MODES {
                assert_eq!(mode_named(p, mode_name(p, m)), Some(m));
            }
        }
    }
}
