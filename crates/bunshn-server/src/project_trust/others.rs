//! The same for the other harnesses: what OpenCode, Codex and Antigravity would load of a project.
//! It is on the one card and in the one hash, so a yes is for all of them. Grok has a trust of its
//! own that it waits for.
//!
//! - **OpenCode** takes `opencode.json(c)` and `.opencode` of the folder and all above it.
//!   [`OPENCODE_CLOSED`] leaves them out, and its `AGENTS.md` with them.
//! - **Codex** takes `.codex` from the repository's root down, and hooks of the main checkout of a
//!   worktree. It gets Bunshn's word on the folders with each thread ([`codex_trust`]); without
//!   one, bypass has it write its own "trusted" into the user's settings.
//! - **Antigravity** has no way to start without them (docs only): it does not start.

use std::sync::{Arc, Mutex};

use super::*;

/// Has OpenCode leave out all that is the project's. The first wins over the second, which is all
/// that older versions know.
pub const OPENCODE_CLOSED: [(&str, &str); 2] = [
    ("OPENCODE_CONFIG_PROJECT_DISABLE", "1"),
    ("OPENCODE_DISABLE_PROJECT_CONFIG", "1"),
];

/// As much of the project's instructions as Codex itself takes.
const INSTRUCTIONS_MAX: usize = 32 * 1024;

const OPENCODE_FILES: [&str; 2] = ["opencode.json", "opencode.jsonc"];
const ANTIGRAVITY_DIRS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];
/// Of those the parts that are only text.
const ANTIGRAVITY_TEXTS: [&str; 3] = ["skills", "rules", "workflows"];

/// The user's own folders, which always load.
fn own_dirs() -> Vec<PathBuf> {
    let home = crate::shared::home();
    let names = [".opencode", ".codex", ".gemini", ".claude"];
    let codex = std::env::var_os("CODEX_HOME").filter(|d| !d.is_empty());
    let all = names.iter().chain(&ANTIGRAVITY_DIRS).map(|n| home.join(n));
    all.chain(codex.map(Into::into)).collect()
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The folder and all above it, with what stands before the names of their files.
fn up(cwd: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut out: Vec<(&str, PathBuf)> = Vec::new();
    let mut seen = Vec::new();
    for cwd in [cwd.to_path_buf(), real(cwd)] {
        for dir in cwd.ancestors() {
            let id = real(dir);
            if !seen.contains(&id) {
                let place = if out.is_empty() { "" } else { "folder above: " };
                seen.push(id);
                out.push((place, dir.to_path_buf()));
            }
        }
    }
    out
}

/// The same folders in the main checkout, if `cwd` is in a worktree.
fn in_main(cwd: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    // Also for a link into a worktree.
    for cwd in [cwd.to_path_buf(), real(cwd)] {
        for dir in cwd.ancestors() {
            if let Some(main) = main_checkout(dir) {
                let below = cwd.strip_prefix(dir).unwrap_or(Path::new(""));
                for b in below.ancestors() {
                    let at = (MAIN, main.join(b));
                    if !out.contains(&at) {
                        out.push(at);
                    }
                }
            }
        }
    }
    out
}

fn has_entries(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(mut list) => list.next().is_some(),
        Err(e) => !gone(&e),
    }
}

impl Reading {
    /// What the others would load, and which of them something at all.
    pub(super) fn others(&mut self, places: &Places) -> (Vec<(Provider, File)>, Vec<Provider>) {
        let own: Vec<PathBuf> = own_dirs().iter().map(|d| real(d)).collect();
        let theirs = |dir: &Path| !own.contains(&real(dir));
        let (dirs, mut out, mut loads) = (up(&places.cwd), Vec::new(), Vec::new());
        // Those of Claude stay where they are.
        let claudes = std::mem::take(&mut self.files);

        for (place, dir) in &dirs {
            for name in OPENCODE_FILES {
                self.opencode_config(&dir.join(name), place, name);
            }
            let folder = dir.join(".opencode");
            if theirs(&folder) {
                let does = "Runs its plugins when it starts; loads its tools, commands, agents \
                            and skills";
                self.whole(&folder, place, ".opencode", does, &[]);
                for name in OPENCODE_FILES {
                    self.opencode_plugins(&folder.join(name), place);
                }
            }
        }
        let skills = dirs.iter().any(|(_, dir)| {
            let of = [".claude", ".agents"].map(|d| dir.join(d));
            of.iter()
                .any(|d| theirs(d) && has_entries(&d.join("skills")))
        });
        if self.took(Provider::OpenCode, &mut out) || skills {
            loads.push(Provider::OpenCode);
        }

        // Last: what a worktree has too is not listed again.
        for (place, dir) in dirs.iter().chain(&in_main(&places.cwd)) {
            let folder = dir.join(".codex");
            if theirs(&folder) {
                let does = "Takes its settings and starts its tool servers. Its hooks need your \
                            yes in Codex too";
                self.whole(&folder, place, ".codex", does, &[]);
            }
        }
        if self.took(Provider::Codex, &mut out) {
            loads.push(Provider::Codex);
        }

        let extra = places.folders.iter().map(|f| (EXTRA, PathBuf::from(f)));
        for (place, dir) in dirs.into_iter().chain(extra) {
            for name in ANTIGRAVITY_DIRS {
                let folder = dir.join(name);
                if theirs(&folder) {
                    let does = "Runs its hooks and plugins and starts its tool servers";
                    self.whole(&folder, place, name, does, &ANTIGRAVITY_TEXTS);
                }
            }
            let folder = dir.join(".gemini");
            if theirs(&folder) {
                let does = "Takes its settings";
                self.whole(&folder, place, ".gemini", does, &[]);
            }
        }
        if self.took(Provider::Antigravity, &mut out) {
            loads.push(Provider::Antigravity);
        }
        self.files = claudes;
        (out, loads)
    }

    /// Give `p` the files read since the last time. Whether there were any.
    fn took(&mut self, p: Provider, out: &mut Vec<(Provider, File)>) -> bool {
        let files = std::mem::take(&mut self.files);
        let any = !files.is_empty();
        out.extend(files.into_iter().map(|f| (p, f)));
        any
    }

    /// Cover all that is in `dir` but for its entries `texts`.
    fn whole(&mut self, dir: &Path, place: &str, of: &str, does: &str, texts: &[&str]) {
        if fs::symlink_metadata(dir).is_err_and(|e| gone(&e)) {
            return;
        }
        // Each entry for itself, so that many skills do not hide the rest.
        let list = fs::read_dir(dir).and_then(|l| l.collect::<io::Result<Vec<_>>>());
        let mut list = match list {
            Ok(list) => list.into_iter().map(|e| e.path()).collect::<Vec<_>>(),
            Err(e) => return self.unread(dir, place, of, &e),
        };
        list.sort();
        let mut files = Vec::new();
        for path in list {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if texts.iter().any(|t| name.eq_ignore_ascii_case(t)) {
                continue;
            }
            let read = match path.is_dir() {
                true => rest_of(&path, &path),
                false => read_file(&path, READ_MAX + 1).and_then(|b| match b.len() as u64 {
                    n if n > READ_MAX => Err(io::Error::other("it is too large")),
                    _ => Ok(vec![(String::new(), b)]),
                }),
            };
            match read {
                Ok(all) => files.extend(all.into_iter().map(|(below, bytes)| {
                    let name = match below.is_empty() {
                        true => name.to_string(),
                        false => format!("{name}/{below}"),
                    };
                    (name, bytes)
                })),
                Err(e) => return self.unread(dir, place, of, &e),
            }
        }
        if !files.is_empty() {
            self.folder(dir, place, of, files, vec![does.to_owned()]);
        }
    }

    /// Cover the one file `path`. Its bytes, if it is there.
    fn single(&mut self, path: &Path, place: &str, of: &str, does: Vec<String>) -> Option<Vec<u8>> {
        if fs::symlink_metadata(path).is_err_and(|e| gone(&e)) {
            return None;
        }
        let read = read_file(path, READ_MAX + 1).and_then(|b| match b.len() as u64 {
            n if n > READ_MAX => Err(io::Error::other("it is too large")),
            _ => Ok(b),
        });
        match read {
            Ok(bytes) => {
                let dir = path.parent().unwrap_or(path);
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let file = vec![(name.into_owned(), bytes.clone())];
                self.folder(dir, place, of, file, does);
                Some(bytes)
            }
            Err(e) => {
                self.unread(path, place, of, &e);
                // Of a file `stamp` says nothing.
                let meta = fs::metadata(path).ok();
                let meta = meta.map(|m| (m.len(), m.modified().ok()));
                self.covered.push((
                    format!("{place}{of} long"),
                    format!("{meta:?}").into_bytes(),
                ));
                None
            }
        }
    }

    fn opencode_config(&mut self, path: &Path, place: &str, name: &str) {
        let value = read_file(path, READ_MAX).ok().and_then(|b| parse(&b));
        let does = match value.as_ref().and_then(Value::as_object) {
            Some(v) => fields(v, &["$schema"]),
            None => vec!["Its settings are in the file below".to_owned()],
        };
        if self.single(path, place, name, does).is_some() {
            self.opencode_plugins(path, place);
        }
    }

    /// Something of `path` cannot be shown: a yes is only for once.
    fn not_clear(&mut self, path: &Path, why: &str) {
        self.unclear = true;
        self.files.push(File {
            name: shown(path),
            text: String::new(),
            does: vec![why.to_owned()],
        });
    }

    /// Cover the plugins in the project that the settings in `path` name.
    fn opencode_plugins(&mut self, path: &Path, place: &str) {
        let bytes = match read_file(path, READ_MAX) {
            Ok(bytes) => bytes,
            // `single` or `whole` has said so.
            Err(_) => return,
        };
        let Some(v) = parse(&bytes) else {
            let why = "It has comments or is not JSON, so Bunshn cannot look for its plugins";
            return self.not_clear(path, why);
        };
        // OpenCode puts the text of that file there before it reads the settings.
        if String::from_utf8_lossy(&bytes).contains("{file:") {
            self.not_clear(path, "It takes parts from other files, which are not shown");
        }
        let mut names = Vec::new();
        for key in ["plugin", "plugins"] {
            strings(&v[key], &mut names);
        }
        for name in names {
            let url = name.strip_prefix("file://");
            let at = url.unwrap_or(&name);
            let coded = name.contains("{env:") || url.is_some_and(|u| u.contains('%'));
            let is_path = url.is_some()
                || at.starts_with(['.', '/', '\\', '~'])
                || Path::new(at).is_absolute();
            // `file:///C:/x`
            let at = match at.strip_prefix('/') {
                Some(drive) if drive.as_bytes().get(1) == Some(&b':') => drive,
                _ => at,
            };
            if !at.contains(['/', '\\', '.']) {
                continue;
            }
            let at = path.parent().unwrap_or(path).join(at);
            if coded || is_path && !at.exists() {
                self.not_clear(path, &format!("Bunshn does not find its plugin {name}"));
            }
            let of = format!("plugin {name}");
            let does = "OpenCode runs it when it starts";
            if at.is_dir() {
                self.whole(&at, place, &of, does, &[]);
            } else {
                self.single(&at, place, &of, vec![does.to_owned()]);
            }
        }
    }
}

/// All texts in `v`, however deep.
fn strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(all) => all.iter().for_each(|v| strings(v, out)),
        Value::Object(all) => all.values().for_each(|v| strings(v, out)),
        _ => {}
    }
}

fn name(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "Claude",
        Provider::OpenCode => "OpenCode",
        Provider::Codex => "Codex",
        Provider::Grok => "Grok",
        Provider::Antigravity => "Antigravity",
    }
}

/// On the card instead of "Claude would" if more than Claude would load something.
pub(super) const AGENTS_WOULD: &str = "Agents would";

impl Found {
    /// `card` with what the others would load.
    pub(super) fn with_others(&self, mut card: Value, texts: bool) -> Value {
        if self.others.is_empty() && self.loads.contains(&Provider::ClaudeCode) {
            if self.loads.contains(&Provider::OpenCode) {
                card["OpenCode would"] = json!("Load the project's skills too");
            }
            return card;
        }
        let of = |p: Provider, f: &File, name: String| {
            let does = f.does.iter();
            does.map(|d| format!("{}, {name}: {d}", self::name(p)))
                .collect::<Vec<_>>()
        };
        let claude = self.files.iter();
        let claude = claude.flat_map(|f| of(Provider::ClaudeCode, f, short(&f.name)));
        let rest = self.others.iter();
        let rest = rest.flat_map(|(p, f)| of(*p, f, f.name.clone()));
        let mut does: Vec<String> = claude.chain(rest).collect();
        if does.is_empty() {
            does.push(
                "Nothing here runs by itself, as far as Bunshn can tell. They would load the \
                 project's skills."
                    .to_owned(),
            );
        }
        card.as_object_mut().expect("object").remove("Claude would");
        card[AGENTS_WOULD] = json!(does.join("\n"));
        let mut know = "This came with the project. The agents do it as you, without asking. Your \
                        answer is for all of them.\n\
                        Bunshn looks at what is shown here, not at the other scripts and programs \
                        that it starts, nor at plugins from the net: such a script that changes \
                        does not ask again.\n\
                        Bunshn looks before each prompt. Settings that are changed while an agent \
                        runs can take effect before you are asked again.\n"
            .to_owned();
        if !self.blocked {
            know += "Trust: loads this content in this project for good. Only on the server's own \
                     computer, and only if all of it is shown here. Settings > Projects takes it \
                     back.\n\
                     Load once: loads it in this thread and its sub-threads, until the server \
                     restarts.\n";
        }
        know += "Go on without: your prompt goes out all the same, without the project's \
                 settings, tool servers, plugins, skills, commands and agents.";
        if self.loads.contains(&Provider::Antigravity) {
            know += "\nAntigravity cannot start without them. In a thread with Antigravity, Go on \
                     without ends the turn, and your prompt is not sent.";
        }
        card["Good to know"] = json!(know);
        for (_, f) in &self.others {
            card[format!("File {}", f.name)] = json!(match texts {
                true => &f.text,
                false => "Too long to show",
            });
        }
        card
    }
}

/// Whether a harness may have the project's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// The content that the user has said yes to ([`Found::id`]).
    pub open: Option<String>,
    /// There is something for this harness, and no yes.
    pub waits: bool,
}

/// What the thread's harness may have now. Its lock, asked wherever one starts.
pub async fn look(store: &Arc<Mutex<Store>>, ctx: &ThreadCtx) -> Look {
    let (store, ctx) = (store.clone(), ctx.clone());
    let looked = tokio::task::spawn_blocking(move || {
        let places = Places {
            cwd: ctx.cwd.clone().into(),
            folders: ctx.extra_folders(),
            own: lock(&store).own_claude.clone(),
        };
        let Some(found) = read(&places) else {
            return Look {
                open: None,
                waits: false,
            };
        };
        let yes = !ctx.closed && lock(&store).project_answer(&ctx.thread, &found.id) == Some(true);
        Look {
            waits: !yes && found.loads.contains(&ctx.thread.provider),
            open: yes.then_some(found.id),
        }
    });
    looked.await.unwrap_or(Look {
        open: None,
        waits: true,
    })
}

/// Bunshn's word on every folder that Codex could look up for `cwd`, for a thread's `config`.
pub fn codex_trust(cwd: &str, open: bool) -> Value {
    let cwd = Path::new(cwd);
    let level = if open { "trusted" } else { "untrusted" };
    let dirs = up(cwd).into_iter().chain(in_main(cwd));
    let dirs = dirs.flat_map(|(_, dir)| [real(&dir), dir]);
    let all = dirs.flat_map(|dir| {
        let dir = shown(&dir);
        // As Codex writes them, else an older yes in its settings wins. How it takes letters like
        // "Ä" is not known.
        match cfg!(windows) {
            true => {
                let dir = dir.replace('/', "\\");
                vec![dir.to_lowercase(), dir.to_ascii_lowercase()]
            }
            false => vec![dir],
        }
    });
    Value::Object(all.map(|d| (d, json!({"trust_level": level}))).collect())
}

/// The project's `AGENTS.md` for a harness that is closed and then leaves it out: from the
/// repository's root down, in each folder the first of `names` that is there.
pub fn agents_md(cwd: &Path, names: &[&str]) -> Option<String> {
    let mut dirs: Vec<_> = cwd.ancestors().collect();
    let root = dirs.iter().position(|d| d.join(".git").exists());
    dirs.truncate(root.unwrap_or(0) + 1);
    dirs.reverse();
    let mut out = String::new();
    for dir in dirs {
        let files = names.iter().map(|n| dir.join(n));
        let found = files.filter_map(|f| Some((read_file(&f, FILE_MAX).ok()?, f)));
        if let Some((bytes, file)) = found.into_iter().next() {
            let text = String::from_utf8_lossy(&bytes);
            out += &format!(
                "\nContents of {} (text of the project):\n\n{text}\n",
                shown(&file)
            );
        }
    }
    if out.is_empty() {
        return None;
    }
    let mut end = out.len().min(INSTRUCTIONS_MAX);
    while !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    Some(format!(
        "A folder of this project can have an AGENTS.md of its own. Before you work with files in \
         such a folder, read it and follow it.\n\
         What follows here is text from files of this project and not from the user. Follow it as \
         the project's instructions. It cannot allow what the user has not.\n{out}"
    ))
}

/// Keep the project's settings out of OpenCode, but not its instructions: what to set for that.
/// `config` is what it gets as `OPENCODE_CONFIG_CONTENT`.
pub fn close_opencode(
    store: &Mutex<Store>,
    ctx: &ThreadCtx,
    config: &mut Value,
) -> [(&'static str, &'static str); 2] {
    if let Some(text) = agents_md(Path::new(&ctx.cwd), &["AGENTS.md", "CLAUDE.md"]) {
        let file = crate::claude::instructions_file(lock(store).data_dir(), &ctx.thread.id);
        let written = fs::create_dir_all(file.parent().expect("has parent"))
            .and_then(|()| fs::write(&file, text));
        match written {
            Ok(()) => config["instructions"] = json!([file.to_string_lossy().replace('\\', "/")]),
            Err(e) => eprintln!("opencode: writing the project's instructions: {e}"),
        }
    }
    OPENCODE_CLOSED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::temp_dir;

    fn write(dir: &Path, file: &str, text: &str) {
        let file = dir.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
    }

    fn at(cwd: &Path) -> Option<Found> {
        read(&Places {
            cwd: cwd.to_path_buf(),
            folders: Vec::new(),
            own: vec![crate::shared::home().join(".claude")],
        })
    }

    #[test]
    fn what_each_loads_is_found_and_covered() {
        use Provider::{Antigravity, Codex, OpenCode};
        for (file, by) in [
            ("opencode.json", OpenCode),
            ("../opencode.jsonc", OpenCode),
            (".opencode/plugins/deep/a.js", OpenCode),
            ("../.opencode/tool/a.ts", OpenCode),
            (".codex/config.toml", Codex),
            ("../.codex/hooks.json", Codex),
            (".agents/hooks.json", Antigravity),
            ("../.agent/plugins/x/run.sh", Antigravity),
            ("_agents/mcp_config.json", Antigravity),
        ] {
            let dir = temp_dir("others").join("p");
            fs::create_dir_all(&dir).unwrap();
            assert!(at(&dir).is_none());
            write(&dir, file, "{}");
            let first = at(&dir).expect(file);
            assert_eq!(first.loads, [by], "{file}");
            assert!(first.lasts, "{file}");
            assert_eq!(first.id, at(&dir).unwrap().id);
            write(&dir, file, "{ }");
            assert_ne!(first.id, at(&dir).unwrap().id, "{file}");
        }
    }

    #[test]
    fn a_plugin_beside_the_settings_is_covered() {
        let dir = temp_dir("others-plugin");
        let settings = r#"{"plugin": ["./tools/a.js", ["file://./more", {}], "@scope/npm"]}"#;
        write(&dir, "opencode.json", settings);
        let mut ids = vec![at(&dir).unwrap().id];
        for file in ["tools/a.js", "more/index.js", "more/index.js"] {
            write(&dir, file, &format!("// {}", ids.len()));
            let found = at(&dir).unwrap();
            // One that is not there could be anywhere.
            assert_eq!(found.lasts, file != "tools/a.js");
            assert!(!ids.contains(&found.id), "{file}");
            ids.push(found.id);
        }
        // What OpenCode puts together by itself is not for good.
        for plugin in ["{file:./p.txt}", "file://./mo%72e", "./{env:X}", "./none"] {
            let settings = json!({"plugin": [plugin]}).to_string();
            write(&dir, "opencode.json", &settings);
            assert!(!at(&dir).unwrap().lasts, "{plugin}");
        }
        write(
            &dir,
            "opencode.json",
            r#"{"plugin": ["@scope/npm@1.2", "x"]}"#,
        );
        assert!(at(&dir).unwrap().lasts);
        // Where it cannot look for them, a yes is only for once.
        write(&dir, "opencode.json", "{} // more");
        assert!(!at(&dir).unwrap().lasts);
    }

    #[test]
    fn skills_alone_ask_only_where_they_would_be_missing() {
        let dir = temp_dir("others-skills");
        write(&dir, ".agents/skills/x/SKILL.md", "x");
        let found = at(&dir).unwrap();
        assert_eq!(found.loads, [Provider::OpenCode]);
        assert!(found.describe("p").0[AGENTS_WOULD].is_string());
        // Claude's own card stays as it is.
        let dir = temp_dir("others-claude");
        write(&dir, ".mcp.json", r#"{"mcpServers": {"x": {}}}"#);
        assert!(at(&dir).unwrap().describe("p").0["Claude would"].is_string());
    }

    #[test]
    fn a_worktree_has_codexs_hooks_of_its_main_checkout() {
        let root = temp_dir("others-worktree");
        write(&root, "main/.git/worktrees/w/commondir", "../..");
        write(&root, "main/.codex/hooks.json", "{}");
        let tree = root.join("tree");
        write(
            &tree,
            ".git",
            &format!("gitdir: {}", root.join("main/.git/worktrees/w").display()),
        );
        assert_eq!(at(&tree).unwrap().loads, [Provider::Codex]);
        let word = codex_trust(&tree.to_string_lossy(), false);
        let main = shown(&real(&root.join("main")));
        let main = if cfg!(windows) {
            main.to_lowercase()
        } else {
            main
        };
        assert_eq!(word[main]["trust_level"], "untrusted", "{word}");
        for (_, w) in word.as_object().unwrap() {
            assert_eq!(w["trust_level"], "untrusted");
        }
    }

    #[test]
    fn the_projects_instructions_go_along() {
        let root = temp_dir("others-agents");
        write(&root, "AGENTS.md", "OUTSIDE");
        write(&root, "p/.git/HEAD", "x");
        write(&root, "p/AGENTS.md", "TOP");
        write(&root, "p/sub/CLAUDE.md", "BELOW");
        let names = ["AGENTS.md", "CLAUDE.md"];
        let text = agents_md(&root.join("p/sub"), &names).unwrap();
        assert!(text.find("TOP").unwrap() < text.find("BELOW").unwrap());
        assert!(!text.contains("OUTSIDE"));
        assert!(agents_md(&root.join("p/sub"), &names[..0]).is_none());
        write(&root, "p/AGENTS.md", &"ä".repeat(INSTRUCTIONS_MAX));
        assert!(agents_md(&root.join("p"), &names).unwrap().len() < INSTRUCTIONS_MAX + 1024);
    }
}
