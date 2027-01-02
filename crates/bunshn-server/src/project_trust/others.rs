//! The same for the other harnesses: what OpenCode, Codex and Antigravity would load of a project.
//! It is on the one card and in the one hash, so a yes is for all of them. Grok has a trust of its
//! own that it waits for.
//!
//! - **OpenCode** takes `opencode.json(c)` and `.opencode` of the folder and all above it.
//!   [`OPENCODE_CLOSED`] leaves them out, and its `AGENTS.md` with them.
//! - **Codex** takes `.codex` from the repository's root down, and hooks of the main checkout of a
//!   worktree. It lists the skills in `.agents/skills` even of a folder it does not trust, so
//!   without the yes Bunshn has it list no skill at all, and lets a prompt name one of the
//!   project's only after it (`codex.rs`). It gets Bunshn's word on the folders with each thread ([`codex_trust`]); without
//!   one, bypass has it write its own "trusted" into the user's settings.
//! - **Antigravity** has no way to start without them (docs only): it does not start.

use std::sync::{Arc, Mutex};

use super::*;
use crate::skill_check::plain as plain_text;

/// Has OpenCode leave out all that is the project's. The first wins over the second, which is all
/// that older versions know.
pub const OPENCODE_CLOSED: [(&str, &str); 2] = [
    ("OPENCODE_CONFIG_PROJECT_DISABLE", "1"),
    ("OPENCODE_DISABLE_PROJECT_CONFIG", "1"),
];

/// As much of the project's instructions as Codex itself takes.
const INSTRUCTIONS_MAX: usize = 32 * 1024;

/// The most that the settings can name before a yes is only for once, how much of it is outside the
/// project, and the most bytes. The project chooses all of it, before anybody is asked.
const NAMED_MAX: usize = 300;
const OUTSIDE_MAX: usize = 10;
const NAMED_BYTES: usize = 64 << 20;

/// What was followed so far.
#[derive(Default)]
pub(super) struct Named {
    asked: usize,
    outside: usize,
    seen: Vec<PathBuf>,
}

/// What Codex does with `.agents/skills`.
const CODEX_SKILLS: &str = "Can load these skills. A skill is text that the agent then follows, \
    with files and scripts that the text can have it use. Nothing of a skill runs just because \
    Codex starts, as far as Bunshn knows";

/// Said of skills in the place of what is said of all that runs.
const A_SKILL: &str = "A skill is loaded when you name it, or when the agent finds that it fits. \
    The agent then follows it with the access of its thread.\n";

const OPENCODE_FILES: [&str; 2] = ["opencode.json", "opencode.jsonc"];
const ANTIGRAVITY_DIRS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];
/// Of those the parts that are only text. Workflows are not: there are some in JSON and Python, and
/// one in Markdown can say that its commands run without a question.
const ANTIGRAVITY_TEXTS: [&str; 2] = ["skills", "rules"];
/// What an agent of it can take from other places.
const ANTIGRAVITY_PARTS: [&str; 5] = ["skills", "plugins", "rules", "agents", "hooks"];
/// Its lists that can name folders elsewhere with something that runs.
const ANTIGRAVITY_LISTS: [&str; 3] = ["plugins.json", "agents.json", "workflows.json"];

/// The user's own folders, which always load.
fn own_dirs() -> Vec<PathBuf> {
    let home = crate::shared::home();
    let names = [".opencode", ".codex", ".gemini", ".claude"];
    let codex = std::env::var_os("CODEX_HOME").filter(|d| !d.is_empty());
    let all = names.iter().chain(&ANTIGRAVITY_DIRS).map(|n| home.join(n));
    all.chain(codex.map(Into::into)).collect()
}

fn real(path: &Path) -> PathBuf {
    path.real_path().unwrap_or_else(|_| path.to_path_buf())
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

/// Whether Codex in `cwd` could load a skill of the project: from `.agents/skills` or
/// `.codex/skills` of the folder or one above it, the user's own left out.
pub fn codex_has_project_skills(cwd: &Path) -> bool {
    near::opened([cwd.to_owned()], || {
        let own: Vec<PathBuf> = codex_own().iter().map(|d| real(d)).collect();
        up(cwd).iter().any(|(_, dir)| {
            let folders = [".agents", ".codex"].map(|name| dir.join(name));
            let mut theirs = folders.iter().filter(|d| !own.contains(&real(d)));
            theirs.any(|d| holds_a_skill(&d.join("skills")))
        })
    })
}

/// Whether Codex loads something from the folder `skills`, or that cannot be told. As 0.180.0
/// does (tried): a file named `SKILL.md`, in these very letters, at most 6 folders down, also
/// behind a link to a folder, but in none that starts with a dot.
fn holds_a_skill(skills: &Path) -> bool {
    let (mut left, mut todo) = (2000, vec![(skills.to_path_buf(), 0)]);
    while let Some((dir, depth)) = todo.pop() {
        let list = match near::read_dir(&dir) {
            Ok(list) => list,
            Err(e) if gone(&e) => continue,
            Err(_) => return true,
        };
        for entry in list {
            let Ok(entry) = entry else {
                return true;
            };
            let name = entry.file_name();
            // A plain file needs no second look, and there can be many.
            if name != "SKILL.md" && entry.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            match near::metadata(entry.path()) {
                Ok(m) if m.is_dir() => {
                    if depth < 6 && !name.to_string_lossy().starts_with('.') {
                        // More than are looked through: that cannot be told.
                        if left == 0 {
                            return true;
                        }
                        left -= 1;
                        todo.push((entry.path(), depth + 1));
                    }
                }
                Ok(_) if name == "SKILL.md" => return true,
                Ok(_) => {}
                Err(e) if gone(&e) => {}
                Err(_) => return true,
            }
        }
    }
    false
}

/// The user's own folders that Codex takes skills from.
fn codex_own() -> Vec<PathBuf> {
    let home = crate::shared::home();
    let mut own = vec![home.join(".agents"), home.join(".codex")];
    own.extend(std::env::var_os("CODEX_HOME").map(PathBuf::from));
    own.retain(|d| d.is_absolute());
    own
}

/// The names of the skills that Codex could find in its folders now.
#[derive(Debug, Default)]
pub struct CodexSkills {
    pub own: Vec<String>,
    pub project: Vec<String>,
}

/// The skills on disk for a Codex in `cwd`: it can list an older state than it has when it reads a
/// prompt. Without `cwd` only the user's own.
///
/// `with_own`: the user's too, which can be many.
pub fn codex_skills(cwd: Option<&Path>, with_own: bool) -> CodexSkills {
    near::opened(cwd.map(Path::to_path_buf), || {
        let own = codex_own();
        let real_own: Vec<PathBuf> = own.iter().map(|d| real(d)).collect();
        let mut project = Vec::new();
        for (_, dir) in cwd.map(up).unwrap_or_default() {
            project.extend([".agents", ".codex"].map(|name| dir.join(name)));
        }
        project.retain(|d| !real_own.contains(&real(d)));
        CodexSkills {
            own: if with_own {
                skill_names(own)
            } else {
                Default::default()
            },
            project: skill_names(project),
        }
    })
}

/// The skills in `skills` of each folder: by the names of their folders, and by those that they
/// give themselves.
fn skill_names(dirs: Vec<PathBuf>) -> Vec<String> {
    use std::io::Read as _;
    let mut out = Vec::new();
    for dir in dirs {
        // As deep and as many folders as Codex looks through, the near ones first.
        let (mut left, mut todo) = (
            2000,
            std::collections::VecDeque::from([(dir.join("skills"), 0)]),
        );
        while let Some((dir, depth)) = todo.pop_front() {
            let Ok(list) = near::read_dir(&dir) else {
                continue;
            };
            for at in list.flatten().map(|e| e.path()) {
                let file = at.join("SKILL.md");
                // Also what is behind a link that is not followed.
                if file.is_there() {
                    let name = at.file_name().unwrap_or_default();
                    out.push(name.to_string_lossy().into_owned());
                    let mut head = Vec::new();
                    if let Ok(f) = near::open(&file) {
                        let _ = f.take(64 * 1024).read_to_end(&mut head);
                    }
                    out.extend(given_names(&String::from_utf8_lossy(&head)));
                }
                if depth < 6 && left > 0 && at.is_a_dir() {
                    left -= 1;
                    todo.push_back((at, depth + 1));
                }
            }
        }
    }
    out
}

/// Whatever could be the `name` in the YAML at the start of a `SKILL.md`: rather one too many.
fn given_names(text: &str) -> Vec<String> {
    let Some(yaml) = text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .strip_prefix("---")
    else {
        return Vec::new();
    };
    let yaml = yaml.split("\n---").next().unwrap_or_default();
    let quotes = ['"', '\''];
    let value = |after: &str| {
        let after = after.trim_start_matches(quotes).trim_start();
        let mut lines = after.strip_prefix(':')?.lines().map(str::trim);
        let first = lines.next().unwrap_or_default();
        // It can stand on the next line.
        let line = match first.is_empty() || first.starts_with(['>', '|', '#']) {
            true => lines.find(|l| !l.is_empty())?,
            false => first,
        };
        let line = line.split(" #").next().unwrap_or_default();
        let name = line.split([',', '}']).next().unwrap_or_default().trim();
        let name = name.trim_matches(quotes).trim();
        (!name.is_empty()).then(|| name.to_owned())
    };
    let keys = yaml.match_indices("name");
    keys.filter_map(|(i, key)| value(&yaml[i + key.len()..]))
        .collect()
}

fn has_entries(dir: &Path) -> bool {
    match near::read_dir(dir) {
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
            self.root = root_of(&places.cwd, dir);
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
            self.root = root_of(&places.cwd, dir);
            let folder = dir.join(".codex");
            if theirs(&folder) {
                let does = "Takes its settings and starts its tool servers. Its hooks need your \
                            yes in Codex too";
                self.whole(&folder, place, ".codex", does, &[]);
                self.codex_files(&folder, place);
            }
        }
        let settings = self.took(Provider::Codex, &mut out);
        let others = out.len();
        for (place, dir) in &dirs {
            self.root = root_of(&places.cwd, dir);
            if theirs(&dir.join(".agents")) {
                self.codex_skills(&dir.join(".agents/skills"), place);
            }
        }
        let skills = self.took(Provider::Codex, &mut out);
        if settings || skills {
            loads.push(Provider::Codex);
        }

        let extra = places.folders.iter().map(|f| (EXTRA, PathBuf::from(f)));
        for (place, dir) in dirs.into_iter().chain(extra) {
            self.root = root_of(&places.cwd, &dir);
            self.antigravity(&dir, place, "", &own);
            let folder = dir.join(".gemini");
            if theirs(&folder) {
                let does = "Takes its settings";
                self.whole(&folder, place, ".gemini", does, &[]);
                self.antigravity_personal(&dir, place, &own);
            }
        }
        let all = out.len();
        if self.took(Provider::Antigravity, &mut out) {
            loads.push(Provider::Antigravity);
        }
        self.only_skills = skills && others == 0 && out.len() == all;
        self.files = claudes;
        (out, loads)
    }

    /// Cover the folder `skills`, if there is a skill in it or if that cannot be told.
    fn codex_skills(&mut self, skills: &Path, place: &str) {
        let before = (self.files.len(), self.covered.len(), self.unclear);
        let files = self.whole(skills, place, ".agents/skills", CODEX_SKILLS, &[]);
        let is_skill = |f: &PathBuf| {
            let name = f.file_name().unwrap_or_default();
            name.eq_ignore_ascii_case("SKILL.md")
        };
        if !files.is_empty() && !files.iter().any(is_skill) {
            self.files.truncate(before.0);
            self.covered.truncate(before.1);
            self.unclear = before.2;
        }
    }

    /// The folders of `dir` that Antigravity takes. `of`: what `dir` is in the project.
    fn antigravity(&mut self, dir: &Path, place: &str, of: &str, own: &[PathBuf]) {
        for name in ANTIGRAVITY_DIRS {
            let folder = dir.join(name);
            if own.contains(&real(&folder)) {
                continue;
            }
            let does = "Runs its hooks, plugins and workflows and starts its tool servers";
            let of = format!("{of}{name}");
            let mut files = self.whole(&folder, place, &of, does, &ANTIGRAVITY_TEXTS);
            for list in ANTIGRAVITY_LISTS {
                let file = folder.join(list);
                // `whole` has said so if it cannot be read.
                let Some(bytes) = self.own_file(&file) else {
                    continue;
                };
                let Some(v) = parse(&bytes) else {
                    self.not_clear(&file, "Bunshn cannot tell what it names");
                    continue;
                };
                if any_case(&v, "inherits").next().is_some() {
                    self.not_clear(
                        &file,
                        "It takes parts from other lists, which are not shown",
                    );
                }
                let mut paths = Vec::new();
                for entries in any_case(&v, "entries") {
                    named(entries, &|k| k.eq_ignore_ascii_case("path"), &mut paths);
                }
                for to in paths {
                    // Which it counts from depends on whose list it is.
                    let mut bases = vec![dir.to_owned(), repository(dir).to_owned()];
                    bases.dedup();
                    bases.extend(folders(&file));
                    files.extend(self.follow_from(&file, &bases, &to, place, does));
                }
            }
            self.antigravity_agents(files, dir, place, does);
        }
    }

    /// `.gemini/config.json` of `dir` can name a folder with more of it for each user.
    fn antigravity_personal(&mut self, dir: &Path, place: &str, own: &[PathBuf]) {
        let file = dir.join(".gemini/config.json");
        let Some(bytes) = self.own_file(&file) else {
            return;
        };
        let Some(v) = parse(&bytes).filter(Value::is_object) else {
            return self.not_clear(&file, "Bunshn cannot tell what it names");
        };
        for (key, to) in v.as_object().into_iter().flatten() {
            // The name can be written in two ways, as with all of Google's.
            if key.replace('_', "").to_lowercase() != "personalcustomizationdir" {
                continue;
            }
            let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" });
            let user = user.ok().filter(|u| !u.is_empty());
            let to = to.as_str().unwrap_or("{}");
            let to = match &user {
                Some(user) => to.replace("{user}", user),
                None => to.to_owned(),
            };
            let Some(at) = self.in_project(&file, dir, &to, place) else {
                continue;
            };
            if !at.is_there() {
                self.not_clear(&file, &self.none_there(&[dir.to_owned()], &to));
            }
            self.antigravity(&at, place, &format!("personal folder {to}/"), own);
        }
    }

    /// Cover what the agents among `files` name, and those that these name. A plugin's own list of
    /// what it has is in `files` too; it should not lead out of its folder.
    fn antigravity_agents(&mut self, files: Vec<PathBuf>, dir: &Path, place: &str, does: &str) {
        let mut open = files;
        while let Some(file) = open.pop() {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let name = name.to_lowercase();
            if !name.ends_with(".md") && name != "plugin.json" {
                continue;
            }
            let Some(bytes) = self.own_file(&file) else {
                continue;
            };
            if name == "plugin.json" {
                let mut texts = Vec::new();
                strings(&parse(&bytes).unwrap_or_default(), &mut texts);
                let up = |t: &String| {
                    t.starts_with(['/', '\\', '~']) || t.split(['/', '\\']).any(|p| p == "..")
                };
                if let Some(to) = texts.iter().find(|t| up(t)) {
                    let why = format!("Bunshn cannot tell where {} is", word(to));
                    self.not_clear(&file, &why);
                }
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let (keys, clear) = head(&text);
            let unseen = |c: char| {
                let mark = matches!(
                    c,
                    '\u{feff}' | '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2060}'
                );
                mark || c.is_whitespace() || c.is_control()
            };
            let late = keys.is_empty() && text.trim_start_matches(unseen).starts_with("---");
            if !clear || late {
                self.not_clear(&file, "Bunshn cannot tell what its settings name");
            }
            let part = |k: &str| ANTIGRAVITY_PARTS.iter().any(|p| k.eq_ignore_ascii_case(p));
            for (_, value) in keys.iter().filter(|(k, _)| part(k)) {
                let Some(all) = list(value) else {
                    self.not_clear(&file, "Bunshn cannot tell what its settings name");
                    continue;
                };
                for to in all {
                    let (bases, to) = match to.strip_prefix("//") {
                        // From the top of the repository.
                        Some(to) => (vec![dir.to_owned(), repository(dir).to_owned()], to),
                        None => (folders(&file), &*to),
                    };
                    open.extend(self.follow_from(&file, &bases, to, place, does));
                }
            }
        }
    }

    /// The text of a settings file, to look for what it names. Not of one outside the project: what
    /// it names would be said on the card. `whole` or `single` has said that it is not covered.
    fn own_file(&self, file: &Path) -> Option<Vec<u8>> {
        inside(self.root.as_ref(), file).then(|| read_file(file, READ_MAX).ok())?
    }

    /// Cover the files that the settings in Codex's `folder` name, and those that these name.
    fn codex_files(&mut self, folder: &Path, place: &str) {
        // `whole` has said so if it cannot be read.
        let all = rest_of(folder, folder).unwrap_or_default().into_iter();
        let mut open: Vec<_> = all.map(|(name, _)| folder.join(name)).collect();
        let mut seen = Vec::new();
        while let Some(file) = open.pop() {
            let id = real(&file);
            let toml = file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
            if !toml || seen.contains(&id) {
                continue;
            }
            seen.push(id);
            let Some(text) = self.own_file(&file) else {
                continue;
            };
            let text = String::from_utf8_lossy(&text);
            let Ok(v) = toml::from_str::<Value>(&text) else {
                self.not_clear(&file, "Bunshn cannot tell which files it names");
                continue;
            };
            let mut files = Vec::new();
            // `config_file` of an agent, `model_instructions_file` and others.
            let names = |k: &str| k.ends_with("_file") || k == "model_catalog_json";
            named(&v, &names, &mut files);
            for to in files {
                let does = "Codex takes this file for its settings";
                open.extend(self.follow_from(&file, &folders(&file), &to, place, does));
            }
        }
    }

    /// [`Self::follow`] from each of `bases`. If it is at none of them, the harness could take the
    /// name for another path, and what is there would change unseen.
    fn follow_from(
        &mut self,
        file: &Path,
        bases: &[PathBuf],
        to: &str,
        place: &str,
        does: &str,
    ) -> Vec<PathBuf> {
        let (mut files, mut found) = (Vec::new(), false);
        for base in bases {
            // `None`: that was said.
            let at = self.follow(file, base, to, place, does);
            found |= at.as_ref().is_none_or(|(at, _)| at.is_there());
            files.extend(at.into_iter().flat_map(|(_, files)| files));
        }
        if !found {
            self.not_clear(file, &self.none_there(bases, to));
        }
        files
    }

    /// What to say of `to`, which is at none of `bases`.
    fn none_there(&self, bases: &[PathBuf], to: &str) -> String {
        match bases.iter().any(|base| self.leads_out(base, to)) {
            true => not_inside(to),
            false => format!("Bunshn does not find {}", word(to)),
        }
    }

    /// Whether `to`, where nothing is, leads out of the project from a `base` that is in it: the
    /// nearest folder that is there is outside.
    fn leads_out(&self, base: &Path, to: &str) -> bool {
        let inside = |p: &Path| inside(self.root.as_ref(), p);
        let at = plain(&base.join(to));
        let nearest = at.ancestors().find(|p| near::metadata(p).is_ok());
        inside(base) && !nearest.is_some_and(inside)
    }

    /// Cover what `file` names with `to`, counted from `base`. Where it is, if it is in the project,
    /// and the files there that were not covered before.
    fn follow(
        &mut self,
        file: &Path,
        base: &Path,
        to: &str,
        place: &str,
        does: &str,
    ) -> Option<(PathBuf, Vec<PathBuf>)> {
        let at = self.in_project(file, base, to, place)?;
        let id = real(&at);
        if self.named.seen.contains(&id) {
            return Some((at, Vec::new()));
        }
        let covered = self.covered.iter().map(|(_, b)| b.len()).sum::<usize>();
        if covered > NAMED_BYTES {
            self.not_clear(file, "It names more than Bunshn reads");
            return None;
        }
        let of = format!("named {to}");
        let files = if at.is_a_dir() {
            self.whole(&at, place, &of, does, &[])
        } else {
            let there = self.single(&at, place, &of, vec![does.to_owned()]);
            there.into_iter().map(|_| at.clone()).collect()
        };
        if at.is_there() {
            self.named.seen.push(id);
        }
        Some((at, files))
    }

    /// Where `to` leads from `base`. What is outside the project is not shown, as it can be
    /// anything of the user's: a yes is then only for once.
    fn in_project(&mut self, file: &Path, base: &Path, to: &str, place: &str) -> Option<PathBuf> {
        self.named.asked += 1;
        if self.named.asked > NAMED_MAX {
            self.not_clear(file, "It names more than Bunshn follows");
            return None;
        }
        if to.starts_with('~') || to.contains(['$', '{', '%']) || marketplaces::elsewhere(to) {
            self.not_clear(file, &format!("Bunshn cannot tell where {} is", word(to)));
            return None;
        }
        let at = base.join(to);
        if near::odd(to) {
            let why = format!("Bunshn cannot tell where {} is: {}", word(to), near::ODD);
            self.not_clear(file, &why);
            if self.named.outside < OUTSIDE_MAX {
                self.named.outside += 1;
                let role = format!("{place}odd {to}");
                self.covered.push((role, stamp(&at).into_bytes()));
            }
            return None;
        }
        // `none/../x` is `x` for a harness that only looks at the words.
        let plain = plain(&at);
        let there = |p: &Path| !near::metadata(p).is_err_and(|e| missing(&e));
        if !there(&at) && !there(&plain) {
            // The caller says so.
            return Some(at);
        }
        if real(&at) == real(&plain) && inside(self.root.as_ref(), &at) {
            return Some(at);
        }
        self.not_clear(file, &not_inside(to));
        let ids = [real(&at), real(&plain)];
        if !self.named.seen.contains(&ids[0]) && self.named.outside < OUTSIDE_MAX {
            self.named.outside += 1;
            let stamps = format!("{}{}", stamp(&at), stamp(&plain));
            let role = format!("{place}outside {to}");
            self.covered.push((role, stamps.into_bytes()));
            // What is in the project can still be named clearly, and is then covered and shown.
            let outside = |p: &PathBuf| !inside(self.root.as_ref(), p);
            self.named.seen.extend(ids.into_iter().filter(outside));
        }
        None
    }

    /// Give `p` the files read since the last time. Whether there were any.
    fn took(&mut self, p: Provider, out: &mut Vec<(Provider, File)>) -> bool {
        let files = std::mem::take(&mut self.files);
        let any = !files.is_empty();
        // The next one can look for other names in the same file.
        self.named.seen.clear();
        out.extend(files.into_iter().map(|f| (p, f)));
        any
    }

    /// Cover all that is in `dir` but for its entries `texts`. Its files.
    fn whole(
        &mut self,
        dir: &Path,
        place: &str,
        of: &str,
        does: &str,
        texts: &[&str],
    ) -> Vec<PathBuf> {
        if near::symlink_metadata(dir).is_err_and(|e| gone(&e)) {
            return Vec::new();
        }
        // Each entry for itself, so that many skills do not hide the rest.
        let list = near::read_dir(dir).and_then(|l| l.collect::<io::Result<Vec<_>>>());
        let mut list = match list {
            Ok(list) => list.into_iter().map(|e| e.path()).collect::<Vec<_>>(),
            Err(e) => {
                self.unread(dir, place, of, &e);
                return Vec::new();
            }
        };
        list.sort();
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        for path in list {
            if files.iter().map(|(_, b)| b.len()).sum::<usize>() > NAMED_BYTES {
                let e = io::Error::other("there are too many, or they are too large");
                self.unread(dir, place, of, &e);
                return Vec::new();
            }
            let name = escaped(path.file_name().unwrap_or_default());
            if texts.iter().any(|t| name.eq_ignore_ascii_case(t)) {
                continue;
            }
            let read = match path.is_a_dir() {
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
                Err(e) => {
                    self.unread(dir, place, of, &e);
                    return Vec::new();
                }
            }
        }
        let paths = files.iter().map(|(name, _)| dir.join(name)).collect();
        if !files.is_empty() {
            self.folder(dir, place, of, files, vec![does.to_owned()]);
        }
        paths
    }

    /// Cover the one file `path`. Its bytes, if it is there.
    fn single(&mut self, path: &Path, place: &str, of: &str, does: Vec<String>) -> Option<Vec<u8>> {
        if near::symlink_metadata(path).is_err_and(|e| gone(&e)) {
            return None;
        }
        let read = read_file(path, READ_MAX + 1).and_then(|b| match b.len() as u64 {
            n if n > READ_MAX => Err(io::Error::other("it is too large")),
            _ => Ok(b),
        });
        match read {
            Ok(bytes) => {
                let dir = path.parent().unwrap_or(path);
                let name = escaped(path.file_name().unwrap_or_default());
                let file = vec![(name, bytes.clone())];
                self.folder(dir, place, of, file, does);
                Some(bytes)
            }
            Err(e) => {
                self.unread(path, place, of, &e);
                // Of a file `stamp` says nothing.
                let meta = near::metadata(path).ok();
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
        let name = label(path);
        match self.files.iter_mut().find(|f| f.name == name) {
            Some(known) if known.does.iter().any(|d| d == why) => {}
            Some(known) => known.does.push(why.to_owned()),
            None => self.add(File {
                name,
                text: String::new(),
                does: vec![why.to_owned()],
            }),
        }
    }

    /// Cover the plugins in the project that the settings in `path` name.
    fn opencode_plugins(&mut self, path: &Path, place: &str) {
        let Some(bytes) = self.own_file(path) else {
            return;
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
        // The program of a model provider.
        named(&v["provider"], &|k| k == "npm", &mut names);
        for name in names {
            let url = name.strip_prefix("file://");
            let at = url.unwrap_or(&name);
            let is_path = url.is_some()
                || at.starts_with(['.', '/', '\\', '~'])
                || Path::new(at).is_absolute();
            // `file:///C:/x`
            let at = match at.strip_prefix('/') {
                Some(drive) if drive.as_bytes().get(1) == Some(&b':') => drive,
                _ => at,
            };
            let base = path.parent().unwrap_or(path);
            // Else it is from the net.
            let here = || {
                let path = base.join(at);
                let there = path.is_there() || near::exact_metadata(&path).is_ok();
                at.contains(['/', '\\', '.']) && there
            };
            if !is_path && !name.contains("{env:") && !here() {
                continue;
            }
            let does = "OpenCode runs it when it starts";
            let found = self.follow(path, base, at, place, does);
            if found.is_some_and(|(at, _)| !at.is_there()) {
                let why = format!("Bunshn does not find its plugin {}", word(&name));
                self.not_clear(path, &why);
            }
        }
    }
}

/// `path` without its `..`, by the words alone.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// The fields of `v` with this name, in capitals or not.
fn any_case<'a>(v: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    let all = v.as_object().into_iter().flatten();
    all.filter(move |(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

/// The folders that names in `file` can count from: its own, and behind a link the real one too.
fn folders(file: &Path) -> Vec<PathBuf> {
    let mut all = vec![file.to_path_buf()];
    all.extend(file.real_path());
    let mut all: Vec<_> = all.iter().filter_map(|f| f.parent()).collect();
    all.dedup_by_key(|dir| shown(dir));
    all.into_iter().map(Path::to_path_buf).collect()
}

fn not_inside(to: &str) -> String {
    format!("{} is not clearly in the project", word(to))
}

/// The top of the repository that `dir` is in, else `dir` itself.
fn repository(dir: &Path) -> &Path {
    let mut dirs = dir.ancestors();
    dirs.find(|d| d.join(".git").is_there()).unwrap_or(dir)
}

/// The texts of a list in the settings of an agent, or the one text that is there. `None`: it is
/// something else, or not to be told.
fn list(value: &str) -> Option<Vec<String>> {
    let text = |t: &str| {
        let t = plain_text(t.trim())?;
        (!t.contains(": ") && !t.ends_with(':')).then(|| t.to_owned())
    };
    let value = value.trim();
    // Before a comment and behind a "-" it is a space.
    if value.contains('\t') {
        return None;
    }
    if let Some(inner) = value.strip_prefix('[') {
        let inner = inner.split(" #").next()?.trim_end().strip_suffix(']')?;
        let all = inner.split(',').map(str::trim).filter(|t| !t.is_empty());
        return all.map(text).collect();
    }
    let lines = value.lines().map(str::trim);
    let mut lines = lines
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .peekable();
    match lines.peek() {
        None => Some(Vec::new()),
        Some(first) if first.starts_with("- ") => {
            lines.map(|l| text(l.strip_prefix("- ")?)).collect()
        }
        Some(_) => text(value).map(|t| vec![t]),
    }
}

/// The texts in `v` whose key is one of `which`, however deep.
fn named(v: &Value, which: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
    match v {
        Value::Array(all) => all.iter().for_each(|v| named(v, which, out)),
        Value::Object(all) => {
            for (k, v) in all {
                match v.as_str() {
                    Some(text) if which(k) => out.push(text.to_owned()),
                    _ => named(v, which, out),
                }
            }
        }
        _ => {}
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

/// The names of `all`, as in "A, B and C".
fn names(all: &[Provider]) -> String {
    let all: Vec<_> = all.iter().map(|p| name(*p)).collect();
    match all.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => all.concat(),
    }
}

/// What each harness would do, of the whole card.
pub(super) fn would(card: &Value) -> String {
    use Provider::{Antigravity, ClaudeCode, Codex, OpenCode};
    let all = [ClaudeCode, OpenCode, Codex, Antigravity].map(|p| format!("{} would", name(p)));
    let all: Vec<_> = all.iter().filter_map(|k| card[k].as_str()).collect();
    all.join("\n")
}

impl Found {
    /// The same as `provider` is asked about it. What of Claude's cannot be loaded is no reason
    /// for the others, but then a yes is only for once, and not one for Claude: it has an id of
    /// its own.
    pub(super) fn asked_by(mut self, provider: Provider) -> Self {
        if self.blocked && provider != Provider::ClaudeCode {
            self.id += " without Claude";
            (self.blocked, self.without_claude) = (false, true);
        }
        self
    }

    /// `card`, which is Claude's, with what the others would load. Claude's words stay as they are.
    pub(super) fn with_others(&self, mut card: Value, texts: bool) -> Value {
        let mut others = self.loads.clone();
        others.retain(|p| *p != Provider::ClaudeCode);
        if others.is_empty() {
            return card;
        }
        for p in &others {
            let files = self.others.iter().filter(|(of, _)| of == p);
            let does = files.flat_map(|(_, f)| f.does.iter().map(|d| format!("{}: {d}", f.name)));
            let does: Vec<_> = does.collect();
            card[format!("{} would", name(*p))] = json!(match does.is_empty() {
                true => "Load the project's skills".to_owned(),
                false => does.join("\n"),
            });
        }
        let claude = self.loads.contains(&Provider::ClaudeCode) && !self.without_claude;
        let mut know = String::new();
        if claude {
            know += card["Good to know"].as_str().unwrap_or_default();
            know += "\n\nThat is about Claude. ";
        } else {
            let all = card.as_object_mut().expect("object");
            let would = all.remove("Claude would");
            if let Some(would) = would.filter(|_| self.without_claude) {
                all.insert("Claude does not load".to_owned(), would);
                know += "Bunshn cannot find all that Claude would run here, so Claude goes on \
                         without it, whatever you answer.\n";
            }
        }
        if self.blocked {
            know += &format!("You are asked separately about {}.", names(&others));
        } else {
            if claude {
                know += "It is the same for the others, but for what is said here.\n";
                if self.only_skills {
                    know += A_SKILL;
                }
            } else {
                know += "This came with the project. ";
                know += match self.only_skills {
                    true => A_SKILL,
                    false => "The agents do it as you, without asking.\n",
                };
                know += &CLAUDE_UNCHECKED.replace("Claude", "an agent");
                know += "\nTrust: loads this content in this project for good. Only on the server's \
                         own computer, and only if all of it is shown here. Settings > Projects \
                         takes it back.\n\
                         Load once: loads it in this thread and its sub-threads, until the server \
                         restarts.\n\
                         Go on without: see below for each agent.\n";
            }
            if others.contains(&Provider::Antigravity) {
                know += "Of Antigravity, the project's skills and rules are neither shown nor \
                         checked, and you are not asked again if they change. Only the skills in \
                         .agents/skills of this folder and those above it are shown and checked.\n";
            }
            let mut covers = others.clone();
            covers.extend(claude.then_some(Provider::ClaudeCode));
            covers.sort_by_key(|p| *p != Provider::ClaudeCode);
            know += &format!(
                "Your answer is for {}. Grok is not covered: Bunshn does not hold it back, only \
                 Grok's own trust in folders does.",
                names(&covers)
            );
            for p in &others {
                know += match p {
                    Provider::OpenCode => {
                        "\nIf you go on without, OpenCode runs without the project's settings, \
                         tool servers, plugins, skills, commands and agents. OpenCode still gets \
                         the project's AGENTS.md, or CLAUDE.md where there is none."
                    }
                    Provider::Codex => {
                        "\nIf you go on without, Codex runs without the project's settings, tool \
                         servers, hooks and agents. Codex still gets the project's AGENTS.md. It is \
                         not told of the project's skills, though it can still read their files. \
                         Where the project has skills, Codex gets no list of skills at all, so name \
                         your own ones with $ too."
                    }
                    Provider::Antigravity => {
                        "\nAntigravity cannot start without them. If you go on without, the turn \
                         ends, and your prompt is not sent."
                    }
                    Provider::ClaudeCode | Provider::Grok => "",
                };
            }
        }
        card["Good to know"] = json!(know);
        for (_, f) in &self.others {
            put_text(&mut card, f, texts);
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
        let found = read(&places).map(|f| f.asked_by(ctx.thread.provider));
        let Some(found) = found else {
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
    near::opened([cwd.into()], || trust_levels(cwd, open))
}

fn trust_levels(cwd: &str, open: bool) -> Value {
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
    near::opened([cwd.to_owned()], || instructions_of(cwd, names))
}

fn instructions_of(cwd: &Path, names: &[&str]) -> Option<String> {
    let mut dirs: Vec<_> = cwd.ancestors().collect();
    let root = dirs.iter().position(|d| d.join(".git").is_there());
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
            write(&dir, file, if by == Codex { "" } else { "{}" });
            let first = at(&dir).expect(file);
            assert_eq!(first.loads, [by], "{file}");
            assert!(first.lasts, "{file}");
            assert_eq!(first.id, at(&dir).unwrap().id);
            write(&dir, file, if by == Codex { "# x" } else { "{ }" });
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

    fn covered(dir: &Path, file: &str) {
        let before = at(dir).map(|f| f.id);
        write(dir, file, "MARK-1");
        let one = at(dir).unwrap_or_else(|| panic!("{file}: nothing to ask"));
        assert!(one.lasts, "{file}");
        assert!(
            one.describe("p").0.to_string().contains("MARK-1"),
            "{file} is shown"
        );
        write(dir, file, "MARK-2");
        let two = at(dir).unwrap();
        assert!(before != Some(one.id.clone()) && one.id != two.id, "{file}");
    }

    /// A yes is for once, and nothing of the user's is shown. The card.
    fn outside(found: &Found, to: &str) -> String {
        let shown = found.describe("p").0.to_string();
        assert!(!found.lasts && !shown.contains("SECRET"), "{to}: {shown}");
        shown
    }

    /// `//x` is another computer on Windows, which is not looked at, and else a path like `/x`.
    fn why_outside(to: &str) -> &'static str {
        match cfg!(windows) && to.starts_with("//") {
            true => "Bunshn cannot tell where",
            false => "is not clearly in the project",
        }
    }

    /// Its own text can have it run what it says, as `// turbo-all` does.
    #[test]
    fn every_workflow_is_covered() {
        for file in ["workflow.json", "deep/run.py", "a.md", "deep/B.MD"] {
            let dir = temp_dir("others-workflow");
            write(&dir, ".agents/rules/a.md", "text");
            assert!(at(&dir).is_none());
            covered(&dir, &format!(".agents/workflows/{file}"));
            assert_eq!(at(&dir).unwrap().loads, [Provider::Antigravity]);
        }
    }

    #[test]
    fn the_personal_folder_of_antigravity_is_covered() {
        let var = if cfg!(windows) { "USERNAME" } else { "USER" };
        let user = std::env::var(var).unwrap_or_default();
        for (key, to, full) in [
            ("personal_customization_dir", "people/{user}", true),
            ("personalCustomizationDir", "./people/{user}/", false),
        ] {
            let root = temp_dir("others-personal");
            let dir = root.join("p");
            fs::create_dir_all(dir.join(".git")).unwrap();
            let set = |to: &str| {
                write(&dir, ".gemini/config.json", &json!({key: to}).to_string());
                at(&dir).unwrap()
            };
            if !user.is_empty() {
                assert!(!set(to).lasts, "not there");
                let files = ["hooks.json", "workflows/run.py"];
                for file in &files[..if full { 2 } else { 1 }] {
                    covered(&dir, &format!("people/{user}/.agents/{file}"));
                }
            }
            // Elsewhere or not to be told: for once, and what is there is not shown.
            write(&root, "out/.agents/hooks.json", "SECRET-1");
            let paths = ["../out", "~/x", "{home}/x", "$X/y"];
            for to in &paths[..if full { 4 } else { 1 }] {
                outside(&set(to), to);
            }
            if !full {
                continue;
            }
            for to in ["//192.0.2.1/x", "/192.0.2.1/x", "../none"] {
                let shown = outside(&set(to), to);
                assert!(shown.contains(why_outside(to)), "{to}: {shown}");
            }
            if cfg!(unix) {
                // Such a path is one of this computer there.
                let to = format!("/{}/out", root.display());
                outside(&set(&to), &to);
            }
            let before = set("../out").id;
            write(&root, "out/.agents/hooks.json", "SECRET-22");
            assert_ne!(set("../out").id, before);
        }
        let dir = temp_dir("others-personal-odd");
        write(&dir, ".gemini/config.json", "{} // more");
        assert!(!at(&dir).unwrap().lasts);
    }

    #[test]
    fn what_antigravitys_lists_name_is_covered() {
        for list in ["plugins.json", "agents.json", "workflows.json"] {
            let dir = temp_dir("others-lists");
            let list = format!(".agents/{list}");
            let entries = |to: &str| json!({"entries": [{"path": to}]}).to_string();
            write(&dir, &list, &entries("tools/x"));
            assert!(!at(&dir).unwrap().lasts, "not there");
            covered(&dir, "tools/x/hooks.json");
            write(&dir, &list, &entries("../elsewhere"));
            fs::create_dir_all(dir.join("../elsewhere")).unwrap();
            assert!(!at(&dir).unwrap().lasts, "{list}");
            let more = json!({"inherits": [{"path": "tools/more.json"}]});
            write(&dir, &list, &more.to_string());
            assert!(!at(&dir).unwrap().lasts, "{list}");
        }
    }

    #[test]
    fn the_files_that_codexs_settings_name_are_covered() {
        let root = temp_dir("others-codex-files");
        let dir = root.join("p");
        fs::create_dir_all(dir.join(".git")).unwrap();
        let names = |to: &str| format!("[agents.a]\nconfig_file = \"{to}\"\n");
        write(&dir, ".codex/config.toml", &names("../shared/a.toml"));
        let before = at(&dir).unwrap();
        assert!(!before.lasts, "not there");
        // That one names another.
        let next = |n: usize| format!("# MARK-{n}\nmodel_instructions_file = \"b.md\"\n");
        write(&dir, "shared/a.toml", &next(1));
        let one = at(&dir).unwrap();
        assert!(!one.lasts && one.id != before.id);
        assert!(one.describe("p").0.to_string().contains("MARK-1"));
        covered(&dir, "shared/b.md");

        write(&root, "out.toml", "SECRET-1");
        for to in ["../../out.toml", "~/a.toml"] {
            write(&dir, ".codex/config.toml", &names(to));
            outside(&at(&dir).unwrap(), to);
        }
        for to in ["//192.0.2.1/a.toml", "/192.0.2.1/a.toml", "../../none.toml"] {
            write(&dir, ".codex/config.toml", &names(to));
            let shown = outside(&at(&dir).unwrap(), to);
            assert!(shown.contains(why_outside(to)), "{to}: {shown}");
        }
        if cfg!(unix) {
            // Such a path is one of this computer there.
            let to = format!("/{}/out.toml", root.display());
            write(&dir, ".codex/config.toml", &names(&to));
            outside(&at(&dir).unwrap(), &to);
        }
        write(&dir, ".codex/config.toml", "{}");
        assert!(!at(&dir).unwrap().lasts, "not understood");
    }

    #[test]
    fn what_antigravitys_agents_name_is_covered() {
        let agent = |list: &str| format!("---\nname: a\n{list}\n---\nWork.\n");
        for (file, list, named) in [
            (
                ".agents/agents/a.md",
                "plugins:\n  - ../../tools/h",
                "tools/h/hooks.json",
            ),
            (
                ".agents/agents/a/agent.md",
                "hooks: ['../../../tools/h.json'] # x",
                "tools/h.json",
            ),
            (
                ".agents/agents/a.md",
                "Hooks: //tools/h",
                "tools/h/hooks.json",
            ),
            (
                ".agents/plugins/p/agents/a.md",
                "agents:\n- h/b.md # mine",
                ".agents/plugins/p/agents/h/b.md",
            ),
            (
                "_agents/agents/a.md",
                "plugins:\n  - \"//tools/h\"",
                "tools/h/deep/run.sh",
            ),
        ] {
            let dir = temp_dir("others-agents-name");
            fs::create_dir_all(dir.join(".git")).unwrap();
            write(&dir, file, &agent(list));
            covered(&dir, named);
        }
        // One that is named names another.
        let dir = temp_dir("others-agents-name");
        write(&dir, ".agents/agents/a.md", &agent("agents: [//more/b.md]"));
        write(&dir, "more/b.md", &agent("plugins: [../tools]"));
        covered(&dir, "tools/hooks.json");

        for list in [
            "plugins: [//../out]",
            "hooks: [../../../out]",
            "hooks: [~/x]",
            "plugins:\n  - path: x",
            "plugins: &a [x]",
            "\"plug\\x69ns\": [x]",
        ] {
            let root = temp_dir("others-agents-out");
            let dir = root.join("p");
            write(&root, "out/hooks.json", "SECRET");
            write(&dir, ".agents/agents/a.md", &agent(list));
            let found = at(&dir).unwrap();
            let shown = found.describe("p").0.to_string();
            assert!(!found.lasts && !shown.contains("SECRET"), "{list}: {shown}");
        }
    }

    #[test]
    fn what_an_agent_names_is_followed_or_not_for_good() {
        let agent = |list: &str| format!("---\nname: a\n{list}\n---\nWork.\n");
        // Codex took the same file before.
        let dir = temp_dir("others-agents-seen");
        write(
            &dir,
            ".codex/config.toml",
            "model_instructions_file = \"../tools/a.md\"",
        );
        write(
            &dir,
            ".agents/agents/b.md",
            &agent("agents: ../../tools/a.md"),
        );
        write(&dir, "tools/a.md", &agent("plugins: ./more"));
        covered(&dir, "tools/more/hooks.json");
        // A list in two ways.
        let dir = temp_dir("others-agents-two");
        let lists = r#"{"Entries": [], "entries": [{"path": "../tools"}]}"#;
        write(&dir, ".agents/plugins.json", lists);
        covered(&dir, "tools/hooks.json");
        // A link within the project: it can count from either end.
        let dir = temp_dir("others-agents-link");
        write(&dir, "real/deep/a.md", &agent("plugins: ../tools"));
        fs::create_dir_all(dir.join(".agents")).unwrap();
        file_link(&dir.join(".agents/agents"), &dir.join("real/deep"));
        if cfg!(windows) {
            covered(&dir, "real/tools/hooks.json");
        } else {
            // There `link/../tools` is beside the folder that the link leads to, but beside the
            // link for who goes by the words: covered, and only for once.
            write(&dir, "real/tools/hooks.json", "MARK-1");
            let one = at(&dir).unwrap();
            let shown = one.describe("p").0.to_string();
            assert!(!one.lasts && shown.contains("MARK-1"), "{shown}");
            write(&dir, "real/tools/hooks.json", "MARK-2");
            assert_ne!(at(&dir).unwrap().id, one.id);
        }
        let dir = temp_dir("others-lists-link");
        write(
            &dir,
            "real/plugins.json",
            r#"{"entries": [{"path": "more"}]}"#,
        );
        fs::create_dir_all(dir.join(".agents")).unwrap();
        if file_link(
            &dir.join(".agents/plugins.json"),
            &dir.join("real/plugins.json"),
        ) {
            covered(&dir, "real/more/hooks.json");
        }
        // Tabs, and ends of a line that not all take for one.
        for list in [
            "plugins:\n  -\t../more",
            "plugins: ../more\t# mine",
            "description: x\u{2028}---\nplugins: ../more",
            "description: x\u{85}---\nplugins: ../more",
            "description: x\r---\nplugins: ../more",
        ] {
            let dir = temp_dir("others-agents-odd");
            write(&dir, ".agents/agents/a.md", &agent(list));
            assert!(!at(&dir).unwrap().lasts, "{list:?}");
        }
    }

    #[test]
    fn a_name_that_is_not_found_is_not_for_good() {
        let agent = |list: &str| format!("---\nname: a\n{list}\n---\nWork.\n");
        // What is not found could be another path to Antigravity.
        for list in [
            "hooks: ../../tools/h, x",
            "hooks: x ../../tools/h",
            "hooks:\n  - - ../../tools/h",
            "hooks: file:///tools/h",
            "hooks: ../../none",
        ] {
            let dir = temp_dir("others-agents-none");
            write(&dir, "tools/h/hooks.json", "{}");
            write(&dir, ".agents/agents/a.md", &agent(list));
            assert!(!at(&dir).unwrap().lasts, "{list:?}");
        }
        for (file, text) in [
            (".agents/plugins.json", r#"{"entries": [{"path": "none"}]}"#),
            (
                ".codex/config.toml",
                "model_instructions_file = \"none.md\"",
            ),
            (
                ".gemini/config.json",
                r#"{"personalCustomizationDir": "none"}"#,
            ),
        ] {
            let dir = temp_dir("others-none");
            write(&dir, file, text);
            assert!(!at(&dir).unwrap().lasts, "{file}");
        }
    }

    #[test]
    fn settings_behind_unseen_signs_are_not_for_good() {
        let agent = |list: &str| format!("---\nname: a\n{list}\n---\nWork.\n");
        // Behind signs that nobody sees.
        for before in [
            "\u{feff}\u{feff}",
            "\u{feff}\n",
            "\u{feff}\u{200b}\n\n",
            "\n",
        ] {
            let dir = temp_dir("others-agents-unseen");
            let text = format!("{before}{}", agent("plugins: ../more"));
            write(&dir, ".agents/agents/a.md", &text);
            assert!(!at(&dir).unwrap().lasts, "{before:?}");
        }
    }

    #[test]
    fn the_card_says_that_skills_and_rules_are_not_checked() {
        // Skills and rules are not looked at, and the card says so.
        let dir = temp_dir("others-unchecked");
        write(&dir, ".agents/hooks.json", "{}");
        let said = at(&dir).unwrap().describe("p").0.to_string();
        assert!(said.contains("skills and rules"), "{said}");
        write(&dir, ".claude/settings.json", r#"{"model": "x"}"#);
        write(
            &dir,
            ".mcp.json",
            r#"{"mcpServers": {"a": {"command": "b"}}}"#,
        );
        let said = at(&dir).unwrap().describe("p").0.to_string();
        assert!(said.contains("skills and rules"), "{said}");
    }

    /// The folder in the main checkout can itself be a link.
    #[test]
    fn a_link_in_the_main_checkout_does_not_lead_out() {
        let root = temp_dir("others-main-link");
        let (top, own) = (root.join("p"), root.join("own"));
        write(&own, ".codex/config.toml", "# SECRET");
        fs::create_dir_all(top.join("sub")).unwrap();
        let git = top.join("f/.git/worktrees/w");
        write(&git, "commondir", "../..");
        write(&git, "gitdir", &top.join(".git").to_string_lossy());
        write(&top, ".git", "gitdir: f/.git/worktrees/w");
        crate::skill_check::tests::link(&top.join("f/sub"), &own);
        let found = at(&top.join("sub")).unwrap();
        let shown = found.describe("p").0.to_string();
        assert!(!found.lasts && !shown.contains("SECRET"), "{shown}");
    }

    /// The project is the folder that is open, not the repository around it, and not a file.
    #[test]
    fn a_repository_above_does_not_make_it_the_projects() {
        for git in [true, false] {
            for (at_, to) in [("opencode.json", "own/key"), (".agents/x", "own")] {
                let root = temp_dir("others-above");
                let dir = root.join("p");
                fs::create_dir_all(&dir).unwrap();
                if git {
                    fs::create_dir_all(root.join(".git")).unwrap();
                }
                write(&root, "own/key", "SECRET");
                if !file_link(&dir.join(at_), &root.join(to)) {
                    continue;
                }
                let found = at(&dir).unwrap();
                let shown = found.describe("p").0.to_string();
                assert!(!found.lasts && !shown.contains("SECRET"), "{at_}: {shown}");
            }
        }
    }

    /// Whether it could be made: a link to a file needs a right on Windows.
    fn file_link(at: &Path, to: &Path) -> bool {
        if to.is_dir() {
            crate::skill_check::tests::link(at, to);
            return true;
        }
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(to, at);
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(to, at);
        if made.is_err() {
            eprintln!("no right to make a link to a file: not tried");
        }
        made.is_ok()
    }

    #[test]
    fn no_file_hides_another_on_the_card() {
        #[cfg(windows)]
        let names = {
            use std::os::windows::ffi::OsStringExt as _;
            [0xd800, 0xd801].map(|c| std::ffi::OsString::from_wide(&[c, 46, 106, 115]))
        };
        #[cfg(unix)]
        let names = ["a\nb.js", "a b.js"].map(std::ffi::OsString::from);
        let dir = temp_dir("others-names");
        let plugins = dir.join(".opencode/plugins");
        fs::create_dir_all(&plugins).unwrap();
        for (n, name) in names.iter().enumerate() {
            fs::write(plugins.join(name), format!("MARK-{n}")).unwrap();
        }
        let found = at(&dir).unwrap();
        let shown = found.describe("p").0.to_string();
        let both = shown.contains("MARK-0") && shown.contains("MARK-1");
        assert!(both || !found.lasts, "{shown}");
        let names: Vec<_> = found.others.iter().map(|(_, f)| &f.name).collect();
        let mut once = names.clone();
        once.sort();
        once.dedup();
        assert_eq!(once.len(), names.len(), "{names:?}");
        assert!(
            names.iter().all(|n| !n.contains(['\n', '\u{fffd}'])),
            "{names:?}"
        );
    }

    #[test]
    fn a_doubt_does_not_hide_the_file_from_the_card() {
        for (file, text) in [
            ("opencode.json", "{\"mcp\": \"RUNS\"} // x"),
            (
                "opencode.json",
                r#"{"mcp": "RUNS", "plugin": ["{file:x}", "./none"]}"#,
            ),
            (
                ".codex/config.toml",
                "x_file = \"~/a\"\n[mcp_servers.x]\ncommand = \"RUNS\"",
            ),
            (".codex/config.toml", "RUNS"),
            (".gemini/config.json", "{\"env\": \"RUNS\"} // x"),
            (".agents/plugins.json", "{\"entries\": \"RUNS\"} // x"),
        ] {
            let dir = temp_dir("others-doubt");
            write(&dir, file, text);
            let found = at(&dir).unwrap();
            assert!(!found.lasts, "{text}");
            let card = found.describe("p").0;
            let of = |(k, v): (&String, &Value)| k.starts_with("File ") && v == text;
            assert!(card.as_object().unwrap().iter().any(of), "{card}");
        }
    }

    #[test]
    fn what_is_the_users_own_is_not_shown() {
        for (file, text) in [
            ("opencode.json", r#"{"plugin": ["../own/key"]}"#),
            ("opencode.json", r#"{"plugin": ["../own"]}"#),
            (
                ".opencode/opencode.json",
                r#"{"plugin": ["../../own/key"]}"#,
            ),
            (".agents/link", ""),
            (".agents/deep/link", ""),
            (".codex/agents/link", ""),
            (".opencode/link", ""),
            (".agents", ""),
        ] {
            let root = temp_dir("others-own");
            let dir = root.join("p");
            fs::create_dir_all(&dir).unwrap();
            write(&root, "own/key", "SECRET-1");
            match text {
                "" => crate::skill_check::tests::link(&dir.join(file), &root.join("own")),
                _ => write(&dir, file, text),
            }
            let found = at(&dir).unwrap();
            let shown = found.describe("p").0.to_string();
            assert!(
                !shown.contains("SECRET") && !found.lasts,
                "{file} {text}: {shown}"
            );
            write(&root, "own/key", "SECRET-22");
            assert_ne!(at(&dir).unwrap().id, found.id, "{file} {text}");
        }
    }

    #[test]
    fn more_that_the_settings_name_is_covered() {
        for (file, text, named) in [
            (
                "opencode.json",
                r#"{"provider": {"x": {"npm": "file://./tools/a.js"}}}"#,
                "tools/a.js",
            ),
            (
                ".codex/config.toml",
                "model_catalog_json = \"../models.json\"",
                "models.json",
            ),
            (
                ".agents/plugins.json",
                r#"{"Entries": [{"Path": "tools/x"}]}"#,
                "tools/x/hooks.json",
            ),
            (
                ".agents/plugins.json",
                r#"{"entries": [{"path": "../tools/x"}]}"#,
                "tools/x/hooks.json",
            ),
        ] {
            let dir = temp_dir("others-more");
            fs::create_dir_all(dir.join(".git")).unwrap();
            write(&dir, file, text);
            covered(&dir, named);
        }
        // A folder that is not there, and out again: some harnesses only look at the words.
        let dir = temp_dir("others-more");
        write(
            &dir,
            ".codex/config.toml",
            "x_file = \"none/../../../evil.toml\"",
        );
        write(&dir, "../evil.toml", "SECRET");
        let found = at(&dir).unwrap();
        assert!(!found.lasts && !found.describe("p").0.to_string().contains("SECRET"));
    }

    /// The project can name one file as often as it likes, before anybody is asked.
    #[test]
    fn a_file_named_often_is_read_once() {
        let dir = temp_dir("others-often");
        write(&dir, "tools/x/large.txt", &"x".repeat(1 << 20));
        let all: Vec<_> = (0..50).map(|_| json!({"path": "tools/x"})).collect();
        write(
            &dir,
            ".agents/plugins.json",
            &json!({"entries": all}).to_string(),
        );
        let read = at(&dir).unwrap();
        assert!(read.others.len() < 10, "{}", read.others.len());
    }

    #[test]
    fn a_plugins_name_is_one_line() {
        let dir = temp_dir("others-line");
        write(&dir, "opencode.json", r#"{"plugin": ["./a\nCodex: fine"]}"#);
        let card = at(&dir).unwrap().describe("p").0;
        let would = card["OpenCode would"].as_str().unwrap();
        assert!(!would.contains("\nCodex: fine"), "{would}");
    }

    /// What the card says of each harness, with Claude's own words as they are.
    #[test]
    fn the_card_says_what_an_answer_does_to_each() {
        let mcp = r#"{"mcpServers": {"x": {"command": "x"}}}"#;
        let card = |files: &[(&str, &str)]| {
            let dir = temp_dir("others-card");
            for (file, text) in files {
                write(&dir, file, text);
            }
            at(&dir).unwrap().describe("p").0
        };
        let alone = card(&[(".mcp.json", mcp)]);
        let claude = alone["Good to know"].as_str().unwrap();
        assert!(!claude.contains("Codex") && !claude.contains("Grok"));

        let own = [
            ("OpenCode", "opencode.json", "{}"),
            ("Codex", ".codex/config.toml", "# x"),
            ("Antigravity", ".agents/hooks.json", "{}"),
        ];
        let says = [
            ("OpenCode", "OpenCode runs without the project's settings"),
            ("OpenCode", "OpenCode still gets the project's AGENTS.md"),
            ("Codex", "Codex runs without the project's settings"),
            ("Codex", "Codex still gets the project's AGENTS.md"),
            ("Codex", "name your own ones with $ too"),
            ("Antigravity", "Antigravity cannot start without them"),
            ("Antigravity", "your prompt is not sent"),
        ];
        for (name, file, text) in own {
            for with in [false, true] {
                let mut files = vec![(file, text)];
                files.extend(with.then_some((".mcp.json", mcp)));
                let card = card(&files);
                let know = card["Good to know"].as_str().unwrap();
                assert!(card[format!("{name} would")].is_string(), "{card}");
                assert!(know.contains("Grok is not covered"), "{know}");
                for (of, says) in says {
                    assert_eq!(know.contains(says), of == name, "{name}, {says}: {know}");
                }
                assert_eq!(know.starts_with(claude), with, "{know}");
                assert_eq!(
                    card["Claude would"],
                    if with {
                        alone["Claude would"].clone()
                    } else {
                        Value::Null
                    }
                );
                for button in ["Trust:", "Load once:", "Go on without:"] {
                    assert_eq!(know.matches(button).count(), 1, "{button} {know}");
                }
            }
        }
        let all = card(&own.map(|(_, file, text)| (file, text)));
        let know = all["Good to know"].as_str().unwrap();
        assert!(know.contains("OpenCode, Codex and Antigravity"), "{know}");
    }

    #[test]
    fn skills_alone_ask_only_where_they_would_be_missing() {
        let dir = temp_dir("others-skills");
        // No skill: nothing that Codex would load.
        fs::create_dir_all(dir.join(".agents/skills/empty")).unwrap();
        write(&dir, ".agents/skills/readme.md", "x");
        assert!(at(&dir).is_none_or(|f| !f.loads.contains(&Provider::Codex)));
        // Each file of a skill is shown, and a change of it asks again.
        for file in ["SKILL.md", "scripts/run.sh"] {
            covered(&dir, &format!(".agents/skills/x/{file}"));
        }
        let found = at(&dir).unwrap();
        assert_eq!(found.loads, [Provider::OpenCode, Provider::Codex]);
        let (card, whole) = found.describe("p");
        assert!(whole && card["OpenCode would"].is_string());
        let would = card["Codex would"].as_str().unwrap();
        assert!(would.contains(".agents/skills: Can load"), "{would}");
        let know = card["Good to know"].as_str().unwrap();
        // That is said of what runs by itself.
        assert!(!know.contains("without asking"), "{know}");
        for says in ["with the access of its thread", "Trust:", "Load once:"] {
            assert!(know.contains(says), "{says}: {know}");
        }
        // Not where something runs too.
        write(&dir, ".codex/config.toml", "# x");
        let card = at(&dir).unwrap().describe("p").0;
        let know = card["Good to know"].as_str().unwrap();
        assert!(know.contains("without asking"), "{know}");
        // Beside Claude's card, which says that of Claude.
        fs::remove_file(dir.join(".codex/config.toml")).unwrap();
        write(&dir, ".mcp.json", r#"{"mcpServers": {"x": {}}}"#);
        let card = at(&dir).unwrap().describe("p").0;
        let know = card["Good to know"].as_str().unwrap();
        assert!(know.contains("with the access of its thread"), "{know}");
        // In a folder above.
        let dir = temp_dir("others-skills-above");
        write(&dir, ".agents/skills/x/SKILL.md", "x");
        fs::create_dir_all(dir.join("sub")).unwrap();
        let found = at(&dir.join("sub")).unwrap();
        assert!(found.lasts && found.loads.contains(&Provider::Codex));
        // What is no text cannot be shown.
        fs::write(dir.join(".agents/skills/x/a.bin"), [0xff, 0xfe]).unwrap();
        assert!(!at(&dir).unwrap().lasts);
        // Claude's own card stays as it is.
        let dir = temp_dir("others-claude");
        write(&dir, ".mcp.json", r#"{"mcpServers": {"x": {}}}"#);
        assert!(at(&dir).unwrap().describe("p").0["Claude would"].is_string());
    }

    #[test]
    fn a_projects_codex_skills_are_noticed() {
        for name in [".agents", ".codex"] {
            let dir = temp_dir("others-has-skills");
            let sub = dir.join("sub");
            fs::create_dir_all(&sub).unwrap();
            fs::create_dir_all(dir.join(name).join("skills")).unwrap();
            assert!(!codex_has_project_skills(&sub), "{name}: empty");
            // Nothing that Codex loads.
            for file in [
                "readme.md",
                "a/skill.md",
                ".hid/SKILL.md",
                "1/2/3/4/5/6/7/SKILL.md",
                "b/SKILL.md/x",
            ] {
                write(&dir, &format!("{name}/skills/{file}"), "x");
                assert!(!codex_has_project_skills(&sub), "{name}: {file}");
            }
            write(&dir, &format!("{name}/skills/1/2/3/4/5/6/SKILL.md"), "x");
            assert!(codex_has_project_skills(&sub), "{name}: deep");
            fs::remove_file(dir.join(name).join("skills/1/2/3/4/5/6/SKILL.md")).unwrap();
            write(&dir, &format!("{name}/skills/a2/SKILL.md"), "x");
            assert!(codex_has_project_skills(&sub), "{name}: above");
            assert!(codex_has_project_skills(&dir), "{name}");
        }
        // Directly in `skills`, and behind a link to a folder, which `skills` can be itself.
        let dir = temp_dir("others-has-top");
        write(&dir, ".agents/skills/SKILL.md", "x");
        assert!(codex_has_project_skills(&dir));
        for link in ["linked/.agents/skills/in", "root/.agents/skills"] {
            let dir = temp_dir("others-has-link");
            write(&dir, "away/a/SKILL.md", "x");
            // By its parts: `mklink` takes no `/`.
            let link: PathBuf = dir.join(link).components().collect();
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(dir.join("away"), &link).unwrap();
            // A junction, which needs no right of its own.
            #[cfg(windows)]
            assert!(
                std::process::Command::new("cmd")
                    .args(["/c", "mklink", "/J"])
                    .args([&link, &dir.join("away")])
                    .stdout(std::process::Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
            let project = dir.join(link.strip_prefix(&dir).unwrap().iter().next().unwrap());
            assert!(codex_has_project_skills(&project), "{}", link.display());
        }
        // One that cannot be read counts.
        let dir = temp_dir("others-has-unread");
        let skills = dir.join(".agents/skills");
        fs::create_dir_all(&skills).unwrap();
        #[cfg(windows)]
        let _held = {
            use std::os::windows::fs::OpenOptionsExt as _;
            // FILE_FLAG_BACKUP_SEMANTICS opens a folder; nobody else may while it is held.
            let mut how = fs::OpenOptions::new();
            how.read(true).share_mode(0).custom_flags(0x0200_0000);
            how.open(&skills).unwrap()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&skills, fs::Permissions::from_mode(0o0)).unwrap();
            // Root reads it all the same.
            if fs::read_dir(&skills).is_ok() {
                return;
            }
        }
        assert!(codex_has_project_skills(&dir));
    }

    #[test]
    fn codexs_skills_are_found_on_disk() {
        let dir = temp_dir("others-codex-skills");
        write(&dir, ".agents/skills/ship/SKILL.md", "text");
        let named = "---\ndescription: x\nname: \"other\"\n---\nname: text";
        write(&dir, "sub/.codex/skills/deep/er/SKILL.md", named);
        write(&dir, ".agents/skills/none/readme.md", "name: none");
        let mut found = codex_skills(Some(&dir.join("sub")), false).project;
        found.sort();
        assert_eq!(found, ["er", "other", "ship"]);
        assert!(codex_skills(None, true).project.is_empty());
        // However it is written, and behind another one.
        for yaml in [
            "metadata:\n  name: decoy\nname: ship",
            "\"name\": ship",
            "name : 'ship' # note",
            "name: >-\n  ship",
            "name:\n  ship",
            "{description: x, name: ship}",
        ] {
            let names = given_names(&format!("---\r\n{yaml}\n---\ntext"));
            assert!(names.contains(&"ship".to_owned()), "{yaml}: {names:?}");
        }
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
