//! Code index (tree-sitter): every source file's definitions and references, from the grammar
//! crates' own tag queries. It gives agents (MCP `code_map`, `code_outline`, `code_symbols`,
//! `code_references`) and the desktop (Code tab, Files outline, symbol search) a cheap view of a
//! codebase with nothing installed: syntax only, no types (`lsp.rs` has those).
//!
//! One index per workspace, kept in memory as symbols only (no trees). Every ask re-lists the
//! files (at most every `LIST_TTL`) and re-parses only those whose size or mtime changed, on up
//! to `PARSE_THREADS` threads (more threads parse faster but leave a larger heap behind). The map ranks files
//! by PageRank over "file A references a name that file B defines".

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

use crate::store::lock;
use bunshn_protocol::{CodeFile, CodeSymbol};
use tree_sitter::{Language, Parser, Query, QueryCursor, StreamingIterator as _};

/// Files listed per workspace, at most.
const MAX_FILES: usize = 20_000;
/// The same for finding files by name.
const MAX_PATHS: usize = 100_000;
/// Larger files are skipped (generated or vendored, usually).
const MAX_SIZE: u64 = 512 * 1024;
const SIGNATURE_MAX: usize = 160;
/// How long a file listing is reused: listing runs git, which walks untracked folders.
const LIST_TTL: Duration = Duration::from_secs(10);
/// A workspace's symbols are dropped after this long unused (removed worktrees, old threads).
pub const IDLE: Duration = Duration::from_secs(10 * 60);
const PARSE_THREADS: usize = 4;
/// Symbols sent to a client with a map, at most: that of a big workspace would not fit a frame.
pub const MAP_SYMBOLS: usize = 20_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Lang {
    Rust,
    Python,
    Go,
    JavaScript,
    TypeScript,
    Tsx,
    C,
    Cpp,
    Java,
}

impl Lang {
    const ALL: [Lang; 9] = [
        Lang::Rust,
        Lang::Python,
        Lang::Go,
        Lang::JavaScript,
        Lang::TypeScript,
        Lang::Tsx,
        Lang::C,
        Lang::Cpp,
        Lang::Java,
    ];

    fn of(path: &str) -> Option<Lang> {
        let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
        Some(match ext.as_str() {
            "rs" => Lang::Rust,
            "py" | "pyi" => Lang::Python,
            "go" => Lang::Go,
            "js" | "jsx" | "mjs" | "cjs" => Lang::JavaScript,
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "c" | "h" => Lang::C,
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Lang::Cpp,
            "java" => Lang::Java,
            _ => return None,
        })
    }

    fn language(self) -> Language {
        match self {
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::C => tree_sitter_c::LANGUAGE.into(),
            Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Lang::Java => tree_sitter_java::LANGUAGE.into(),
        }
    }

    fn tags(self) -> String {
        match self {
            // The bundled query misses `Type::f()` calls and type uses: most of Rust's cross-file
            // links.
            Lang::Rust => format!(
                "{}\n{}",
                tree_sitter_rust::TAGS_QUERY,
                "(call_expression function: (scoped_identifier name: (identifier) @name)) \
                 @reference.call\n(type_identifier) @name @reference.type"
            ),
            Lang::Python => tree_sitter_python::TAGS_QUERY.into(),
            Lang::Go => tree_sitter_go::TAGS_QUERY.into(),
            Lang::JavaScript => tree_sitter_javascript::TAGS_QUERY.into(),
            // TypeScript's own tags only add what JavaScript lacks.
            Lang::TypeScript | Lang::Tsx => format!(
                "{}\n{}",
                tree_sitter_javascript::TAGS_QUERY,
                tree_sitter_typescript::TAGS_QUERY
            ),
            Lang::C => tree_sitter_c::TAGS_QUERY.into(),
            Lang::Cpp => tree_sitter_cpp::TAGS_QUERY.into(),
            Lang::Java => tree_sitter_java::TAGS_QUERY.into(),
        }
    }

    /// The compiled tag query, once per language (`None` if the bundled query fails to compile).
    fn query(self) -> Option<&'static Query> {
        static QUERIES: [OnceLock<Option<Query>>; Lang::ALL.len()] =
            [const { OnceLock::new() }; Lang::ALL.len()];
        let i = Lang::ALL.iter().position(|&l| l == self)?;
        QUERIES[i]
            .get_or_init(|| {
                let q = Query::new(&self.language(), &self.tags());
                if let Err(e) = &q {
                    eprintln!("code: {self:?} tags query: {e}");
                }
                q.ok()
            })
            .as_ref()
    }
}

/// A definition in one file.
#[derive(Debug, Clone)]
struct Def {
    name: String,
    kind: &'static str,
    line: u32,
    end_line: u32,
    depth: u32,
    signature: String,
}

#[derive(Debug, Clone, Default)]
struct FileSyms {
    defs: Vec<Def>,
    /// Referenced names with their 0-based lines.
    refs: Vec<(String, u32)>,
}

struct Entry {
    stamp: (u64, Option<SystemTime>),
    syms: Arc<FileSyms>,
}

#[derive(Default)]
struct Workspace {
    files: HashMap<String, Entry>,
    /// The last listing and when it was taken.
    listed: Option<(Instant, Vec<String>)>,
    /// The same with every file, and every folder that holds one (`/` at its end).
    paths: Option<(Instant, Arc<Vec<String>>)>,
}

fn kind_of(capture: &str) -> &'static str {
    match capture.rsplit('.').next().unwrap_or("") {
        "function" => "function",
        "method" => "method",
        "class" => "class",
        "interface" => "interface",
        "module" => "module",
        "macro" => "macro",
        "constant" => "constant",
        "type" => "type",
        _ => "symbol",
    }
}

/// Definitions and references in `src`.
fn parse(lang: Lang, src: &str) -> FileSyms {
    let Some(query) = lang.query() else {
        return FileSyms::default();
    };
    let mut parser = Parser::new();
    if parser.set_language(&lang.language()).is_err() {
        return FileSyms::default();
    }
    let Some(tree) = parser.parse(src, None) else {
        return FileSyms::default();
    };
    let names = query.capture_names();
    let mut out = FileSyms::default();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), src.as_bytes());
    // (start byte, end byte) of each def, for nesting depth.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    while let Some(m) = matches.next() {
        let mut name = None;
        let mut role: Option<(&str, tree_sitter::Node)> = None;
        for c in m.captures() {
            let cap = names[c.index as usize];
            if cap == "name" {
                name = c.node.utf8_text(src.as_bytes()).ok();
            } else if cap.starts_with("definition.") || cap.starts_with("reference.") {
                role = Some((cap, c.node));
            }
        }
        let (Some(name), Some((cap, node))) = (name, role) else {
            continue;
        };
        if name.is_empty() || name.len() > 200 {
            continue;
        }
        let line = node.start_position().row as u32;
        if cap.starts_with("reference.") {
            out.refs.push((name.to_owned(), line));
            continue;
        }
        // Up to the body (most grammars name it `body`), on the first line.
        let end = node
            .child_by_field_name("body")
            .map_or(node.end_byte(), |b| b.start_byte());
        let head = src.get(node.start_byte()..end).unwrap_or("");
        let first = head.lines().next().unwrap_or("").trim();
        let mut signature: String = first.chars().take(SIGNATURE_MAX).collect();
        if signature.ends_with('{') {
            signature = signature.trim_end_matches('{').trim_end().to_owned();
        }
        out.defs.push(Def {
            name: name.to_owned(),
            kind: kind_of(cap),
            line,
            end_line: node.end_position().row as u32,
            depth: nesting(node),
            signature,
        });
        spans.push((node.start_byte(), node.end_byte()));
    }
    // Order by position (a query yields matches by pattern too); the same node captured by two
    // patterns is kept once.
    let mut order: Vec<usize> = (0..out.defs.len()).collect();
    order.sort_by_key(|&i| (spans[i].0, std::cmp::Reverse(spans[i].1)));
    order.dedup_by_key(|i| spans[*i]);
    out.defs = order.into_iter().map(|i| out.defs[i].clone()).collect();
    out
}

/// How many classes, impls, traits, modules or namespaces enclose `node`. The tag queries
/// capture classes but not Rust `impl` blocks, so nesting comes from the tree.
fn nesting(node: tree_sitter::Node) -> u32 {
    const CONTAINERS: [&str; 14] = [
        "impl_item",
        "trait_item",
        "mod_item",
        "class_definition",
        "class_declaration",
        "abstract_class_declaration",
        "class",
        "interface_declaration",
        "class_specifier",
        "struct_specifier",
        "namespace_definition",
        "enum_declaration",
        "internal_module",
        "record_declaration",
    ];
    let mut depth = 0;
    let mut cur = node.parent();
    while let Some(n) = cur {
        if CONTAINERS.contains(&n.kind()) {
            depth += 1;
        }
        cur = n.parent();
    }
    depth
}

/// Workspace files: git's view (tracked plus untracked, ignores applied), or a plain walk.
/// `source`: only those of a language the map knows.
fn list_files(root: &Path, source: bool) -> Vec<String> {
    let max = if source { MAX_FILES } else { MAX_PATHS };
    let keep = |p: &str| !source || Lang::of(p).is_some();
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .args([
            "-c",
            "core.quotepath=false",
            // A program the configuration names to watch files, which may be one in the project.
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "-co",
            "--exclude-standard",
            "-z",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    if let Ok(out) = cmd.output()
        && out.status.success()
    {
        return out
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .filter(|p| keep(p))
            .take(max)
            .collect();
    }
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                const SKIP: [&str; 7] = [
                    "node_modules",
                    "target",
                    "dist",
                    "build",
                    "vendor",
                    "__pycache__",
                    "venv",
                ];
                if !name.starts_with('.')
                    && !SKIP.contains(&name.as_str())
                    && !(source && linked_worktree(&e.path()))
                {
                    stack.push(rel.join(&name));
                }
            } else if ft.is_file() {
                let p = rel.join(&name).to_string_lossy().replace('\\', "/");
                if keep(&p) {
                    out.push(p);
                    if out.len() >= max {
                        return out;
                    }
                }
            }
        }
    }
    out
}

/// A linked git worktree: a copy of a repository, whose `.git` file points into `worktrees/`.
fn linked_worktree(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join(".git")).is_ok_and(|s| {
        s.strip_prefix("gitdir:").is_some_and(|git| {
            let parent = Path::new(git.trim()).parent();
            parent.and_then(Path::file_name) == Some("worktrees".as_ref())
        })
    })
}

fn with_folders(mut files: Vec<String>) -> Vec<String> {
    let mut folders = std::collections::BTreeSet::new();
    for f in &files {
        for (i, _) in f.match_indices('/').collect::<Vec<_>>().into_iter().rev() {
            if !folders.insert(f[..=i].to_owned()) {
                break; // Its parents are there too.
            }
        }
    }
    files.extend(folders);
    files
}

/// Where `query` fits best: at the start of the name, in it, anywhere in the path, or only its
/// letters in that order. Among equals the shortest path.
fn best_paths(paths: &[String], query: &str, limit: usize) -> Vec<String> {
    let query = query.to_lowercase().replace('\\', "/");
    let rank = |p: &str| {
        let p = p.to_lowercase();
        let name = p.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1);
        let mut left = p.chars();
        if p[name..].starts_with(&query) || p.starts_with(&query) {
            Some(0)
        } else if p[name..].contains(&query) {
            Some(1)
        } else if p.contains(&query) {
            Some(2)
        } else {
            query.chars().all(|c| left.any(|l| l == c)).then_some(3)
        }
    };
    let depth = |p: &str| p.trim_end_matches('/').matches('/').count();
    let mut hits: Vec<_> = paths
        .iter()
        .filter_map(|p| {
            Some((
                rank(p)?,
                depth(p) * usize::from(query.is_empty()),
                p.len(),
                p,
            ))
        })
        .collect();
    if hits.len() > limit && limit > 0 {
        hits.select_nth_unstable(limit - 1);
    }
    hits.truncate(limit);
    hits.sort_unstable();
    hits.into_iter().map(|(.., p)| p.clone()).collect()
}

pub struct CodeIndex {
    /// Each workspace with when it was last used.
    #[allow(clippy::type_complexity)]
    spaces: Mutex<HashMap<PathBuf, (Instant, Arc<Mutex<Workspace>>)>>,
}

/// A refreshed snapshot of one workspace.
struct Snapshot(Vec<(String, Arc<FileSyms>)>);

impl CodeIndex {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            spaces: Mutex::default(),
        })
    }

    /// Forget the workspaces nobody has used for `idle`.
    pub fn drop_unused(&self, idle: Duration) {
        lock(&self.spaces).retain(|_, (used, _)| used.elapsed() < idle);
    }

    fn space(&self, root: &Path) -> Arc<Mutex<Workspace>> {
        let mut spaces = lock(&self.spaces);
        let now = Instant::now();
        let (used, ws) = spaces
            .entry(root.to_path_buf())
            .or_insert_with(|| (now, Arc::default()));
        *used = now;
        ws.clone()
    }

    /// The files and folders in `root` whose path fits `query`, best first. Blocking.
    pub fn find_files(&self, root: &Path, query: &str, limit: usize) -> Vec<String> {
        let ws = self.space(root);
        let paths = {
            let mut ws = lock(&ws);
            match &ws.paths {
                Some((at, paths)) if at.elapsed() < LIST_TTL => paths.clone(),
                _ => {
                    let paths = Arc::new(with_folders(list_files(root, false)));
                    ws.paths = Some((Instant::now(), paths.clone()));
                    paths
                }
            }
        };
        best_paths(&paths, query, limit)
    }

    /// Re-list `root`, re-parse what changed, and return every file's symbols. Blocking.
    fn refresh(&self, root: &Path) -> Snapshot {
        let ws = self.space(root);
        let mut ws = lock(&ws);
        let files = match &ws.listed {
            Some((at, files)) if at.elapsed() < LIST_TTL => files.clone(),
            _ => {
                let files = list_files(root, true);
                ws.listed = Some((Instant::now(), files.clone()));
                files
            }
        };
        let stamp = |rel: &str| {
            std::fs::metadata(root.join(rel))
                .ok()
                .filter(|m| m.is_file() && m.len() <= MAX_SIZE)
                .map(|m| (m.len(), m.modified().ok()))
        };
        let mut todo = Vec::new();
        let mut keep = HashMap::with_capacity(files.len());
        for rel in files {
            let Some(st) = stamp(&rel) else { continue };
            match ws.files.remove(&rel) {
                Some(e) if e.stamp == st => {
                    keep.insert(rel, e);
                }
                _ => todo.push((rel, st)),
            }
        }
        // Each thread takes every n-th file.
        let n = std::thread::available_parallelism()
            .map_or(PARSE_THREADS, |n| n.get())
            .min(PARSE_THREADS);
        let parsed: Vec<(String, Entry)> = std::thread::scope(|s| {
            let todo = &todo;
            let handles: Vec<_> = (0..n)
                .map(|k| {
                    s.spawn(move || {
                        todo.iter()
                            .skip(k)
                            .step_by(n)
                            .map(|(rel, st)| {
                                let src = std::fs::read(root.join(rel))
                                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                                    .unwrap_or_default();
                                let syms =
                                    Lang::of(rel).map(|l| parse(l, &src)).unwrap_or_default();
                                (
                                    rel.clone(),
                                    Entry {
                                        stamp: *st,
                                        syms: Arc::new(syms),
                                    },
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });
        keep.extend(parsed);
        ws.files = keep;
        let mut out: Vec<_> = ws
            .files
            .iter()
            .map(|(k, e)| (k.clone(), e.syms.clone()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Snapshot(out)
    }

    /// How often each name is referenced across the workspace.
    fn ref_counts(snap: &Snapshot) -> HashMap<&str, u32> {
        let mut counts: HashMap<&str, u32> = HashMap::new();
        for (_, s) in &snap.0 {
            for (name, _) in &s.refs {
                *counts.entry(name.as_str()).or_default() += 1;
            }
        }
        counts
    }

    fn symbol(path: &str, d: &Def, refs: &HashMap<&str, u32>) -> CodeSymbol {
        CodeSymbol {
            name: d.name.clone(),
            kind: d.kind.to_owned(),
            path: path.to_owned(),
            line: d.line,
            end_line: d.end_line,
            depth: d.depth,
            signature: d.signature.clone(),
            refs: refs.get(d.name.as_str()).copied().unwrap_or(0),
        }
    }

    /// The definitions in one file, in order.
    pub fn outline(&self, root: &Path, rel: &str) -> Result<Vec<CodeSymbol>, String> {
        let abs = crate::files::resolve(root, rel).map_err(|e| format!("{e:#}"))?;
        let lang = Lang::of(rel).ok_or_else(|| format!("no outline for {rel}"))?;
        let src = std::fs::read(&abs).map_err(|e| format!("{rel}: {e}"))?;
        let syms = parse(lang, &String::from_utf8_lossy(&src));
        // Reference counts need the workspace; an outline of an unindexed file still works.
        let snap = self.refresh(root);
        let refs = Self::ref_counts(&snap);
        let rel = rel.replace('\\', "/");
        Ok(syms
            .defs
            .iter()
            .map(|d| Self::symbol(&rel, d, &refs))
            .collect())
    }

    /// Definitions whose name matches `query`: exact, prefix, substring, then subsequence
    /// (case-insensitive), more-referenced first within each.
    pub fn search(&self, root: &Path, query: &str, limit: usize) -> Vec<CodeSymbol> {
        let snap = self.refresh(root);
        let refs = Self::ref_counts(&snap);
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let score = |name: &str| -> Option<u8> {
            let n = name.to_lowercase();
            if n == q {
                Some(0)
            } else if n.starts_with(&q) {
                Some(1)
            } else if n.contains(&q) {
                Some(2)
            } else {
                let mut it = n.chars();
                q.chars().all(|c| it.any(|x| x == c)).then_some(3)
            }
        };
        let mut hits: Vec<(u8, CodeSymbol)> = snap
            .0
            .iter()
            .flat_map(|(p, s)| s.defs.iter().map(move |d| (p, d)))
            .filter_map(|(p, d)| score(&d.name).map(|sc| (sc, Self::symbol(p, d, &refs))))
            .collect();
        hits.sort_by(|a, b| {
            (a.0, std::cmp::Reverse(a.1.refs), a.1.path.len()).cmp(&(
                b.0,
                std::cmp::Reverse(b.1.refs),
                b.1.path.len(),
            ))
        });
        hits.into_iter().take(limit).map(|(_, s)| s).collect()
    }

    /// Lines that reference `name` (by name: no types, so same-named symbols mix), as
    /// `(path, 0-based line, line text)`.
    pub fn references(&self, root: &Path, name: &str, limit: usize) -> Vec<(String, u32, String)> {
        let snap = self.refresh(root);
        let mut out = Vec::new();
        for (path, s) in &snap.0 {
            let lines: Vec<u32> = s
                .refs
                .iter()
                .filter(|(n, _)| n == name)
                .map(|(_, l)| *l)
                .collect();
            if lines.is_empty() {
                continue;
            }
            let text = std::fs::read_to_string(root.join(path)).unwrap_or_default();
            let all: Vec<&str> = text.lines().collect();
            for l in lines {
                out.push((
                    path.clone(),
                    l,
                    all.get(l as usize).unwrap_or(&"").trim().to_owned(),
                ));
                if out.len() >= limit {
                    return out;
                }
            }
        }
        out
    }

    /// `map` of the folder `dir` in `root` alone: nothing else is indexed. Paths, `focus` too,
    /// stay relative to `root`.
    pub fn map_under(
        &self,
        root: &Path,
        dir: &str,
        focus: &[String],
    ) -> Result<Vec<CodeFile>, String> {
        let resolve = |rel| crate::files::resolve(root, rel).map_err(|e| format!("{e:#}"));
        let (top, sub) = (resolve("")?, resolve(dir.trim_end_matches(['/', '\\']))?);
        let prefix: String = sub
            .strip_prefix(&top)
            .map_err(|e| e.to_string())?
            .components()
            .map(|c| format!("{}/", c.as_os_str().to_string_lossy()))
            .collect();
        let focus: Vec<String> = focus
            .iter()
            .filter_map(|f| f.strip_prefix(&prefix).map(str::to_owned))
            .collect();
        let mut files = self.map(&sub, &focus);
        for f in &mut files {
            f.path.insert_str(0, &prefix);
            for s in &mut f.symbols {
                s.path.insert_str(0, &prefix);
            }
        }
        Ok(files)
    }

    /// Every indexed file ranked by importance (PageRank over cross-file references), with its
    /// top-level definitions. `focus` files (and what they reference) rank higher.
    pub fn map(&self, root: &Path, focus: &[String]) -> Vec<CodeFile> {
        let snap = self.refresh(root);
        let refs = Self::ref_counts(&snap);
        let n = snap.0.len();
        if n == 0 {
            return Vec::new();
        }
        let index: HashMap<&str, usize> = snap
            .0
            .iter()
            .enumerate()
            .map(|(i, (p, _))| (p.as_str(), i))
            .collect();
        let mut definers: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, (_, s)) in snap.0.iter().enumerate() {
            for d in &s.defs {
                let v = definers.entry(d.name.as_str()).or_default();
                if v.last() != Some(&i) {
                    v.push(i);
                }
            }
        }
        // Edges: referencing file -> defining file, weighted by sqrt(uses) / definers.
        let mut edges: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
        for (i, (_, s)) in snap.0.iter().enumerate() {
            let mut uses: HashMap<&str, u32> = HashMap::new();
            for (name, _) in &s.refs {
                *uses.entry(name.as_str()).or_default() += 1;
            }
            for (name, k) in uses {
                // Very common names (new, get, len) say little about structure.
                let Some(ds) = definers.get(name).filter(|d| d.len() <= 8) else {
                    continue;
                };
                for &d in ds {
                    if d != i {
                        edges[i].push((d, (k as f64).sqrt() / ds.len() as f64));
                    }
                }
            }
        }
        let mut base = vec![1.0 / n as f64; n];
        let focused: Vec<usize> = focus
            .iter()
            .filter_map(|f| index.get(f.as_str()).copied())
            .collect();
        if !focused.is_empty() {
            base = vec![0.0; n];
            for &f in &focused {
                base[f] = 1.0 / focused.len() as f64;
            }
        }
        let mut rank = base.clone();
        for _ in 0..30 {
            let mut next: Vec<f64> = base.iter().map(|b| 0.15 * b).collect();
            let mut dangling = 0.0;
            for i in 0..n {
                let total: f64 = edges[i].iter().map(|e| e.1).sum();
                if total == 0.0 {
                    dangling += rank[i];
                    continue;
                }
                for &(d, w) in &edges[i] {
                    next[d] += 0.85 * rank[i] * w / total;
                }
            }
            for (x, b) in next.iter_mut().zip(&base) {
                *x += 0.85 * dangling * b;
            }
            rank = next;
        }
        let top = rank.iter().copied().fold(0.0_f64, f64::max).max(1e-12);
        let mut files: Vec<CodeFile> = snap
            .0
            .iter()
            .enumerate()
            .map(|(i, (p, s))| CodeFile {
                path: p.clone(),
                rank: (rank[i] / top) as f32,
                defs: s.defs.len() as u32,
                symbols: s
                    .defs
                    .iter()
                    .filter(|d| d.depth <= 1)
                    .map(|d| Self::symbol(p, d, &refs))
                    .collect(),
            })
            .collect();
        files.sort_by(|a, b| b.rank.total_cmp(&a.rank).then(a.path.cmp(&b.path)));
        files
    }
}

/// Leave only the best files their symbols, `left` in all. `defs` still counts the others', and
/// `CodeOutline` has them.
pub fn trim_map(files: &mut [CodeFile], mut left: usize) {
    for f in files {
        match left.checked_sub(f.symbols.len()) {
            Some(rest) => left = rest,
            None => {
                left = 0;
                f.symbols = Vec::new();
            }
        }
    }
}

/// The map as compact text for an agent: files by rank, each with its definitions' signatures
/// (nested ones indented), cut at `max_chars`.
pub fn map_text(files: &[CodeFile], max_chars: usize) -> String {
    let mut out = String::new();
    let mut shown = 0;
    for f in files {
        let mut block = format!("{}:\n", f.path);
        for s in &f.symbols {
            let indent = "  ".repeat(s.depth as usize + 1);
            block.push_str(&format!("{indent}{}  [{}]\n", s.signature, s.line + 1));
        }
        if out.len() + block.len() > max_chars {
            if shown == 0 {
                out.push_str(&block.chars().take(max_chars).collect::<String>());
                shown += 1;
            }
            break;
        }
        out.push_str(&block);
        shown += 1;
    }
    if shown < files.len() {
        out.push_str(&format!(
            "… {} more files (raise max_chars, or pass a path)\n",
            files.len() - shown
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_tags_query_compiles() {
        for l in Lang::ALL {
            assert!(l.query().is_some(), "{l:?}");
        }
    }

    #[test]
    fn rust_defs_nest_and_refs_are_found() {
        let src = "struct Point { x: i32 }\nimpl Point {\n    fn len(&self) -> i32 {\n        helper(self.x)\n    }\n}\nfn helper(v: i32) -> i32 { v }\n";
        let s = parse(Lang::Rust, src);
        let defs: Vec<_> = s
            .defs
            .iter()
            .map(|d| (d.name.as_str(), d.kind, d.line, d.depth))
            .collect();
        assert!(defs.contains(&("Point", "class", 0, 0)), "{defs:?}");
        assert!(defs.contains(&("len", "method", 2, 1)), "{defs:?}");
        assert!(defs.contains(&("helper", "function", 6, 0)), "{defs:?}");
        assert!(
            s.refs.iter().any(|(n, l)| n == "helper" && *l == 3),
            "{:?}",
            s.refs
        );
        let len = s.defs.iter().find(|d| d.name == "len").unwrap();
        assert_eq!(len.signature, "fn len(&self) -> i32");
    }

    #[test]
    fn a_map_is_cut_to_size_and_its_index_forgotten() {
        let root = crate::temp::temp_dir("code");
        for name in ["a", "b", "c"] {
            let src = format!("fn {name}1() {{}}\nfn {name}2() {{}}\n");
            std::fs::write(root.join(format!("{name}.rs")), src).unwrap();
        }
        let idx = CodeIndex::new();
        let mut files = idx.map(&root, &[]);
        trim_map(&mut files, 3);
        let sizes: Vec<_> = files.iter().map(|f| (f.defs, f.symbols.len())).collect();
        assert_eq!(sizes, [(2, 2), (2, 0), (2, 0)]);
        idx.drop_unused(IDLE);
        assert_eq!(lock(&idx.spaces).len(), 1);
        idx.drop_unused(Duration::ZERO);
        assert!(lock(&idx.spaces).is_empty());
    }

    #[test]
    fn linked_worktrees_are_skipped_unless_asked_for() {
        let root = crate::temp::temp_dir("code-worktree");
        for (dir, git) in [("wt", "worktrees"), ("sub", "modules")] {
            std::fs::create_dir(root.join(dir)).unwrap();
            let link = format!("gitdir: /repo/.git/{git}/{dir}\n");
            std::fs::write(root.join(dir).join(".git"), link).unwrap();
            std::fs::write(root.join(dir).join("a.rs"), "fn a() {}\n").unwrap();
        }
        assert_eq!(list_files(&root, true), ["sub/a.rs"]);
        assert_eq!(list_files(&root.join("wt"), true), ["a.rs"]);
        let idx = CodeIndex::new();
        let files = idx.map_under(&root, "wt/", &[]).unwrap();
        assert_eq!(files[0].path, "wt/a.rs");
        assert_eq!(files[0].symbols[0].path, "wt/a.rs");
        assert!(idx.map_under(&root, "..", &[]).is_err());
    }

    #[test]
    fn files_are_found_by_name_path_or_letters() {
        let files = [
            "README.md",
            "src/main.rs",
            "src/ui/main_menu.rs",
            "docs/domain.md",
        ];
        let paths = with_folders(files.map(str::to_owned).to_vec());
        let find = |q| best_paths(&paths, q, 3);
        assert_eq!(
            find("main"),
            ["src/main.rs", "src/ui/main_menu.rs", "docs/domain.md"]
        );
        assert_eq!(find("SRC/"), ["src/", "src/ui/", "src/main.rs"]);
        assert_eq!(find("ui/ma"), ["src/ui/main_menu.rs"]);
        assert_eq!(find("srmn"), ["src/main.rs", "src/ui/main_menu.rs"]);
        assert_eq!(find(""), ["src/", "docs/", "README.md"]);
        assert!(find("nothing").is_empty());
    }

    #[test]
    fn typescript_and_python_parse() {
        let ts = parse(
            Lang::TypeScript,
            "interface Shape { area(): number }\nexport function total(s: Shape[]) { return s.length }\n",
        );
        assert!(ts.defs.iter().any(|d| d.name == "Shape"), "{:?}", ts.defs);
        assert!(ts.defs.iter().any(|d| d.name == "total"), "{:?}", ts.defs);
        let py = parse(Lang::Python, "class A:\n    def run(self):\n        go()\n");
        assert!(
            py.defs.iter().any(|d| d.name == "run" && d.depth == 1),
            "{:?}",
            py.defs
        );
        assert!(py.refs.iter().any(|(n, _)| n == "go"));
    }
}

/// `cargo test -p bunshn-server --lib map_of_this_repo -- --ignored --nocapture`: time and print
/// the map of Bunshn itself.
#[cfg(test)]
#[test]
#[ignore = "prints"]
fn map_of_this_repo() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let idx = CodeIndex::new();
    let t = std::time::Instant::now();
    let files = idx.map(&root, &[]);
    let cold = t.elapsed();
    let t = std::time::Instant::now();
    idx.map(&root, &[]);
    let warm = t.elapsed();
    let defs: u32 = files.iter().map(|f| f.defs).sum();
    eprintln!(
        "{} files, {defs} defs, cold {cold:?}, warm {warm:?}",
        files.len()
    );
    eprintln!("{}", map_text(&files, 2500));
}
