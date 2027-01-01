//! What the agent did, to look into: the files it changed, and a step with what went in and came
//! back.

use bunshn_client::words::{Permit, TextKind, fmt_secs, permit, shorten, visible};
use bunshn_protocol::{DiffLineKind, FileDiff, FileStatus};

use crate::log::{Place, Step};

/// Characters in a line: a longer one is cut in a diff, and goes on in the next in a step, so that
/// none is slow to draw.
const MOST: usize = 2000;
/// The server keeps this much of what a step gave back (`OUTPUT_EXCERPT_MAX`).
const KEPT: usize = 4096;

/// A file that a turn or a thread changed.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct FileChange {
    /// Tells the files apart.
    pub path: String,
    /// What a commit of it names: also where a renamed file was, or that would stay.
    pub paths: Vec<String>,
    pub name: String,
    /// The folder it is in, "" for the top one; for a renamed file, where it was.
    pub about: String,
    pub change: Change,
    pub additions: u32,
    pub deletions: u32,
    pub rows: Vec<DiffRow>,
    /// Why `rows` are not all of it, "" if they are.
    pub note: String,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct DiffRow {
    pub kind: DiffKind,
    /// In the new file; in the old one for a line that went out.
    pub number: Option<u32>,
    pub text: String,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum DiffKind {
    /// Lines are left out here; the text says what the next ones are in, if git knows.
    Gap,
    Same,
    Add,
    Del,
}

impl FileChange {
    /// `folders`: the project's other folders. A file in one of them begins with its name.
    pub fn new(f: FileDiff, folders: &[String]) -> Self {
        let short = |path: &str| {
            let its = |folder: &String| {
                let rest = path.strip_prefix(&**folder)?.strip_prefix('/')?;
                let name = folder.trim_end_matches('/').rsplit('/').next()?;
                Some(format!("{name}/{rest}"))
            };
            folders.iter().find_map(its).unwrap_or(path.to_owned())
        };
        let shown = short(&f.path);
        let (dir, name) = shown.rsplit_once('/').unwrap_or(("", &shown));
        let about = match &f.old_path {
            Some(old) if f.status == FileStatus::Renamed => format!("was {}", short(old)),
            _ => dir.to_owned(),
        };
        let note = match (f.binary, f.truncated) {
            (true, _) => "Binary file",
            (_, true) => "The rest is too long to show here",
            _ if f.hunks.is_empty() => "No lines changed",
            _ => "",
        };
        let mut rows = Vec::new();
        for h in &f.hunks {
            // `@@ -1,2 +1,3 @@ fn main()`: the numbers stand beside the lines.
            let what = h.header.splitn(3, "@@").nth(2).unwrap_or_default().trim();
            if !rows.is_empty() || h.new_start > 1 {
                rows.push(DiffRow {
                    kind: DiffKind::Gap,
                    number: None,
                    text: cut(what),
                });
            }
            rows.extend(h.lines.iter().map(|l| DiffRow {
                kind: match l.kind {
                    DiffLineKind::Context => DiffKind::Same,
                    DiffLineKind::Add => DiffKind::Add,
                    DiffLineKind::Del => DiffKind::Del,
                },
                number: l.new_line.or(l.old_line),
                text: cut(&l.text),
            }));
        }
        FileChange {
            name: name.to_owned(),
            about,
            change: match f.status {
                FileStatus::Added => Change::Added,
                FileStatus::Modified => Change::Modified,
                FileStatus::Deleted => Change::Deleted,
                FileStatus::Renamed => Change::Renamed,
            },
            additions: f.additions,
            deletions: f.deletions,
            rows,
            note: note.to_owned(),
            paths: [&f.path].into_iter().chain(&f.old_path).cloned().collect(),
            path: f.path,
        }
    }
}

/// A line as it is drawn.
fn cut(line: &str) -> String {
    let end = line.char_indices().nth(MOST).map(|(i, _)| i);
    let mut out = visible(&line[..end.unwrap_or(line.len())]).replace('\t', "    ");
    if end.is_some() {
        out.push('\u{2026}');
    }
    out
}

/// A step, opened.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct StepView {
    /// "Ran".
    pub verb: String,
    /// "" when `input` says it.
    pub target: String,
    /// "2m 5s", "" if it was quick or is not known.
    pub took: String,
    pub failed: bool,
    pub running: bool,
    pub input: Vec<StepLine>,
    pub output: Vec<StepLine>,
    /// The server kept only the start of the output.
    pub cut: bool,
    /// Only the computer has what came back, and long inputs. They are here in a moment if it is
    /// connected.
    pub away: bool,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct StepLine {
    pub kind: StepKind,
    pub text: String,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum StepKind {
    /// Says what the lines below it are.
    Name,
    Prose,
    Code,
    Add,
    Del,
}

impl StepView {
    pub fn new(s: &Step, at: &Place) -> Self {
        let root = at.root();
        let permit = permit(&s.name, &s.summary, &s.input, &|id| at.label(id));
        // A command and the files of an edit stand in the input.
        let said = |t: &bunshn_client::words::Text| {
            t.kind == TextKind::File || t.lines.first().is_some_and(|(mark, _)| *mark == '$')
        };
        let said = permit.texts.iter().any(said);
        let mut output = Vec::new();
        for line in shorten(&s.output, root).trim_end().lines() {
            add(&mut output, StepKind::Code, &visible(line));
        }
        let secs = s.finished_at.map_or(0, |end| (end - s.started_at) / 1000);
        StepView {
            verb: s.verb().to_owned(),
            input: input(&permit, &s.words.target, root),
            target: if said {
                String::new()
            } else {
                s.words.target.clone()
            },
            took: if s.started_at > 0 && secs > 0 {
                fmt_secs(secs)
            } else {
                String::new()
            },
            failed: s.ok == Some(false),
            running: s.ok.is_none(),
            output,
            cut: s.output.len() > KEPT && s.output.ends_with('\u{2026}'),
            away: false,
        }
    }
}

fn add(out: &mut Vec<StepLine>, kind: StepKind, text: &str) {
    let mut rest = text;
    while let Some((end, _)) = rest.char_indices().nth(MOST) {
        let text = rest[..end].to_owned();
        out.push(StepLine { text, kind });
        rest = &rest[end..];
    }
    let text = rest.to_owned();
    out.push(StepLine { text, kind });
}

/// What went into a step, but for its `target` alone. Its paths are shortened, its command is not:
/// as on the desktop (`Ask::step` in `cards.rs`).
fn input(p: &Permit, target: &str, root: &str) -> Vec<StepLine> {
    let mut out = Vec::new();
    let folder = p.cwd.iter().map(|d| ("folder", d));
    let short = p.short.iter().map(|(name, value)| (&**name, value));
    for (name, value) in folder.chain(short) {
        let value = shorten(value, root);
        if value != "." && value != target {
            add(&mut out, StepKind::Prose, &format!("{name}: {value}"));
        }
    }
    for t in &p.texts {
        let file = t.kind == TextKind::File;
        if file {
            add(&mut out, StepKind::Name, &shorten(&t.name, root));
        } else if !t.name.is_empty() {
            add(&mut out, StepKind::Name, &t.name);
        }
        let marked = file || t.lines.iter().any(|(mark, _)| *mark != ' ');
        for (mark, line) in &t.lines {
            let kind = match mark {
                '+' => StepKind::Add,
                '-' => StepKind::Del,
                _ if t.kind == TextKind::Prose => StepKind::Prose,
                _ => StepKind::Code,
            };
            match marked {
                true => add(&mut out, kind, &format!("{mark} {line}")),
                false => add(&mut out, kind, line),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::{project, thread, tid};
    use bunshn_protocol::{DiffLine, Hunk};
    use serde_json::{Value, json};

    fn file(path: &str, header: &str, new_start: u32) -> FileDiff {
        let line = |kind, old_line, new_line, text: &str| DiffLine {
            kind,
            old_line,
            new_line,
            text: text.into(),
        };
        FileDiff {
            path: path.into(),
            old_path: None,
            status: FileStatus::Modified,
            additions: 1,
            deletions: 1,
            binary: false,
            truncated: false,
            hunks: vec![Hunk {
                header: header.into(),
                old_start: new_start,
                new_start,
                lines: vec![
                    line(DiffLineKind::Context, Some(7), Some(8), "a"),
                    line(DiffLineKind::Del, Some(8), None, "\tb"),
                    line(DiffLineKind::Add, None, Some(9), &"é".repeat(3000)),
                ],
            }],
        }
    }

    #[test]
    fn a_changed_file_reads_line_by_line() {
        let f = FileChange::new(file("src/a.rs", "@@ -7,2 +8,2 @@ fn a() {", 8), &[]);
        assert_eq!((&*f.name, &*f.about, &*f.note), ("a.rs", "src", ""));
        let row = |r: &DiffRow| (r.kind, r.number, r.text.chars().take(5).collect::<String>());
        let rows: Vec<_> = f.rows.iter().map(row).collect();
        let want = [
            (DiffKind::Gap, None, "fn a("),
            (DiffKind::Same, Some(8), "a"),
            (DiffKind::Del, Some(8), "    b"),
            (DiffKind::Add, Some(9), "ééééé"),
        ];
        assert_eq!(rows, want.map(|(k, n, t)| (k, n, t.to_owned())));
        assert_eq!(f.rows[3].text.chars().count(), MOST + 1);
        // Nothing is left out before the first line.
        let top = FileChange::new(file("a.rs", "@@ -1 +1 @@", 1), &[]);
        assert_eq!((&*top.about, top.rows.len()), ("", 3));
    }

    #[test]
    fn a_file_says_where_it_was_and_what_is_missing() {
        let mut f = file("/work/site/css/new.css", "@@ -1 +1 @@", 1);
        f.old_path = Some("/work/site/old.css".into());
        f.status = FileStatus::Renamed;
        f.truncated = true;
        let folders = ["/work/site".to_owned()];
        let shown = FileChange::new(f.clone(), &folders);
        assert_eq!(
            (&*shown.name, &*shown.about),
            ("new.css", "was site/old.css")
        );
        assert_eq!(
            shown.paths,
            ["/work/site/css/new.css", "/work/site/old.css"]
        );
        assert!(!shown.note.is_empty());
        f.binary = true;
        f.old_path = None;
        f.status = FileStatus::Added;
        let shown = FileChange::new(f, &folders);
        assert_eq!((&*shown.about, &*shown.note), ("site/css", "Binary file"));
    }

    fn view(tool: &str, summary: &str, input: Value, result: Option<(bool, &str)>) -> StepView {
        let at = Place {
            id: &tid("t"),
            projects: &[project("p", "shop")],
            threads: &[thread("t", "p", 0)],
        };
        let mut s = Step::new("c", tool, summary, &input.to_string(), 1_000, &at);
        if let Some((ok, output)) = result {
            s.finish(ok, output, 66_000, &at);
        }
        StepView::new(&s, &at)
    }

    fn texts(lines: &[StepLine]) -> Vec<&str> {
        lines.iter().map(|l| &*l.text).collect()
    }

    #[test]
    fn a_step_shows_what_went_in_and_came_back() {
        let input = json!({"command": "make\nmake test", "description": "Build"});
        let v = view(
            "Bash",
            "make",
            input,
            Some((false, "/shop/a.rs:1\n\nbad\n")),
        );
        assert_eq!((&*v.target, &*v.took, v.failed), ("", "1m 5s", true));
        let want = ["description: Build", "$ make", "  make test"];
        assert_eq!(texts(&v.input), want);
        assert_eq!(texts(&v.output), ["a.rs:1", "", "bad"]);
        assert!(!v.cut);

        let input = json!({"file_path": "/shop/src/a.rs", "old_string": "a", "new_string": "b"});
        let v = view("Edit", "/shop/src/a.rs", input, None);
        assert!(v.running && v.output.is_empty());
        let kinds: Vec<_> = v.input.iter().map(|l| (l.kind, &*l.text)).collect();
        let want = [
            (StepKind::Name, "src/a.rs"),
            (StepKind::Del, "- a"),
            (StepKind::Add, "+ b"),
        ];
        assert_eq!(kinds, want);

        // The path is in the title.
        let long = "x".repeat(KEPT) + "\u{2026}";
        let input = json!({"file_path": "/shop/src/a.rs"});
        let v = view("Read", "/shop/src/a.rs", input, Some((true, &long)));
        assert_eq!((&*v.target, v.input.len(), v.cut), ("src/a.rs", 0, true));
        assert_eq!(v.output.len(), 3);
    }
}
