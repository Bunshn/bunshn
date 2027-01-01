//! Test double for an MCP server that the user shares (`shared.rs`), over stdio. It writes
//! "start" and each call to the file in its first argument. Tools: `echo` (its process, folder,
//! `KEY` and arguments), `die` (ends without an answer), `hang` (never answers).

use std::io::Write as _;

use serde_json::{Value, json};

fn main() {
    let log = std::env::args().nth(1).expect("a file for the log");
    let log = |what: &str| {
        let mut opts = std::fs::OpenOptions::new();
        let mut f = opts.append(true).create(true).open(&log).unwrap();
        writeln!(f, "{what}").unwrap();
    };
    log("start");
    if let Some(key) = std::env::var("KEY").ok().filter(|k| k.starts_with("bad-")) {
        eprintln!("the key {key} is refused");
        std::process::exit(4);
    }
    for line in std::io::stdin().lines() {
        let m: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if m["method"] == "notifications/cancelled" {
            log("cancelled");
        }
        if m.get("id").is_none() {
            continue;
        }
        let result = match m["method"].as_str().unwrap() {
            "initialize" => {
                json!({"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake", "version": "1"}})
            }
            // In two pages.
            "tools/list" if m["params"]["cursor"].is_null() => {
                json!({"tools": [{"name": "echo", "description": "Echo",
                    "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": true}}],
                    "nextCursor": "2"})
            }
            "tools/list" => json!({"tools": [
                {"name": "die", "inputSchema": {"type": "object"}},
                {"name": "hang", "inputSchema": {"type": "object"}},
            ]}),
            "tools/call" => {
                let tool = m["params"]["name"].as_str().unwrap();
                log(&format!("call {tool}"));
                match tool {
                    "die" => {
                        eprintln!("out of luck");
                        std::process::exit(3);
                    }
                    "hang" => continue,
                    _ => {}
                }
                let said = json!({
                    "pid": std::process::id(),
                    "cwd": std::env::current_dir().unwrap(),
                    "key": std::env::var("KEY").ok(),
                    "args": m["params"]["arguments"],
                });
                json!({"content": [{"type": "text", "text": said.to_string()}]})
            }
            other => panic!("unexpected {other}"),
        };
        println!(
            "{}",
            json!({"jsonrpc": "2.0", "id": m["id"], "result": result})
        );
    }
}
