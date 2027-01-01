//! Reads what a tool's help page says to paste somewhere else: the JSON settings of an MCP
//! server, or a command such as `claude mcp add …`.

use bunshn_client::words::{command_line, command_words};
use serde_json::Value;

/// What it says, for the fields of the Add dialog.
#[derive(Debug, Default, PartialEq)]
pub struct Pasted {
    pub name: String,
    pub web: bool,
    /// The web address, or the command.
    pub source: String,
    /// Headers or environment variables. A value that was only an example is empty.
    pub keys: Vec<(String, String)>,
}

fn is_web(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// `<your key>`, `YOUR_API_KEY`, `${input:key}` and the like.
fn example(value: &str) -> bool {
    let v = value.to_ascii_lowercase();
    ["your", "<", "${input:", "xxx", "...", "…"]
        .iter()
        .any(|p| v.contains(p))
}

fn server(name: &str, source: Vec<String>, keys: Vec<(String, String)>) -> Option<Pasted> {
    // It only carries a web server's messages: Bunshn does that itself.
    let bridge = source.iter().any(|w| w.starts_with("mcp-remote"));
    let plain = !source.iter().any(|w| w == "--header");
    let target = source.iter().find(|w| is_web(w));
    let web = match target {
        Some(url) if bridge && plain || source.len() == 1 => Some(url.clone()),
        _ => None,
    };
    let keys = keys.into_iter().map(|(k, v)| {
        let v = if example(&v) { String::new() } else { v };
        (k.trim().to_owned(), v.trim().to_owned())
    });
    let source = match &web {
        Some(url) => url.clone(),
        None => command_line(&source),
    };
    (!source.is_empty()).then(|| Pasted {
        name: name.to_owned(),
        web: web.is_some(),
        source,
        keys: keys.collect(),
    })
}

fn from_json(text: &str) -> Option<Pasted> {
    let text = text.trim().trim_end_matches(',');
    // Some pages show only the part that goes inside the braces.
    let v: Value = serde_json::from_str(text)
        .or_else(|_| serde_json::from_str(&format!("{{{text}}}")))
        .ok()?;
    let is_server = |v: &Value| {
        ["command", "url", "serverUrl", "httpUrl"]
            .iter()
            .any(|k| !v[*k].is_null())
    };
    let lists = [
        &v["mcpServers"],
        &v["servers"],
        &v["context_servers"],
        &v["mcp"]["servers"],
        &v["mcp"],
        &v,
    ];
    let (name, s) = match is_server(&v) {
        true => (v["name"].as_str().unwrap_or_default(), &v),
        false => {
            let all = lists.into_iter().filter_map(Value::as_object).flatten();
            let (name, s) = all.into_iter().find(|(_, s)| is_server(s))?;
            (name.as_str(), s)
        }
    };
    let strings = |v: &Value| -> Vec<String> {
        let all = v.as_array().into_iter().flatten();
        all.filter_map(|s| s.as_str().map(str::to_owned)).collect()
    };
    let pairs = |v: &Value| -> Vec<(String, String)> {
        let all = v.as_object().into_iter().flatten();
        all.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect()
    };
    let url = ["url", "serverUrl", "httpUrl"]
        .iter()
        .find_map(|k| s[*k].as_str());
    if let Some(url) = url {
        return server(name, vec![url.to_owned()], pairs(&s["headers"]));
    }
    // OpenCode has the whole command in one list.
    let mut command = strings(&s["command"]);
    command.extend(s["command"].as_str().map(str::to_owned));
    command.extend(strings(&s["args"]));
    let mut keys = pairs(&s["env"]);
    keys.extend(pairs(&s["environment"]));
    server(name, command, keys)
}

/// `claude mcp add`, and the same of other agents.
fn from_command(text: &str) -> Option<Pasted> {
    // A line that goes on in the next one, also when the line break got lost.
    let text = ["\\\r\n", "\\\n", "\\ ", "\\--"]
        .iter()
        .fold(text.to_owned(), |t, end| {
            let dashes = if *end == "\\--" { " --" } else { " " };
            t.replace(&format!(" {end}"), dashes)
        });
    let words = command_words(text.trim().trim_start_matches("$ "));
    let [_, mcp, add, rest @ ..] = words.as_slice() else {
        return None;
    };
    if mcp != "mcp" {
        return None;
    }
    let mut rest = rest.iter();
    if add == "add-json" {
        let mut plain = rest.filter(|w| !w.starts_with('-'));
        let name = plain.next()?.clone();
        let json = plain.find(|w| w.starts_with('{'))?;
        return from_json(json).map(|p| Pasted { name, ..p });
    }
    if add != "add" {
        return None;
    }
    let (mut name, mut source, mut keys) = (None, Vec::new(), Vec::new());
    while let Some(w) = rest.next() {
        let (flag, joined) = match w.split_once('=') {
            Some((f, v)) if w.starts_with("--") => (f, Some(v.to_owned())),
            _ => (w.as_str(), None),
        };
        let mut value = || joined.clone().or_else(|| rest.next().cloned());
        match flag {
            "--" => {
                source.extend(rest.by_ref().cloned());
            }
            "-e" | "--env" => {
                let pair = value()?;
                let (k, v) = pair.split_once('=')?;
                keys.push((k.to_owned(), v.to_owned()));
            }
            "-H" | "--header" => {
                let pair = value()?;
                let (k, v) = pair.split_once(':')?;
                keys.push((k.to_owned(), v.to_owned()));
            }
            "--url" => source.push(value()?),
            "-t" | "--transport" | "-s" | "--scope" => {
                value()?;
            }
            _ if name.is_none() && !w.starts_with('-') => name = Some(w.clone()),
            _ if name.is_none() => {}
            _ => source.push(w.clone()),
        }
    }
    server(&name?, source, keys)
}

/// `None` when it is only an address or a command, or something else.
pub fn read(text: &str) -> Option<Pasted> {
    from_json(text).or_else(|| from_command(text))
}

/// Whether the address or command that someone types belongs on the other page of the dialog.
pub fn belongs(text: &str, web: bool) -> bool {
    let run = [
        "npx ", "uvx ", "bunx ", "pnpx ", "docker ", "node ", "python ",
    ];
    match web {
        true => run.iter().any(|r| text.starts_with(r)),
        false => is_web(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pasted(name: &str, web: bool, source: &str, keys: &[(&str, &str)]) -> Option<Pasted> {
        let key = |(k, v): &(&str, &str)| (k.to_string(), v.to_string());
        Some(Pasted {
            name: name.into(),
            web,
            source: source.into(),
            keys: keys.iter().map(key).collect(),
        })
    }

    #[test]
    fn reads_settings() {
        let claude = r#"{"mcpServers": {"weather": {"command": "npx", "args": ["-y", "a b"],
            "env": {"KEY": "YOUR_API_KEY", "REGION": "eu"}}}}"#;
        let env = [("KEY", ""), ("REGION", "eu")];
        assert_eq!(
            read(claude),
            pasted("weather", false, r#"npx -y "a b""#, &env)
        );
        let part = r#""linear": {"type": "http", "url": "https://mcp.linear.app/mcp"},"#;
        let linear = pasted("linear", true, "https://mcp.linear.app/mcp", &[]);
        assert_eq!(read(part), linear);
        let bridge = r#"{"linear": {"command": "npx",
            "args": ["-y", "mcp-remote@latest", "https://mcp.linear.app/mcp"]}}"#;
        assert_eq!(read(bridge), linear);
        let code = r#"{"mcp": {"x": {"type": "local", "command": ["node", "x.js"],
            "environment": {"A": "1"}}}}"#;
        assert_eq!(read(code), pasted("x", false, "node x.js", &[("A", "1")]));
        for not in ["", "{}", "12", "https://x/mcp", "npx x", r#"{"a": 1}"#] {
            assert_eq!(read(not), None, "{not}");
        }
    }

    #[test]
    fn reads_commands() {
        let web = "claude mcp add --transport http api https://x.dev/mcp \\\n  \
                   --header \"X-API-Key: <key>\"";
        let api = pasted("api", true, "https://x.dev/mcp", &[("X-API-Key", "")]);
        assert_eq!(read(web), api);
        assert_eq!(read(&web.replace('\n', "")), api);
        let run = "claude mcp add git --env=A=b -s user -- npx -y mcp-git --env x";
        let git = pasted("git", false, "npx -y mcp-git --env x", &[("A", "b")]);
        assert_eq!(read(run), git);
        let codex = "codex mcp add docs --url https://x.dev/mcp";
        assert_eq!(read(codex), pasted("docs", true, "https://x.dev/mcp", &[]));
        let json = r#"claude mcp add-json a '{"type":"http","url":"https://x.dev/mcp"}'"#;
        assert_eq!(read(json), pasted("a", true, "https://x.dev/mcp", &[]));
        assert_eq!(read("claude mcp list"), None);
    }
}
