//! Test double for a language server (`Config::lsp_bin`), over stdio with `Content-Length`
//! framing. Every line containing `ERROR` gets an error diagnostic at that word; hover names the
//! word under the cursor; definition is the first `fn <word>`; references are every occurrence;
//! symbols are the `fn` lines. It asks the client for `workspace/configuration` once and wraps
//! each check in work-done progress, like rust-analyzer.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};

use serde_json::{Value, json};

fn read(r: &mut impl BufRead) -> Option<Value> {
    let mut len = 0;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.strip_prefix("Content-Length:") {
            len = v.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn send(v: Value) {
    let s = v.to_string();
    let mut out = std::io::stdout().lock();
    let _ = write!(out, "Content-Length: {}\r\n\r\n{s}", s.len());
    let _ = out.flush();
}

fn word_at(text: &str, line: u64, col: u64) -> String {
    let l: Vec<char> = text
        .lines()
        .nth(line as usize)
        .unwrap_or("")
        .chars()
        .collect();
    let is_w = |c: char| c.is_alphanumeric() || c == '_';
    let (mut a, mut b) = (col as usize, col as usize);
    while a > 0 && l.get(a - 1).copied().is_some_and(is_w) {
        a -= 1;
    }
    while l.get(b).copied().is_some_and(is_w) {
        b += 1;
    }
    l[a.min(l.len())..b.min(l.len())].iter().collect()
}

fn range(line: usize, col: usize, len: usize) -> Value {
    json!({"start": {"line": line, "character": col}, "end": {"line": line, "character": col + len}})
}

fn occurrences(text: &str, word: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (i, l) in text.lines().enumerate() {
        let mut from = 0;
        while let Some(at) = l[from..].find(word) {
            out.push((i, l[..from + at].encode_utf16().count()));
            from += at + word.len();
        }
    }
    out
}

fn check(uri: &str, text: &str) {
    send(
        json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "check", "value": {"kind": "begin", "title": "check"}}}),
    );
    let diags: Vec<Value> = occurrences(text, "ERROR")
        .into_iter()
        .map(|(l, c)| json!({"range": range(l, c, 5), "severity": 1, "message": "found ERROR", "source": "fake", "code": 7}))
        .collect();
    send(
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": diags}}),
    );
    send(
        json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "check", "value": {"kind": "end"}}}),
    );
}

fn main() {
    let mut r = BufReader::new(std::io::stdin().lock());
    let mut docs: HashMap<String, String> = HashMap::new();
    while let Some(m) = read(&mut r) {
        let method = m["method"].as_str().unwrap_or("");
        let id = m.get("id").cloned();
        let p = &m["params"];
        let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_owned();
        let at = || {
            let text = docs.get(&uri).cloned().unwrap_or_default();
            let w = word_at(
                &text,
                p["position"]["line"].as_u64().unwrap_or(0),
                p["position"]["character"].as_u64().unwrap_or(0),
            );
            (text, w)
        };
        let result = match method {
            "initialize" => {
                send(
                    json!({"jsonrpc": "2.0", "id": "cfg", "method": "workspace/configuration", "params": {"items": [{"section": "fake"}]}}),
                );
                json!({"capabilities": {"textDocumentSync": 1, "hoverProvider": true, "definitionProvider": true, "referencesProvider": true, "documentSymbolProvider": true, "workspaceSymbolProvider": true}})
            }
            "textDocument/didOpen" => {
                let text = p["textDocument"]["text"].as_str().unwrap_or("").to_owned();
                check(&uri, &text);
                docs.insert(uri, text);
                continue;
            }
            "textDocument/didChange" => {
                let text = p["contentChanges"][0]["text"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned();
                check(&uri, &text);
                docs.insert(uri, text);
                continue;
            }
            "textDocument/hover" => {
                let (_, w) = at();
                json!({"contents": {"kind": "markdown", "value": format!("hover {w}")}})
            }
            "textDocument/definition" => {
                let (text, w) = at();
                match occurrences(&text, &format!("fn {w}")).first() {
                    Some((l, c)) => json!({"uri": uri, "range": range(*l, c + 3, w.len())}),
                    None => Value::Null,
                }
            }
            "textDocument/references" => {
                let (text, w) = at();
                Value::Array(
                    occurrences(&text, &w)
                        .into_iter()
                        .map(|(l, c)| json!({"uri": uri, "range": range(l, c, w.len())}))
                        .collect(),
                )
            }
            "textDocument/documentSymbol" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                Value::Array(
                    occurrences(&text, "fn ")
                        .into_iter()
                        .map(|(l, c)| {
                            let name = word_at(&text, l as u64, c as u64 + 3);
                            json!({"name": name, "kind": 12, "range": range(l, c, 3), "selectionRange": range(l, c + 3, name.len())})
                        })
                        .collect(),
                )
            }
            "workspace/symbol" => {
                let q = p["query"].as_str().unwrap_or("");
                let mut out = Vec::new();
                for (u, text) in &docs {
                    for (l, c) in occurrences(text, "fn ") {
                        let name = word_at(text, l as u64, c as u64 + 3);
                        if name.contains(q) {
                            out.push(json!({"name": name, "kind": 12, "location": {"uri": u, "range": range(l, c + 3, name.len())}}));
                        }
                    }
                }
                Value::Array(out)
            }
            "shutdown" => Value::Null,
            "exit" => return,
            _ => {
                if id.is_none() || m.get("result").is_some() {
                    continue; // a notification, or the answer to our request
                }
                Value::Null
            }
        };
        if let Some(id) = id {
            send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
    }
}
