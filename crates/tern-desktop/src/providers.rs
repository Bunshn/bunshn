//! Harness catalog and installed-version detection.
//!
//! Detection runs `<bin> --version` on the desktop machine. Providers actually run where the
//! server runs, so this should later come from the server (a `ListProviders` request); it is
//! only right while server and desktop share a host.

use std::{ffi::OsString, path::PathBuf};

use tern_protocol::Provider;

/// One row of the Providers page.
pub struct Harness {
    pub name: &'static str,
    pub provider: Option<Provider>,
    pub key: &'static str,
    pub bin: &'static str,
    pub env: &'static str,
}

pub static HARNESSES: [Harness; 4] = [
    Harness {
        name: "Claude Code",
        provider: Some(Provider::ClaudeCode),
        key: "claude",
        bin: "claude",
        env: "TERN_CLAUDE_BIN",
    },
    Harness {
        name: "OpenCode",
        provider: Some(Provider::OpenCode),
        key: "opencode",
        bin: "opencode",
        env: "TERN_OPENCODE_BIN",
    },
    Harness {
        name: "Codex",
        provider: Some(Provider::Codex),
        key: "codex",
        bin: "codex",
        env: "TERN_CODEX_BIN",
    },
    Harness {
        name: "Grok Build",
        provider: Some(Provider::Grok),
        key: "grok",
        bin: "grok",
        env: "TERN_GROK_BIN",
    },
];

/// The icon that stands for a harness everywhere (sidebar, composer, details, settings).
pub fn glyph(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "sparkles",
        Provider::OpenCode => "code",
        Provider::Codex => "terminal",
        Provider::Grok => "zap",
    }
}

pub fn key(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "claude",
        Provider::OpenCode => "opencode",
        Provider::Codex => "codex",
        Provider::Grok => "grok",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Detect {
    #[default]
    Checking,
    Installed(String),
    NotFound,
}

/// The executable to run: the env override, else the first `PATH` match (with the Windows
/// launcher extensions), else the bare name.
fn resolve(h: &Harness) -> OsString {
    if !h.env.is_empty()
        && let Some(b) = std::env::var_os(h.env).filter(|b| !b.is_empty())
    {
        return b;
    }
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|e| format!("{}.{e}", h.bin))
            .collect()
    } else {
        vec![h.bin.to_owned()]
    };
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for n in &names {
                let c: PathBuf = dir.join(n);
                if c.is_file() {
                    return c.into_os_string();
                }
            }
        }
    }
    h.bin.into()
}

/// First version-looking token of `--version` output ("2.1.5 (Claude Code)" gives "2.1.5").
pub fn parse_version(out: &str) -> Option<String> {
    out.split_whitespace()
        .map(|t| t.trim_start_matches('v'))
        .find(|t| t.starts_with(|c: char| c.is_ascii_digit()) && t.contains('.'))
        .map(str::to_owned)
}

/// Blocking: run `<bin> --version`. Call from a background thread.
pub fn detect(h: &Harness) -> Detect {
    let mut cmd = std::process::Command::new(resolve(h));
    cmd.arg("--version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    match cmd.output() {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            Detect::Installed(parse_version(&text).unwrap_or_else(|| "?".into()))
        }
        _ => Detect::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn version_tokens() {
        assert_eq!(
            parse_version("2.1.5 (Claude Code)\n").as_deref(),
            Some("2.1.5")
        );
        assert_eq!(parse_version("opencode v0.4.12").as_deref(), Some("0.4.12"));
        assert_eq!(parse_version("no digits"), None);
    }
}
