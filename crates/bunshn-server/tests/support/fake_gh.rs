//! Test double for `gh` (`Config::gh_bin`): `pr create` opens pull request 7, and
//! `pr view N --json …` reports it merged.

use std::{io::Read, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["pr", "create", ..] => {
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            println!("https://github.com/o/r/pull/7");
        }
        ["pr", "view", "7", "--json", ..] => {
            println!(r#"{{"state":"MERGED","mergedAt":"2026-01-01T00:00:00Z"}}"#);
        }
        _ => {
            eprintln!("fake-gh: unsupported: {args:?}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
