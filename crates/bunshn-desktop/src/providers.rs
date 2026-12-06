//! The harness catalogue. Which ones are installed comes from each server (`ListHarnesses`).

use bunshn_protocol::Provider;

/// One row of the Providers page.
pub struct Harness {
    pub name: &'static str,
    pub provider: Provider,
    pub key: &'static str,
}

pub static HARNESSES: [Harness; 4] = [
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
];

pub fn label(p: Provider) -> &'static str {
    HARNESSES
        .iter()
        .find(|h| h.provider == p)
        .map_or("", |h| h.name)
}

/// The icon that stands for a harness everywhere (sidebar, composer, details, settings).
pub fn glyph(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "harness-claude",
        Provider::OpenCode => "harness-opencode",
        Provider::Codex => "harness-codex",
        Provider::Grok => "harness-grok",
    }
}

pub fn key(p: Provider) -> &'static str {
    HARNESSES
        .iter()
        .find(|h| h.provider == p)
        .map_or("", |h| h.key)
}
