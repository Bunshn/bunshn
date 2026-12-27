//! The harness catalogue, with its icons.

pub use bunshn_client::choices::{HARNESSES, harness_key as key, harness_name as label};
use bunshn_protocol::Provider;

/// The icon that stands for a harness everywhere (sidebar, composer, details, settings).
pub fn glyph(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "harness-claude",
        Provider::OpenCode => "harness-opencode",
        Provider::Codex => "harness-codex",
        Provider::Grok => "harness-grok",
        Provider::Antigravity => "harness-antigravity",
    }
}
