//! Stand-in for `ssh` (`BUNSHN_SSH_BIN`): `fake-ssh [opts] -- HOST COMMAND…` runs COMMAND here
//! with the same stdio, as `ssh HOST COMMAND` would on the host. HOST `unreachable` fails the
//! way ssh does.

// Tests and helpers start what they need (clippy.toml).
#![allow(clippy::disallowed_methods)]

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dash) = args.iter().position(|a| a == "--") else {
        eprintln!("fake-ssh: expected -- HOST COMMAND");
        return ExitCode::from(255);
    };
    let Some(host) = args.get(dash + 1) else {
        eprintln!("fake-ssh: no host");
        return ExitCode::from(255);
    };
    if host == "unreachable" {
        eprintln!("ssh: Could not resolve hostname unreachable: No such host is known.");
        return ExitCode::from(255);
    }
    let command = args[dash + 2..].join(" ");
    #[cfg(windows)]
    let status = {
        use std::os::windows::process::CommandExt as _;
        // `/S` and outer quotes keep cmd from mangling a quoted program path.
        Command::new("cmd")
            .raw_arg(format!("/S /C \"{command}\""))
            .status()
    };
    #[cfg(not(windows))]
    let status = Command::new("sh").args(["-c", &command]).status();
    match status {
        Ok(s) => ExitCode::from(s.code().unwrap_or(255).clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("fake-ssh: {e}");
            ExitCode::from(255)
        }
    }
}
