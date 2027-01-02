//! Tools that OpenCode gets from plugins and from the user's own tool servers ask the user first,
//! except in Bypass (see docs/agents/providers/opencode-http.md). A small plugin that Bunshn brings along
//! asks inside OpenCode, and before each start writes down what OpenCode's own tools look like.
//! Here: its files, whether it is in force, and what its questions say.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::acp_adapter::{APPROVAL_JSON_MAX, truncate};

/// Outside Bypass OpenCode also gets these: what changes on disk during a turn then counts from
/// the next start, where Bunshn looks at a project's settings again (`project_trust`). The second
/// is the older name.
pub const NO_WATCH: [(&str, &str); 2] = [
    ("OPENCODE_FILEWATCHER_DISABLE", "1"),
    ("OPENCODE_DISABLE_FILEWATCHER", "1"),
];

/// The action under which the plugin asks.
pub const ASK: &str = "bunshn_asks";

/// The id of Bunshn's plugin, as `GET /api/plugin` names it.
const ID: &str = "bunshn.asks";

const FILES: [(&str, &str); 2] = [
    ("index.js", include_str!("opencode_asks/index.js")),
    ("package.json", include_str!("opencode_asks/package.json")),
];

/// What the card says an "Always" covers.
pub const ALWAYS: &str =
    "This tool, in this thread, until the permission mode changes or Bunshn's server restarts";

/// The check as a server gets it.
pub struct Asks {
    /// The folder of the plugin.
    pub dir: String,
    /// What OpenCode's own tools look like; the plugin is loaded only with that.
    pub own: Option<Value>,
}

/// The card's input, with what an "Always" covers first. An input that is too long for a card is
/// cut as text, so that the card can still be read.
pub fn card(input: &Value) -> Value {
    let with = |input: Value| json!({"always_allow": ALWAYS, "input": input});
    let mut card = with(input.clone());
    let mut keep = APPROVAL_JSON_MAX / 2;
    // With room for what the allow list says there.
    while card.to_string().len() > APPROVAL_JSON_MAX - 1000 {
        card = with(truncate(&input.to_string(), keep).into());
        keep /= 2;
    }
    card
}

/// Why nothing was started, or why the server was ended.
#[derive(Debug)]
pub struct NotInForce;

impl std::fmt::Display for NotInForce {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "Bunshn's check for tools of plugins and tool servers did not load in OpenCode, so \
             nothing was started. Update OpenCode, turn its plugins and tool servers off, or use \
             Bypass.",
        )
    }
}

impl std::error::Error for NotInForce {}

/// Put the plugin into Bunshn's data folder; the absolute path of its folder.
pub fn install(data_dir: &Path) -> io::Result<PathBuf> {
    let dir = std::path::absolute(data_dir.join("opencode-asks"))?;
    fs::create_dir_all(&dir)?;
    for (name, text) in FILES {
        let file = dir.join(name);
        let there = || fs::read(&file).is_ok_and(|b| b == text.as_bytes());
        if there() {
            continue;
        }
        // Several threads may start at once: each sees a whole file.
        let temp = dir.join(format!("{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
        fs::write(&temp, text)?;
        if let Err(e) = fs::rename(&temp, &file) {
            let _ = fs::remove_file(&temp);
            if !there() {
                return Err(e);
            }
        }
    }
    Ok(dir)
}

/// What `GET /api/plugin` says about the check.
#[derive(Debug, PartialEq)]
pub enum Check {
    /// In force, beside the plugins of these names.
    InForce(Vec<String>),
    /// The list is still filling.
    Wait,
    Not,
}

fn builtin(p: &Value) -> bool {
    p["source"]["type"] == "builtin"
}

fn ours(p: &Value, dir: &str) -> bool {
    let at = p["source"]["path"].as_str();
    p["id"] == ID
        && p["source"]["type"] == "local"
        && at.is_some_and(|at| crate::files::same_dir(at, dir))
}

/// `list` is in load order; the plugin in `dir` has to be active and the last that is not
/// OpenCode's own.
pub fn check(list: &Value, dir: &str) -> Check {
    let Some(all) = list["data"].as_array() else {
        return Check::Wait;
    };
    let at = all.iter().rposition(|p| p["id"] == ID);
    // Failed or not last: no need to wait for the rest.
    if at.is_some_and(|at| {
        all[at]["state"]["status"] == "failed" || !all[at + 1..].iter().all(builtin)
    }) {
        return Check::Not;
    }
    let Some(at) = at.filter(|_| crate::opencode_http::plugins_settled(list)) else {
        return Check::Wait;
    };
    let p = &all[at];
    if !(ours(p, dir) && p["state"]["status"] == "active") {
        return Check::Not;
    }
    let others = all.iter().filter(|p| !builtin(p) && !ours(p, dir));
    let mut names: Vec<String> = others.map(plugin_name).collect();
    names.dedup();
    Check::InForce(names)
}

/// There is nothing to ask about: no plugin but OpenCode's own and ours, and no tool server but
/// Bunshn's (`plugins` and `servers` as `GET /api/plugin` and `GET /api/mcp` answer). An empty
/// or unknown answer does not say so.
pub fn nothing_to_ask(plugins: &Value, servers: &Value, dir: &str) -> bool {
    let all = |v: &Value, ok: &dyn Fn(&Value) -> bool| {
        v["data"]
            .as_array()
            .is_some_and(|l| !l.is_empty() && l.iter().all(ok))
    };
    crate::opencode_http::plugins_settled(plugins)
        && all(plugins, &|p| builtin(p) || ours(p, dir))
        && all(servers, &|s| s["name"] == crate::mcp::NAME)
}

fn short(text: &str, max: usize) -> String {
    let mut out: String = text.chars().filter(|c| !c.is_control()).take(max).collect();
    if text.chars().count() > max {
        out.push('\u{2026}');
    }
    out
}

/// A package without its version, a local one by its folder, else its id.
fn plugin_name(p: &Value) -> String {
    let source = &p["source"];
    let name = match source["type"].as_str() {
        Some("package") => source["target"].as_str().map(|t| match t.rfind('@') {
            Some(at) if at > 0 => &t[..at],
            _ => t,
        }),
        Some("local") => source["path"].as_str().and_then(|path| {
            let mut parts = path.rsplit(['/', '\\']).filter(|x| !x.is_empty());
            let last = parts.next()?;
            match last.starts_with("index.") {
                true => parts.next(),
                false => Some(last),
            }
        }),
        _ => None,
    };
    short(name.or(p["id"].as_str()).unwrap_or("unnamed"), 60)
}

/// Where a tool is from: its tool server, else what is known from the plugins that are loaded.
pub fn origin(server: Option<&str>, plugins: &[String]) -> String {
    match (server, plugins) {
        (Some(name), _) => format!("the tool server {}", short(name, 60)),
        (None, [one]) => format!("the plugin {one}"),
        (None, []) => "a plugin".to_owned(),
        (None, many) => format!("a plugin ({})", short(&many.join(", "), 120)),
    }
}

/// The name on the card, which every app asks about as "Use {name}?". It never reads as one of
/// Bunshn's own tools, whatever the tool is called.
pub fn tool_name(action: &str, origin: &str) -> String {
    let name = format!("{} from {origin}", short(action, 100));
    match bunshn_client::words::own_tool(&name) {
        Some(_) => format!("the tool {name}"),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn when_the_check_is_in_force() {
        let own = |status| {
            json!({"id": ID, "source": {"type": "local", "path": "D:/x/opencode-asks"},
                   "state": {"status": status}})
        };
        let inner = json!({"id": "opencode.a", "source": {"type": "builtin"},
            "state": {"status": "active"}});
        let package = json!({"id": "p", "source": {"type": "package", "target": "@s/p@1.2.3"},
            "state": {"status": "active"}});
        let local = json!({"id": "l", "source": {"type": "local", "path": "D:\\a\\mine\\index.js"},
            "state": {"status": "active"}});
        let loading = json!({"id": "w", "state": {"status": "loading"}});
        let elsewhere = json!({"id": ID, "source": {"type": "local", "path": "D:/y"},
            "state": {"status": "active"}});
        let names = |n: &[&str]| Check::InForce(n.iter().map(|x| x.to_string()).collect());
        for (list, want) in [
            (vec![], Check::Wait),
            (vec![&inner, &package], Check::Wait),
            (vec![&loading, &own("active")], Check::Wait),
            (vec![&inner, &own("active"), &inner], names(&[])),
            (
                vec![&package, &local, &own("active")],
                names(&["@s/p", "mine"]),
            ),
            (vec![&own("failed")], Check::Not),
            (vec![&loading, &own("failed")], Check::Not),
            (vec![&own("active"), &package, &loading], Check::Not),
            (vec![&own("active"), &package], Check::Not),
            (vec![&elsewhere], Check::Not),
        ] {
            let list = json!({"data": list});
            assert_eq!(check(&list, "D:/x/opencode-asks"), want, "{list}");
        }

        let dir = "D:/x/opencode-asks";
        let bunshn = json!({"data": [{"name": "bunshn"}]});
        let alone = json!({"data": [inner, own("failed")]});
        assert!(nothing_to_ask(&alone, &bunshn, dir));
        assert!(!nothing_to_ask(&json!({"data": [package]}), &bunshn, dir));
        for servers in [
            json!({"data": [{"name": "bunshn"}, {"name": "mine"}]}),
            json!({"data": []}),
            Value::Null,
        ] {
            assert!(!nothing_to_ask(&alone, &servers, dir), "{servers}");
        }
        assert!(!nothing_to_ask(&json!({"data": []}), &bunshn, dir));
    }

    #[test]
    fn a_long_input_still_makes_a_card() {
        for input in [
            json!({"a": "x".repeat(2 * APPROVAL_JSON_MAX)}),
            json!({"a": "\u{1}".repeat(APPROVAL_JSON_MAX)}),
        ] {
            let card = card(&input).to_string();
            assert!(card.len() <= APPROVAL_JSON_MAX, "{}", card.len());
            assert!(card.starts_with(r#"{"always_allow":"#));
            let read: Value = serde_json::from_str(&card).unwrap();
            assert!(read["input"].is_string());
        }
        let card = card(&json!({"a": 1})).to_string();
        assert!(card.ends_with(r#""input":{"a":1}}"#));
    }

    #[test]
    fn where_a_tool_is_from() {
        let plugins = |n: &[&str]| n.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for (server, names, want) in [
            (Some("mine"), &["a"][..], "the tool server mine"),
            (None, &["a"], "the plugin a"),
            (None, &["a", "b"], "a plugin (a, b)"),
            (None, &[], "a plugin"),
        ] {
            assert_eq!(origin(server, &plugins(names)), want);
        }
        assert!(origin(Some(&"x".repeat(500)), &[]).chars().count() < 100);
        assert_eq!(tool_name("poke", "a plugin"), "poke from a plugin");
        for own in ["bunshn_x", "bunshn.x", "mcp__bunshn__list_threads"] {
            let name = tool_name(own, "a plugin");
            assert_eq!(bunshn_client::words::own_tool(&name), None, "{name}");
        }
    }
}
