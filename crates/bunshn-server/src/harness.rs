//! Which harnesses are installed here: `<bin> --version` for each executable the server
//! would run.

use std::{ffi::OsString, time::Duration};

use bunshn_protocol::{HarnessInfo, Provider};

const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// First version-looking token of `--version` output ("2.1.5 (Claude Code)" gives "2.1.5").
pub fn parse_version(out: &str) -> Option<String> {
    out.split_whitespace()
        .map(|t| t.trim_start_matches('v'))
        .find(|t| t.starts_with(|c: char| c.is_ascii_digit()) && t.contains('.'))
        .map(str::to_owned)
}

#[allow(clippy::disallowed_methods)]
async fn detect(provider: Provider, bin: OsString) -> HarnessInfo {
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let version = match tokio::time::timeout(VERSION_TIMEOUT, crate::job::output(cmd)).await {
        Ok(Ok(o)) if o.status.success() => {
            Some(parse_version(&String::from_utf8_lossy(&o.stdout)).unwrap_or_else(|| "?".into()))
        }
        _ => None,
    };
    HarnessInfo {
        provider,
        path: bin.to_string_lossy().into_owned(),
        version,
    }
}

/// All harnesses, checked at once.
pub async fn list(bins: &[(Provider, OsString)]) -> Vec<HarnessInfo> {
    let tasks: Vec<_> = bins
        .iter()
        .map(|(p, b)| tokio::spawn(detect(*p, b.clone())))
        .collect();
    let mut out = Vec::new();
    for (t, (p, b)) in tasks.into_iter().zip(bins) {
        out.push(t.await.unwrap_or_else(|_| HarnessInfo {
            provider: *p,
            path: b.to_string_lossy().into_owned(),
            version: None,
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_tokens() {
        assert_eq!(
            parse_version("2.1.5 (Claude Code)\n").as_deref(),
            Some("2.1.5")
        );
        assert_eq!(parse_version("opencode v0.4.12").as_deref(), Some("0.4.12"));
        assert_eq!(parse_version("1.5.18\n").as_deref(), Some("1.5.18"));
        assert_eq!(parse_version("no digits"), None);
    }
}
