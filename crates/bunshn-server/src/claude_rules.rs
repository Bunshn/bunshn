//! What the user, or their organization, has set up in Claude Code to hold back its tools, as far as
//! it counts for scripts (`code_mode.rs`). Claude heeds it before a direct call and sees nothing of
//! what a script calls. So rules are read here for each call, and where a hook could block one there
//! are no scripts. Whatever cannot be read counts as such a hook.
//!
//! Where Claude Code has these: its docs on settings, managed settings, hooks and plugin loading.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    near,
    skill_check::{self, main_checkout, read_file, roots},
};

/// The most bytes of one file. The list of a marketplace can be long.
const READ_MAX: u64 = 16 << 20;
/// How deep folders are looked through. What is deeper counts as not read.
const DEPTH_MAX: usize = 16;
/// The hooks that can hold a call back.
const EVENTS: [&str; 2] = ["PreToolUse", "PermissionRequest"];
/// Claude's own tools that do what a script's `run` does.
const SHELLS: [&str; 2] = ["Bash", "PowerShell"];
/// They load plugins that Bunshn does not see.
const ELSEWHERE: [&str; 4] = [
    "CLAUDE_CODE_SYNC_PLUGIN_INSTALL",
    "CLAUDE_CODE_PLUGIN_DIRS",
    "CLAUDE_CODE_PLUGIN_SEED_DIR",
    "CLAUDE_CODE_PLUGIN_CACHE_DIR",
];

const HOOK: &str = "A hook in Claude Code may block tools, and would not see the calls in a script";
const MANAGED: &str = "Your organization manages Claude Code with rules that Bunshn does not read";
const MOVED: &str =
    "The settings of Claude Code move its folder to a place that Bunshn does not read";
const PLUGINS: &str = "Claude Code has plugins from a place that Bunshn does not read";

/// Where Claude Code looks.
pub struct Places {
    /// Its folder for the user.
    pub home: PathBuf,
    managed: PathBuf,
    /// The organization has rules that only the system has.
    policy: bool,
    /// The environment has one of [`ELSEWHERE`].
    elsewhere: bool,
    /// Of one thread.
    pub project: Option<skill_check::Places>,
}

/// Why there are no scripts, for the user and the agent.
#[derive(Debug, PartialEq)]
pub struct Barred {
    pub why: String,
    /// On the whole computer, and not only in this project.
    pub everywhere: bool,
}

/// The user's settings for Claude Code say that it asks before this tool.
#[derive(Debug)]
pub struct AskFirst;

impl Places {
    pub fn new(home: PathBuf, project: Option<skill_check::Places>) -> Self {
        let managed = if cfg!(windows) {
            r"C:\Program Files\ClaudeCode"
        } else if cfg!(target_os = "macos") {
            "/Library/Application Support/ClaudeCode"
        } else {
            "/etc/claude-code"
        };
        let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        Self {
            home,
            managed: managed.into(),
            policy: policy(),
            elsewhere: ELSEWHERE.into_iter().any(set),
            project,
        }
    }

    fn opened<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut dirs = vec![self.home.clone(), self.managed.clone()];
        dirs.extend(self.project.iter().flat_map(skill_check::Places::dirs));
        near::opened(dirs, f)
    }

    /// The settings of the organization that are in files. What its server sent is kept in one too.
    fn of_managed(&self) -> Result<Vec<PathBuf>, String> {
        let mut files = list(&self.managed.join("managed-settings.d"))?;
        files.retain(|f| f.extension().is_some_and(|e| e == "json"));
        files.push(self.managed.join("managed-settings.json"));
        files.push(self.home.join("remote-settings.json"));
        Ok(files)
    }

    fn of_project(&self) -> Vec<PathBuf> {
        let Some(p) = &self.project else {
            return Vec::new();
        };
        let claude = p.cwd.join(".claude");
        let mut files = vec![
            claude.join("settings.json"),
            claude.join("settings.local.json"),
        ];
        // Elsewhere that one is at the top of the repository, and a worktree has its main checkout's.
        if cfg!(not(windows)) {
            for dir in p.cwd.ancestors() {
                let both = [Some(dir.to_path_buf()), main_checkout(dir)];
                let both = both.into_iter().flatten();
                files.extend(both.map(|d| d.join(".claude/settings.local.json")));
            }
        }
        files
    }

    /// Why a hook could hold back one of `tools`, by the names that Claude has for them.
    pub fn barred(&self, tools: &[String]) -> Option<Barred> {
        self.opened(|| {
            let why = |r: Result<Option<String>, String>| r.unwrap_or_else(Some);
            let mut plugins = BTreeMap::new();
            let all = why(self.of_user(tools, &mut plugins));
            let (why, everywhere) = match all {
                Some(why) => (why, true),
                None => (why(self.of_thread(tools, &mut plugins))?, false),
            };
            Some(Barred { why, everywhere })
        })
    }

    fn of_user(
        &self,
        tools: &[String],
        plugins: &mut BTreeMap<String, bool>,
    ) -> Result<Option<String>, String> {
        if self.policy {
            return Ok(Some(MANAGED.into()));
        }
        if self.elsewhere {
            return Ok(Some(PLUGINS.into()));
        }
        for file in self.of_managed()? {
            let settings = json(&file)?.unwrap_or_default();
            // A program that says what the rules are.
            if !settings["policyHelper"].is_null() {
                return Ok(Some(MANAGED.into()));
            }
            if let Some(why) = in_settings(&settings, tools, plugins) {
                return Ok(Some(why));
            }
        }
        let settings = json(&self.home.join("settings.json"))?.unwrap_or_default();
        if let Some(why) = in_settings(&settings, tools, plugins) {
            return Ok(Some(why));
        }
        let hook = in_folder(&self.home, tools, true)?
            || in_folder(&self.managed.join(".claude"), tools, true)?
            || in_synced(&self.home.join("skills/synced"), tools, 0)?
            || self.in_plugins(tools, plugins)?
            || in_synced(&self.home.join("plugins/synced"), tools, 0)?;
        Ok(hook.then(|| HOOK.into()))
    }

    fn of_thread(
        &self,
        tools: &[String],
        plugins: &mut BTreeMap<String, bool>,
    ) -> Result<Option<String>, String> {
        let Some(project) = &self.project else {
            return Ok(None);
        };
        let before = plugins.clone();
        let mut folders: Vec<PathBuf> = project.folders.iter().map(PathBuf::from).collect();
        for file in self.of_project() {
            let settings = json(&file)?.unwrap_or_default();
            if let Some(why) = in_settings(&settings, tools, plugins) {
                return Ok(Some(why));
            }
            let more = settings["permissions"]["additionalDirectories"].as_array();
            let more = more.into_iter().flatten().filter_map(Value::as_str);
            folders.extend(more.map(|dir| match dir.strip_prefix('~') {
                Some(rest) => crate::shared::home().join(rest.trim_start_matches(['/', '\\'])),
                None => project.cwd.join(dir),
            }));
        }
        // Of an additional folder's settings Claude takes only the plugins.
        for folder in &folders {
            for name in ["settings.json", "settings.local.json"] {
                let file = folder.join(".claude").join(name);
                turned_on(&json(&file)?.unwrap_or_default(), plugins);
            }
        }
        if *plugins != before && self.in_plugins(tools, plugins)? {
            return Ok(Some(HOOK.into()));
        }
        for root in roots("", project).into_iter().chain(folders) {
            if in_folder(&root.join(".claude"), tools, true)? {
                return Ok(Some(HOOK.into()));
            }
        }
        Ok(None)
    }

    /// The plugins that some settings turn on, and the installed ones that none speak of.
    fn in_plugins(
        &self,
        tools: &[String],
        plugins: &BTreeMap<String, bool>,
    ) -> Result<bool, String> {
        let at = self.home.join("plugins");
        let of = |name: &str| json(&at.join(name)).map(Option::unwrap_or_default);
        let installed = of("installed_plugins.json")?;
        let installed = match &installed["plugins"] {
            Value::Null => BTreeMap::new(),
            Value::Object(all) => all.iter().collect(),
            _ => return Err(unread(&at.join("installed_plugins.json"))),
        };
        // One that is installed for a project is on only where that project's settings say so.
        let for_all = |copies: &Value| {
            let mut copies = copies.as_array().into_iter().flatten();
            copies.any(|c| c["scope"] != "project" && c["scope"] != "local")
        };
        let unsaid = installed
            .iter()
            .filter(|(id, copies)| !plugins.contains_key(**id) && for_all(copies))
            .map(|(id, _)| *id);
        let on = plugins.iter().filter(|(_, on)| **on).map(|(id, _)| id);
        let on: Vec<&String> = on.chain(unsaid).collect();
        if on.is_empty() {
            return Ok(false);
        }
        let markets = [
            of("known_marketplaces.json")?,
            of("known_marketplaces_claudeai.json")?,
        ];
        for id in on {
            let copies = installed.get(id).and_then(|c| c.as_array());
            let (name, market) = id.rsplit_once('@').unwrap_or((id, ""));
            let place = markets
                .iter()
                .find_map(|m| m[market]["installLocation"].as_str());
            let Some(place) = place.map(Path::new) else {
                // Claude cannot load what is neither installed nor listed anywhere.
                match copies {
                    Some(_) => return Err(PLUGINS.into()),
                    None => continue,
                }
            };
            // The list of its marketplace can give a plugin hooks.
            let (root, list) = match json(&place.join(".claude-plugin/marketplace.json"))? {
                Some(list) => (place, list),
                // Or that file itself.
                None if near::metadata(place).is_ok_and(|m| m.is_file()) => {
                    let dir = place.parent().unwrap_or(place);
                    let top = dir.parent().filter(|_| dir.ends_with(".claude-plugin"));
                    (top.unwrap_or(dir), json(place)?.unwrap_or_default())
                }
                None => return Err(PLUGINS.into()),
            };
            let entries = list["plugins"].as_array().into_iter().flatten();
            for entry in entries.filter(|e| e["name"] == name) {
                if holds(&entry["hooks"], tools) {
                    return Ok(true);
                }
                // One in the folder of its marketplace can load from there, and with no record.
                let base = list["metadata"]["pluginRoot"].as_str().unwrap_or_default();
                let source = entry["source"].as_str().map(|s| root.join(base).join(s));
                match source {
                    Some(dir) if is_dir(&dir)? => {
                        if in_plugin(&dir, tools)? {
                            return Ok(true);
                        }
                    }
                    _ if copies.is_none() => return Err(PLUGINS.into()),
                    _ => {}
                }
            }
            for copy in copies.into_iter().flatten() {
                let root = copy["installPath"]
                    .as_str()
                    .ok_or_else(|| PLUGINS.to_owned())?;
                if in_plugin(Path::new(root), tools)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// What the rules of the settings say of `tool` of Bunshn. `Err` if they deny it.
    pub fn rule(&self, tool: &str) -> Result<Option<AskFirst>, String> {
        self.opened(|| {
            let mut files = self.of_managed()?;
            files.push(self.home.join("settings.json"));
            files.extend(self.of_project());
            let mut ask = None;
            for file in files {
                // What cannot be read may hold a rule.
                let settings = json(&file)?.unwrap_or_default();
                let has = |kind: &str| {
                    let rules = settings["permissions"][kind].as_array();
                    let mut rules = rules.into_iter().flatten().filter_map(Value::as_str);
                    rules.any(|r| names(r, tool))
                };
                if has("deny") {
                    return Err(match tool {
                        "run_command" => "the settings of Claude Code deny some commands or all, \
                                          so a script runs none; use your own shell tool"
                            .into(),
                        _ => format!("the settings of Claude Code deny {tool}"),
                    });
                }
                if has("ask") {
                    ask = Some(AskFirst);
                }
            }
            Ok(ask)
        })
    }
}

fn unread(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    format!("{name} of Claude Code cannot be read, and may hold a hook or a rule that blocks tools")
}

/// What is in `file`. `None` if there is none.
fn json(file: &Path) -> Result<Option<Value>, String> {
    let text = match read_file(file, READ_MAX) {
        Err(e) if skill_check::gone(&e) => return Ok(None),
        read => read.map_err(|_| unread(file))?,
    };
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&text);
    if text.trim_ascii().is_empty() {
        return Ok(None);
    }
    let all: Value = serde_json::from_slice(text).map_err(|_| unread(file))?;
    all.is_object()
        .then_some(Some(all))
        .ok_or_else(|| unread(file))
}

/// What is in the folder `dir`; nothing if there is none.
fn list(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = match near::read_dir(dir) {
        Err(e) if skill_check::gone(&e) => return Ok(Vec::new()),
        read => read.map_err(|_| unread(dir))?,
    };
    let paths = entries.map(|e| e.map(|e| e.path()).map_err(|_| unread(dir)));
    paths.collect()
}

fn metadata(at: &Path) -> Result<Option<std::fs::Metadata>, String> {
    match near::metadata(at) {
        Err(e) if skill_check::gone(&e) => Ok(None),
        read => read.map(Some).map_err(|_| unread(at)),
    }
}

fn is_dir(at: &Path) -> Result<bool, String> {
    Ok(metadata(at)?.is_some_and(|m| m.is_dir()))
}

/// Note which plugins `settings` turn on and off. On anywhere is on.
fn turned_on(settings: &Value, plugins: &mut BTreeMap<String, bool>) {
    for (id, on) in settings["enabledPlugins"].as_object().into_iter().flatten() {
        *plugins.entry(id.clone()).or_default() |= *on != false;
    }
}

fn in_settings(
    settings: &Value,
    tools: &[String],
    plugins: &mut BTreeMap<String, bool>,
) -> Option<String> {
    turned_on(settings, plugins);
    if holds(&settings["hooks"], tools) {
        return Some(HOOK.into());
    }
    if !settings["env"]["CLAUDE_CONFIG_DIR"].is_null() {
        return Some(MOVED.into());
    }
    let moved = ELSEWHERE
        .iter()
        .any(|name| !settings["env"][name].is_null());
    moved.then(|| PLUGINS.into())
}

/// Whether one of `hooks`, by their events, could hold back one of `tools`.
fn holds(hooks: &Value, tools: &[String]) -> bool {
    let Some(hooks) = hooks.as_object() else {
        return !hooks.is_null();
    };
    EVENTS.iter().any(|event| match hooks.get(*event) {
        None | Some(Value::Null) => false,
        Some(Value::Array(groups)) => groups.iter().any(|g| match &g["matcher"] {
            Value::String(matcher) => could_match(matcher, tools),
            _ => true,
        }),
        Some(_) => true,
    })
}

/// Whether `matcher` of a hook matches one of `tools`: a list of names, or a regular expression of
/// JavaScript. Of those only simple ones are read, and any other one counts.
fn could_match(matcher: &str, tools: &[String]) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_- ,|".contains(c);
    if matcher.trim().is_empty() || matcher == "*" {
        return true;
    }
    if matcher.chars().all(plain) {
        let mut named = matcher.split([',', '|']).map(str::trim);
        return named.any(|n| tools.iter().any(|t| t == n));
    }
    // `^(A|B)$` is `^A$|^B$`.
    let group = matcher
        .strip_prefix("^(")
        .and_then(|m| m.strip_suffix(")$"));
    let one = |part: &str| {
        let (start, part) = match part.strip_prefix('^') {
            Some(rest) => ("", rest),
            None => ("*", part),
        };
        let (end, part) = match part.strip_suffix('$') {
            Some(rest) => ("", rest),
            None => ("*", part),
        };
        let part = part.replace(".*", "\0");
        if part.contains(|c: char| c != '\0' && !plain(c)) {
            return true;
        }
        let (start, end) = match group {
            Some(_) => ("", ""),
            None => (start, end),
        };
        let pattern = format!("{start}{}{end}", part.replace('\0', "*"));
        tools.iter().any(|t| fits(&pattern, t))
    };
    group.unwrap_or(matcher).split('|').any(one)
}

/// Whether `name` is `pattern`, in which `*` stands for any part.
fn fits(pattern: &str, name: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(mut left) = name.strip_prefix(start) else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let end = parts.pop().unwrap_or_default();
    for part in parts {
        match left.find(part) {
            Some(at) => left = &left[at + part.len()..],
            None => return false,
        }
    }
    left.ends_with(end)
}

/// Whether a rule of the settings is about `tool` of Bunshn: by its name, by that of the server, or
/// with `*` for any part. One about some commands of a shell counts for all that a script runs.
fn names(rule: &str, tool: &str) -> bool {
    let rule = rule.trim();
    let server = format!("mcp__{}", crate::mcp::NAME);
    let shell = |s: &&str| {
        fits(rule, s) || (rule.strip_prefix(*s)).is_some_and(|rest| rest.starts_with('('))
    };
    rule == server
        || fits(rule, &format!("{server}__{tool}"))
        || (tool == "run_command" && SHELLS.iter().any(shell))
}

/// The names that Claude has for what a script can call. `all` are Bunshn's names.
pub fn tools(all: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut names: Vec<String> = SHELLS.map(str::to_owned).into();
    for name in all {
        // A hook can know a shared server by its own name.
        if name.contains("__") {
            names.push(format!("mcp__{name}"));
        }
        names.push(format!("mcp__{}__{name}", crate::mcp::NAME));
    }
    names
}

/// Whether the plugin in `root` has such a hook, or is a mod: a program inside of Claude.
fn in_plugin(root: &Path, tools: &[String]) -> Result<bool, String> {
    let in_file = |v: &Value| !v["modules"].is_null() || holds(&v["hooks"], tools);
    if let Some(hooks) = json(&root.join("hooks/hooks.json"))?
        && in_file(&hooks)
    {
        return Ok(true);
    }
    let manifest = json(&root.join(".claude-plugin/plugin.json"))?.unwrap_or_default();
    let named = match &manifest["hooks"] {
        Value::Array(all) => all.iter().collect(),
        Value::Null => Vec::new(),
        one => vec![one],
    };
    for hooks in named {
        let has = match hooks {
            Value::String(path) => {
                let file = root.join(path);
                in_file(&json(&file)?.ok_or_else(|| unread(&file))?)
            }
            inline => !inline["modules"].is_null() || holds(inline, tools),
        };
        if has {
            return Ok(true);
        }
    }
    Ok(brings(&root.join("SKILL.md"))? || in_folder(root, tools, false)?)
}

/// Whether a skill, command or agent in `dir` brings such a hook, whatever it is for; with
/// `plugins` also a plugin among the skills.
fn in_folder(dir: &Path, tools: &[String], plugins: bool) -> Result<bool, String> {
    for skill in list(&dir.join("skills"))? {
        if brings(&skill.join("SKILL.md"))?
            || plugins
                && metadata(&skill.join(".claude-plugin"))?.is_some()
                && in_plugin(&skill, tools)?
        {
            return Ok(true);
        }
    }
    Ok(below(&dir.join("agents"), 0)? || below(&dir.join("commands"), 0)?)
}

fn below(dir: &Path, depth: usize) -> Result<bool, String> {
    if depth > DEPTH_MAX {
        return Err(unread(dir));
    }
    for at in list(dir)? {
        let md = |at: &Path| at.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"));
        if match is_dir(&at)? {
            true => below(&at, depth + 1)?,
            false => md(&at) && brings(&at)?,
        } {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the head of `file` names one of [`EVENTS`].
fn brings(file: &Path) -> Result<bool, String> {
    let text = match read_file(file, READ_MAX) {
        Err(e) if skill_check::gone(&e) => return Ok(false),
        read => read.map_err(|_| unread(file))?,
    };
    let text = String::from_utf8_lossy(&text);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let head = text
        .strip_prefix("---")
        .map(|rest| rest.split("\n---").next());
    let head = head.flatten().unwrap_or_default();
    Ok(EVENTS.iter().any(|e| head.contains(e)))
}

/// The plugins and skills that Claude took from the user's account: folders in folders, in no list.
fn in_synced(dir: &Path, tools: &[String], depth: usize) -> Result<bool, String> {
    if depth > DEPTH_MAX {
        return Err(unread(dir));
    }
    if metadata(&dir.join("hooks/hooks.json"))?.is_some()
        || metadata(&dir.join(".claude-plugin"))?.is_some()
    {
        return in_plugin(dir, tools);
    }
    // What else a skill has is not looked at: it can be thousands of files.
    let skill = dir.join("SKILL.md");
    if metadata(&skill)?.is_some() {
        return brings(&skill);
    }
    for at in list(dir)? {
        if is_dir(&at)? && in_synced(&at, tools, depth + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the organization has set rules in the registry. That they are there is enough.
#[cfg(windows)]
fn policy() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
        .into_iter()
        .any(|root| in_registry(root, r"SOFTWARE\Policies\ClaudeCode", "Settings"))
}

/// Whether there is such a value, also one that this user may not read.
#[cfg(windows)]
fn in_registry(root: windows_sys::Win32::System::Registry::HKEY, key: &str, name: &str) -> bool {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        System::Registry::{RRF_RT_ANY, RegGetValueW},
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(key), wide(name));
    // SAFETY: null-terminated UTF-16 names, and nothing is asked for but whether it is there.
    let found = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_ANY,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    ![ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND].contains(&found)
}

/// Whether the organization has set rules in a profile, for the computer or for a user.
#[cfg(target_os = "macos")]
fn policy() -> bool {
    in_profiles(Path::new("/Library/Managed Preferences"))
}

#[cfg(any(target_os = "macos", test))]
fn in_profiles(all: &Path) -> bool {
    let there = |dir: &Path| {
        let file = std::fs::symlink_metadata(dir.join("com.anthropic.claudecode.plist"));
        file.map_or_else(|e| !skill_check::gone(&e), |_| true)
    };
    let users = std::fs::read_dir(all).into_iter().flatten().flatten();
    there(all)
        || users
            .map(|e| e.path())
            .any(|dir| dir.is_dir() && there(&dir))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn policy() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(file: PathBuf, text: impl ToString) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text.to_string()).unwrap();
    }

    /// A computer with nothing set up, and a project on it.
    fn computer() -> Places {
        let dir = crate::temp::temp_dir("claude-rules");
        let (home, cwd) = (dir.join("home"), dir.join("project"));
        std::fs::create_dir_all(&cwd).unwrap();
        Places {
            project: Some(skill_check::Places {
                cwd,
                folders: vec![dir.join("extra").to_string_lossy().into_owned()],
                // Not the folder of who runs the tests.
                own: vec![home.clone(), crate::shared::home().join(".claude")],
            }),
            managed: dir.join("managed"),
            home,
            policy: false,
            elsewhere: false,
        }
    }

    fn some_tools() -> Vec<String> {
        tools(["send_message", "github__delete"].map(str::to_owned))
    }

    fn hook(matcher: &str) -> Value {
        json!({"PreToolUse": [{"matcher": matcher, "hooks": []}]})
    }

    #[test]
    fn a_matcher_that_could_be_about_a_tool_of_a_script_counts() {
        for (matcher, is) in [
            ("", true),
            ("*", true),
            (".*", true),
            ("Bash", true),
            ("Edit, PowerShell", true),
            ("^Bash$|^Edit$", true),
            ("^(Edit|Bash)$", true),
            ("mcp__.*", true),
            ("mcp__bunshn__send_message", true),
            ("mcp__.*__delete", true),
            ("mcp__github__.*", true),
            // Only these characters: a whole name.
            ("message", false),
            ("message$", true),
            // Not read, so it counts.
            ("^(?!Edit)", true),
            ("[A-Z]dit", true),
            ("Edit|Write", false),
            ("Edit.*", false),
            ("^(Edit|Write)$", false),
            ("mcp__memory__.*", false),
            // Claude compares these as a name.
            ("mcp__bunshn", false),
        ] {
            assert_eq!(could_match(matcher, &some_tools()), is, "{matcher}");
        }
        let tools = some_tools();
        assert!(holds(
            &json!({"PermissionRequest": [{"hooks": []}]}),
            &tools
        ));
        assert!(!holds(
            &json!({"PostToolUse": [{"hooks": []}], "PreToolUse": []}),
            &tools
        ));
        // Not the shape that Claude takes.
        assert!(holds(&json!([]), &tools) && holds(&json!({"PreToolUse": {}}), &tools));
    }

    #[test]
    fn a_hook_counts_wherever_claude_takes_it_from() {
        let none = computer();
        assert_eq!(none.barred(&some_tools()), None);
        type Set = fn(&Places);
        fn project(p: &Places) -> PathBuf {
            p.project.as_ref().unwrap().cwd.join(".claude")
        }
        fn settings() -> Value {
            json!({"hooks": hook("Bash")})
        }
        /// An installed plugin; `on`: what the settings say of it.
        fn plugin(p: &Places, on: Option<bool>, entry: Value) -> PathBuf {
            let (market, root) = (p.home.join("market"), p.home.join("cache/p"));
            let at = p.home.join("plugins");
            write(
                at.join("known_marketplaces.json"),
                json!({"m": {"installLocation": market}}),
            );
            write(
                market.join(".claude-plugin/marketplace.json"),
                json!({"plugins": [entry]}),
            );
            let installed = json!({"plugins": {"p@m": [{"installPath": root}]}});
            write(at.join("installed_plugins.json"), installed);
            if let Some(on) = on {
                write(
                    p.home.join("settings.json"),
                    json!({"enabledPlugins": {"p@m": on}}),
                );
            }
            root
        }
        const MD: &str = "---\nname: x\nhooks:\n  PreToolUse:\n    - matcher: Edit\n---\n";
        let cases: [(&str, bool, Set); 30] = [
            ("user", true, |p| {
                write(p.home.join("settings.json"), settings())
            }),
            ("no json", true, |p| {
                write(p.home.join("settings.json"), "{ // no")
            }),
            ("managed", true, |p| {
                write(p.managed.join("managed-settings.json"), settings())
            }),
            ("managed part", true, |p| {
                write(p.managed.join("managed-settings.d/a.json"), settings())
            }),
            ("from its server", true, |p| {
                write(p.home.join("remote-settings.json"), settings())
            }),
            ("a program decides", true, |p| {
                let helper = json!({"policyHelper": {"path": "x"}});
                write(p.managed.join("managed-settings.json"), helper)
            }),
            ("plugins elsewhere", true, |p| {
                let env = json!({"env": {"CLAUDE_CODE_PLUGIN_DIRS": "x"}});
                write(p.home.join("settings.json"), env)
            }),
            ("a skill", true, |p| {
                write(p.home.join("skills/x/SKILL.md"), MD)
            }),
            ("project", false, |p| {
                write(project(p).join("settings.json"), settings())
            }),
            ("local", false, |p| {
                write(project(p).join("settings.local.json"), settings())
            }),
            ("an agent", false, |p| {
                write(project(p).join("agents/in/x.md"), MD)
            }),
            ("a plugin in a skill", false, |p| {
                let skill = project(p).join("skills/x");
                write(
                    skill.join(".claude-plugin/plugin.json"),
                    json!({"hooks": hook("Bash")}),
                )
            }),
            ("plugin", true, |p| {
                let root = plugin(p, Some(true), json!({"name": "p"}));
                write(root.join("hooks/hooks.json"), settings())
            }),
            ("plugin, nothing said", true, |p| {
                let root = plugin(p, None, json!({"name": "p"}));
                write(root.join("hooks/hooks.json"), settings())
            }),
            ("plugin, its manifest", true, |p| {
                let root = plugin(p, Some(true), json!({"name": "p"}));
                write(root.join("more.json"), settings());
                let manifest = json!({"hooks": ["./more.json", {"Stop": []}]});
                write(root.join(".claude-plugin/plugin.json"), manifest)
            }),
            ("plugin, its marketplace", true, |p| {
                plugin(p, Some(true), json!({"name": "p", "hooks": hook("*")}));
            }),
            ("a mod", true, |p| {
                let root = plugin(p, Some(true), json!({"name": "p"}));
                write(
                    root.join("hooks/hooks.json"),
                    json!({"modules": ["./x.js"]}),
                )
            }),
            ("plugin of no known marketplace", true, |p| {
                plugin(p, Some(true), json!({"name": "p"}));
                write(p.home.join("plugins/known_marketplaces.json"), "{}")
            }),
            ("plugin, on for the project", false, |p| {
                let root = plugin(p, Some(false), json!({"name": "p"}));
                write(root.join("hooks/hooks.json"), settings());
                let on = json!({"enabledPlugins": {"p@m": true}});
                write(project(p).join("settings.json"), on)
            }),
            ("plugin, on for an extra folder", false, |p| {
                let root = plugin(p, Some(false), json!({"name": "p"}));
                write(root.join("hooks/hooks.json"), settings());
                let extra = PathBuf::from(&p.project.as_ref().unwrap().folders[0]);
                let on = json!({"enabledPlugins": {"p@m": true}});
                write(extra.join(".claude/settings.json"), on)
            }),
            ("plugin in its marketplace, no record", true, |p| {
                plugin(p, Some(true), json!({"name": "p", "source": "./in/p"}));
                write(p.home.join("plugins/installed_plugins.json"), "{}");
                write(p.home.join("market/in/p/hooks/hooks.json"), settings())
            }),
            (
                "plugin in its marketplace, newer than its copy",
                true,
                |p| {
                    let entry = json!({"plugins": [{"name": "p", "source": "./p"}],
                    "metadata": {"pluginRoot": "./in"}});
                    plugin(p, Some(true), json!({}));
                    write(p.home.join("market/.claude-plugin/marketplace.json"), entry);
                    write(p.home.join("market/in/p/hooks/hooks.json"), settings())
                },
            ),
            ("plugin to be fetched", true, |p| {
                let source = json!({"source": "github", "repo": "a/b"});
                plugin(p, Some(true), json!({"name": "p", "source": source}));
                write(p.home.join("plugins/installed_plugins.json"), "{}")
            }),
            ("a skill of the organization", true, |p| {
                write(p.managed.join(".claude/skills/x/SKILL.md"), MD)
            }),
            ("a skill of the account", true, |p| {
                write(p.home.join("skills/synced/a/b/SKILL.md"), MD)
            }),
            ("its folder moved", true, |p| {
                let env = json!({"env": {"CLAUDE_CONFIG_DIR": "x"}});
                write(p.home.join("settings.json"), env)
            }),
            ("an agent in many folders", false, |p| {
                write(project(p).join("agents/a/b/c/d/e/f/x.md"), MD)
            }),
            ("an agent too deep to look", false, |p| {
                write(
                    project(p).join("agents").join("a/".repeat(18)).join("x.md"),
                    "",
                )
            }),
            ("a skill in a folder that the settings add", false, |p| {
                let more = json!({"permissions": {"additionalDirectories": ["../more"]}});
                write(project(p).join("settings.local.json"), more);
                write(project(p).join("../../more/.claude/skills/x/SKILL.md"), MD)
            }),
            ("plugin of the account", true, |p| {
                let root = p.home.join("plugins/synced/account/p");
                write(root.join("hooks/hooks.json"), settings())
            }),
        ];
        for (what, everywhere, set) in cases {
            let p = computer();
            set(&p);
            let found = p.barred(&some_tools());
            assert_eq!(found.map(|b| b.everywhere), Some(everywhere), "{what}");
        }
        let free: [(&str, Set); 7] = [
            ("another tool", |p| {
                write(p.home.join("settings.json"), json!({"hooks": hook("Edit")}))
            }),
            ("another event", |p| {
                let hooks = json!({"hooks": {"Stop": [{"hooks": []}]}});
                write(p.home.join("settings.json"), hooks)
            }),
            ("plugin, off", |p| {
                let root = plugin(p, Some(false), json!({"name": "p", "hooks": hook("*")}));
                write(root.join("hooks/hooks.json"), settings())
            }),
            ("plugin of another project", |p| {
                let root = plugin(p, None, json!({"name": "p"}));
                write(root.join("hooks/hooks.json"), settings());
                let copy = json!([{"installPath": root, "scope": "project"}]);
                let installed = json!({"plugins": {"p@m": copy}});
                write(p.home.join("plugins/installed_plugins.json"), installed)
            }),
            ("plugin that is nowhere", |p| {
                let on = json!({"enabledPlugins": {"p@m": true}});
                write(p.home.join("settings.json"), on)
            }),
            ("plugin without hooks", |p| {
                plugin(p, Some(true), json!({"name": "p"}));
            }),
            ("a skill that writes of it", |p| {
                let text = "---\nname: x\n---\nAbout PreToolUse.";
                write(p.home.join("skills/x/SKILL.md"), text)
            }),
        ];
        for (what, set) in free {
            let p = computer();
            set(&p);
            assert_eq!(p.barred(&some_tools()), None, "{what}");
        }
        for (policy, elsewhere) in [(true, false), (false, true)] {
            let p = Places {
                policy,
                elsewhere,
                ..computer()
            };
            assert!(p.barred(&some_tools()).is_some_and(|b| b.everywhere));
        }
    }

    #[test]
    fn rules_that_only_the_system_has_are_seen() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
            let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
            let has = |key, name| in_registry(HKEY_LOCAL_MACHINE, key, name);
            assert!(has(key, "ProductName"));
            assert!(!has(key, "NoSuchBunshnValue"));
            assert!(!has(r"SOFTWARE\Policies\NoSuchBunshnKey", "Settings"));
        }
        let dir = crate::temp::temp_dir("profiles");
        assert!(!in_profiles(&dir) && !in_profiles(&dir.join("none")));
        write(dir.join("somebody/com.anthropic.claudecode.plist"), "");
        assert!(in_profiles(&dir));
    }

    #[test]
    fn a_rule_of_claude_names_its_tools() {
        for (rule, is) in [
            ("mcp__bunshn__send_message", true),
            ("mcp__bunshn", true),
            ("mcp__bunshn__*", true),
            ("mcp__*__send_*", true),
            ("*", true),
            ("mcp__bunshn__send", false),
            ("mcp__bunshn__*_thread", false),
            ("mcp__other__*", false),
            ("Bash(git push *)", false),
        ] {
            assert_eq!(names(rule, "send_message"), is, "{rule}");
        }
        // A script's commands are those of a shell.
        for (rule, is) in [
            ("Bash", true),
            ("Bash(git push *)", true),
            ("PowerShell(rm *)", true),
            ("Edit(src/**)", false),
            ("BashOutput", false),
        ] {
            assert_eq!(names(rule, "run_command"), is, "{rule}");
        }
    }

    #[test]
    fn rules_are_read_and_what_cannot_be_read_allows_nothing() {
        let p = computer();
        let file = p.home.join("settings.json");
        let rule = |text: &str| {
            write(file.clone(), text);
            p.rule("send_message")
        };
        assert!(matches!(rule("{}"), Ok(None)));
        let deny = r#"{"permissions": {"deny": ["mcp__bunshn__*"]}}"#;
        assert!(rule(&format!("\u{feff}{deny}")).is_err());
        assert!(matches!(rule(&deny.replace("deny", "ask")), Ok(Some(_))));
        assert!(rule("{ // not JSON").is_err());
        assert!(rule("{}").is_ok());
        write(p.home.join("remote-settings.json"), deny);
        assert!(p.rule("send_message").is_err());
    }
}
