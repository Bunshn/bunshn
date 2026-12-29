//! What each harness can run with (`Request::HarnessModels`): its models, the effort levels of
//! each and its extra mode. Asked of the harness in Bunshn's own folder, so no project's settings
//! run, and kept for a while, also in the database for the next start. A turn uses what is kept
//! and never waits for an ask.

use std::{
    collections::HashMap,
    ffi::OsString,
    path::Path,
    time::{Duration, Instant},
};

use bunshn_client::choices::nearest_level;
use bunshn_protocol::{Effort, EffortLevel, ExtraMode, HarnessModel, Provider};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    defaults::key,
    stated::{Model, Names},
    store::Store,
};

pub const KEEP: Duration = Duration::from_secs(600);
/// A longer list is not stored.
const STORED: usize = 1 << 20;
const PROVIDERS: [Provider; 5] = [
    Provider::ClaudeCode,
    Provider::OpenCode,
    Provider::Codex,
    Provider::Grok,
    Provider::Antigravity,
];
/// OpenCode lists nothing until its providers have loaded.
const LOADING: Duration = Duration::from_secs(15);

/// The words of the scale, the best first: `none` or `minimal` stands in for a missing `low`, and
/// OpenCode's `default` for a missing `medium`.
const STEPS: [(Effort, &[&str]); 5] = [
    (Effort::Low, &["low", "minimal", "none"]),
    (Effort::Medium, &["medium", "default"]),
    (Effort::High, &["high"]),
    (Effort::XHigh, &["xhigh"]),
    (Effort::Max, &["max"]),
];

/// The variant of OpenCode that is its extra mode.
pub const PERSISTENT: &str = "persistent";
/// The effort word of Codex that is its extra mode.
pub const ULTRA: &str = "ultra";

/// The levels of a model that has `words`. A word that is not on the scale is left out.
fn levels(words: &[&str]) -> Vec<EffortLevel> {
    let step = |(effort, names): &(Effort, &[&str])| {
        let word = names.iter().find(|n| words.contains(n))?;
        Some(EffortLevel {
            effort: *effort,
            word: (*word).to_owned(),
        })
    };
    STEPS.iter().filter_map(step).collect()
}

fn effort_of(word: &str) -> Option<Effort> {
    let step = STEPS.iter().find(|(_, names)| names.contains(&word));
    step.map(|s| s.0)
}

/// The word of the level that runs for `wanted`.
fn word_of(levels: &[EffortLevel], wanted: Effort) -> Option<String> {
    let effort = nearest_level(wanted, Some(levels))?;
    let level = levels.iter().find(|l| l.effort == effort)?;
    Some(level.word.clone())
}

/// [`word_of`] for a harness that offers `words` now.
pub fn pick_word(words: &[&str], wanted: Effort) -> Option<String> {
    word_of(&levels(words), wanted)
}

/// What to send for `wanted` to `model` of `p`; `None`: it has no levels. With nothing known of
/// the model, the harness's usual word.
pub fn word(model: Option<&HarnessModel>, p: Provider, wanted: Effort) -> Option<String> {
    match model.and_then(|m| m.efforts.as_deref()) {
        Some(levels) => word_of(levels, wanted),
        None => Some(crate::polish::effort_word(p, wanted).to_owned()),
    }
}

/// An OpenCode model without the `#variant` that a name could smuggle in.
pub fn plain(model: &str) -> &str {
    model.split_once('#').map_or(model, |m| m.0)
}

fn extra(name: &str, note: &str, replaces_effort: bool) -> Option<ExtraMode> {
    Some(ExtraMode {
        name: name.to_owned(),
        note: note.to_owned(),
        replaces_effort,
    })
}

/// What one harness listed.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct List {
    pub models: Vec<HarnessModel>,
    /// Other names by which a thread may have one of them.
    also: Vec<(String, HarnessModel)>,
    /// What runs when none is picked.
    default: Option<HarnessModel>,
}

impl List {
    fn find(&self, model: Option<&str>) -> Option<&HarnessModel> {
        let Some(id) = model else {
            return self.default.as_ref();
        };
        let mut also = self.also.iter();
        let listed = self.models.iter().find(|m| m.id == id);
        listed.or_else(|| also.find(|(name, _)| name == id).map(|(_, m)| m))
    }
}

/// The lists, by harness, and when each was read; `None`: by an earlier run of the server.
#[derive(Default)]
pub struct Kept(HashMap<&'static str, (Option<Instant>, List)>);

/// Where the list of `p` is in the `config` table.
fn stored_at(p: Provider) -> String {
    format!("models:{}", key(p))
}

impl Store {
    /// The list of `p`, unless it is due to be asked again.
    pub fn listed(&self, p: Provider) -> Option<Vec<HarnessModel>> {
        let (at, list) = self.kept_models.0.get(key(p))?;
        (at.is_some_and(|at| at.elapsed() < KEEP)).then(|| list.models.clone())
    }

    pub fn keep_models(&mut self, p: Provider, list: List) {
        let json = serde_json::to_string(&list).ok();
        let json = json.filter(|j| j.len() <= STORED);
        // Only the next start misses what is not written.
        let _ = self.set_config(&stored_at(p), json.as_deref());
        self.kept_models
            .0
            .insert(key(p), (Some(Instant::now()), list));
    }

    /// The lists of earlier runs. One that no longer reads is left out.
    pub(crate) fn load_models(&mut self) {
        for p in PROVIDERS {
            let json = self.config(&stored_at(p));
            if let Some(list) = json.and_then(|j| serde_json::from_str(&j).ok()) {
                self.kept_models.0.insert(key(p), (None, list));
            }
        }
    }

    /// What is known of `model` of `p`; `None` for the model: the one that runs when none is
    /// picked. Also from an old list: a model's levels rarely change.
    pub fn listed_model(&self, p: Provider, model: Option<&str>) -> Option<HarnessModel> {
        let (_, list) = self.kept_models.0.get(key(p))?;
        let plain = model.map(|m| if p == Provider::OpenCode { plain(m) } else { m });
        list.find(plain).cloned()
    }

    /// Whether the list of `p` was read since the server started.
    pub fn knows(&self, p: Provider) -> bool {
        self.kept_models
            .0
            .get(key(p))
            .is_some_and(|k| k.0.is_some())
    }

    /// Whether anything is known of `p`, however old.
    pub fn has_list(&self, p: Provider) -> bool {
        self.kept_models.0.contains_key(key(p))
    }

    /// Every model of the kept lists, under all its names.
    pub fn model_names(&self) -> Names {
        let mut names = Names::default();
        for p in PROVIDERS {
            let Some((_, list)) = self.kept_models.0.get(key(p)) else {
                continue;
            };
            let also = |m: &HarnessModel| {
                let its = list.also.iter().filter(|(_, x)| x.id == m.id);
                let all = its.map(|(name, _)| name.clone()).chain([m.id.clone()]);
                // "default" is no model's name.
                all.filter(|n| n != "default").collect::<Vec<_>>()
            };
            let mut seen = Vec::new();
            let listed = list.models.iter().chain(list.also.iter().map(|a| &a.1));
            for m in listed.chain(list.default.iter()) {
                if seen.contains(&&m.id) {
                    continue;
                }
                seen.push(&m.id);
                names.models.push(Model {
                    harness: p,
                    ids: also(m),
                    name: if m.id == "default" {
                        String::new()
                    } else {
                        m.name.clone()
                    },
                });
            }
            if let Some(first) = list
                .default
                .as_ref()
                .and_then(|d| also(d).into_iter().next())
            {
                names.defaults.push((p, first));
            }
        }
        names
    }

    /// [`word`] with what is kept.
    pub fn effort_word(&self, p: Provider, model: Option<&str>, wanted: Effort) -> Option<String> {
        word(self.listed_model(p, model).as_ref(), p, wanted)
    }
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn words<'a>(v: &'a Value, key: &'a str) -> Vec<&'a str> {
    let word = |w: &'a Value| if key.is_empty() { w } else { &w[key] }.as_str();
    array(v).iter().filter_map(word).collect()
}

/// The default effort of a Claude model, which it does not say (its documentation does).
fn claude_default(resolved: &str) -> Effort {
    let name = resolved.split('[').next().unwrap_or_default();
    // A date is no part of the version.
    let mut version = name
        .split('-')
        .filter(|p| p.len() <= 2)
        .filter_map(|p| p.parse::<u32>().ok());
    let version = (version.next().unwrap_or(0), version.next().unwrap_or(0));
    if version >= (5, 5) {
        Effort::Medium
    } else if version == (4, 7) && name.contains("opus") {
        Effort::XHigh
    } else {
        Effort::High
    }
}

/// Claude's `initialize` and `get_settings` answers.
fn parse_claude(init: &Value, settings: &Value) -> List {
    let listed = array(&init["models"]);
    // An older Claude says nothing of effort at all.
    let says = |m: &Value| !m["supportsEffort"].is_null() || !m["supportedEffortLevels"].is_null();
    let says = listed.iter().any(says);
    let applied = &settings["applied"];
    let ultracode = applied["ultracodeAvailable"] == true;
    let mut list = List::default();
    for m in listed {
        let Some(id) = m["value"].as_str() else {
            continue;
        };
        let resolved = m["resolvedModel"].as_str().unwrap_or(id);
        let efforts = says.then(|| match m["supportsEffort"] == true {
            true => levels(&words(&m["supportedEffortLevels"], "")),
            false => Vec::new(),
        });
        let has = efforts.as_deref().unwrap_or_default();
        let default_effort = nearest_level(claude_default(resolved), Some(has));
        let workflows = ultracode && has.iter().any(|l| l.effort == Effort::XHigh);
        let note = "Starts many agents by itself. Reaches your limit sooner.";
        let model = HarnessModel {
            id: id.to_owned(),
            name: m["displayName"].as_str().unwrap_or(id).to_owned(),
            efforts,
            default_effort,
            extra: workflows.then(|| extra("Ultracode", note, false)).flatten(),
        };
        if applied["model"] == resolved || (list.default.is_none() && id == "default") {
            list.default = Some(model.clone());
        }
        list.also.push((resolved.to_owned(), model.clone()));
        // "default" is the clients' own first row.
        if id != "default" {
            list.models.push(model);
        }
    }
    list
}

/// Codex's `config/read` and `model/list` answers.
fn parse_codex(config: &Value, answer: &Value) -> List {
    let picked = crate::defaults::parse_codex(config, answer).0;
    let mut list = List::default();
    for m in array(&answer["data"]) {
        let Some(id) = m["id"].as_str().or(m["model"].as_str()) else {
            continue;
        };
        let offered = &m["supportedReasoningEfforts"];
        let offered = offered
            .is_array()
            .then(|| words(offered, "reasoningEffort"));
        let ultra = offered.as_ref().is_some_and(|w| w.contains(&ULTRA));
        let note = "Hands work to sub-agents. Always runs at the highest effort.";
        let model = HarnessModel {
            id: id.to_owned(),
            name: m["displayName"].as_str().unwrap_or(id).to_owned(),
            efforts: offered.map(|w| levels(&w)),
            default_effort: m["defaultReasoningEffort"].as_str().and_then(effort_of),
            extra: ultra.then(|| extra("Ultra", note, true)).flatten(),
        };
        if picked.as_ref().is_some_and(|p| p.id == id) {
            list.default = Some(model.clone());
        }
        if let Some(other) = m["model"].as_str().filter(|o| *o != id) {
            list.also.push((other.to_owned(), model.clone()));
        }
        if m["hidden"] != true {
            list.models.push(model);
        }
    }
    list
}

/// OpenCode's `/api/model` and `/api/model/default` answers.
fn parse_opencode(answer: &Value, default: &Value) -> List {
    let full = |m: &Value| {
        Some(format!(
            "{}/{}",
            m["providerID"].as_str()?,
            m["id"].as_str()?
        ))
    };
    let picked = full(&default["data"]);
    let mut list = List::default();
    for m in array(&answer["data"]) {
        let Some(id) = full(m).filter(|_| m["enabled"] != false) else {
            continue;
        };
        let offered = words(&m["variants"], "id");
        let note = "Works on until the result is checked. Can run long.";
        let model = HarnessModel {
            name: m["name"].as_str().unwrap_or(&id).to_owned(),
            efforts: m["variants"].is_array().then(|| levels(&offered)),
            // The provider decides.
            default_effort: None,
            extra: offered
                .contains(&PERSISTENT)
                .then(|| extra("Persistent", note, true))
                .flatten(),
            id,
        };
        if picked.as_ref() == Some(&model.id) {
            list.default = Some(model.clone());
        }
        list.models.push(model);
    }
    list
}

/// A new ACP session (Grok, Antigravity). It says the levels of the model it is on, and of no
/// other: the recorded sessions do not show that the levels change with the model.
pub fn parse_acp(session: &Value) -> List {
    let options = array(&session["configOptions"]);
    let option = |id: &str, category: &str| {
        let mut all = options.iter();
        all.find(|o| o["id"] == id || o["category"] == category)
    };
    let mut list = List::default();
    let Some(models) = option("model", "model") else {
        return list;
    };
    let thought = option("reasoning_effort", "thought_level");
    let current = &models["currentValue"];
    for m in array(&models["options"]) {
        let Some(id) = m["value"].as_str() else {
            continue;
        };
        let thought = thought.filter(|_| m["value"] == *current);
        let model = HarnessModel {
            id: id.to_owned(),
            name: m["name"].as_str().unwrap_or(id).to_owned(),
            efforts: thought.map(|t| levels(&words(&t["options"], "value"))),
            default_effort: thought.and_then(|t| effort_of(t["currentValue"].as_str()?)),
            extra: None,
        };
        if m["value"] == *current {
            list.default = Some(model.clone());
        }
        list.models.push(model);
    }
    list
}

pub async fn claude(bin: &OsString, dir: &Path) -> anyhow::Result<List> {
    let (init, settings) = crate::defaults::claude_answers(bin, dir).await?;
    Ok(parse_claude(&init, &settings))
}

pub async fn codex(codex: &crate::codex::CodexAdapter) -> anyhow::Result<List> {
    let (config, answer) = codex.config_and_models().await?;
    Ok(parse_codex(&config, &answer))
}

pub async fn opencode(bin: &OsString, dir: &Path) -> anyhow::Result<List> {
    let folder = crate::http::encode(&dir.to_string_lossy().replace('\\', "/"));
    let at = format!("?location%5Bdirectory%5D={folder}");
    crate::defaults::with_opencode(bin, dir, false, async |ep| {
        let get = async |path: &str| {
            let path = format!("{path}{at}");
            let header = [("x-opencode-directory", folder.as_str())];
            ep.request("GET", &path, None, &header).await
        };
        let until = Instant::now() + LOADING;
        let answer = loop {
            let v = get("/api/model").await?;
            if !array(&v["data"]).is_empty() || Instant::now() > until {
                break v;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        // Without it only "no model picked" is not known.
        let default = get("/api/model/default").await.unwrap_or_default();
        Ok(parse_opencode(&answer, &default))
    })
    .await
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_defaults_of_claude_models() {
        for (model, want) in [
            ("claude-opus-5-6", Effort::Medium),
            ("claude-fable-5-5[1m]", Effort::Medium),
            ("claude-sonnet-6", Effort::Medium),
            ("claude-sonnet-5", Effort::High),
            ("claude-opus-4-7", Effort::XHigh),
            ("claude-sonnet-4-6", Effort::High),
            ("claude-haiku-4-5-20251001", Effort::High),
        ] {
            assert_eq!(claude_default(model), want, "{model}");
        }
    }

    /// An older Claude says nothing of effort: not the same as a model that has none.
    #[test]
    fn a_claude_that_says_nothing_of_effort() {
        let init = json!({"models": [{"value": "opus", "resolvedModel": "claude-opus-5-5"}]});
        let list = parse_claude(&init, &Value::Null);
        assert_eq!(list.models[0].efforts, None);
        let word = word(list.find(Some("opus")), Provider::ClaudeCode, Effort::Max);
        assert_eq!(word.as_deref(), Some("max"));
    }
}
