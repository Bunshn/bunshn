//! What the page Skills shows of a `SkillList`: its groups, the search, and who is missing.

use bunshn_protocol::{NOT_INSTALLED, Provider, SkillFrom, SkillInfo, SkillList};

use crate::choices::harness_name;

/// A group of the page, in the order it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Shared,
    Project,
    You,
    Plugins,
    Unknown,
    /// What is built into a harness shows only in a search.
    BuiltIn,
}

impl Part {
    pub const ALL: [Part; 6] = [
        Self::Shared,
        Self::Project,
        Self::You,
        Self::Plugins,
        Self::Unknown,
        Self::BuiltIn,
    ];

    pub fn title(self, project: &str) -> String {
        match self {
            Self::Shared => "Shared by Bunshn".into(),
            Self::Project => format!("In {project}"),
            Self::You => "Yours".into(),
            Self::Plugins => "From plugins".into(),
            Self::Unknown => "Origin not known".into(),
            Self::BuiltIn => "Built in".into(),
        }
    }
}

fn part(from: &SkillFrom) -> Part {
    match from {
        SkillFrom::Shared => Part::Shared,
        SkillFrom::Project => Part::Project,
        SkillFrom::You => Part::You,
        SkillFrom::Plugin(_) => Part::Plugins,
        SkillFrom::Unknown => Part::Unknown,
        SkillFrom::BuiltIn => Part::BuiltIn,
    }
}

/// What was typed, without the sigil a prompt has.
pub fn query(find: &str) -> String {
    find.trim().trim_start_matches(['/', '$']).to_lowercase()
}

/// The line under a name; a plugin's skill names the plugin first.
pub fn line(s: &SkillInfo) -> Option<String> {
    match (&s.from, &s.about) {
        (SkillFrom::Plugin(p), Some(about)) => Some(format!("{p} · {about}")),
        (SkillFrom::Plugin(p), None) => Some(p.clone()),
        (_, about) => about.clone(),
    }
}

/// The groups that have something for `find`. Every word of it is in the name or the line.
pub fn groups<'a>(list: &'a SkillList, find: &str) -> Vec<(Part, Vec<&'a SkillInfo>)> {
    let find = query(find);
    let found = |s: &&SkillInfo| {
        let text = format!("{}\n{}", s.name, line(s).unwrap_or_default()).to_lowercase();
        find.split_whitespace().all(|w| text.contains(w))
    };
    let of = |p: Part| {
        let its = list.skills.iter().filter(|s| part(&s.from) == p);
        its.filter(found).collect::<Vec<_>>()
    };
    Part::ALL
        .into_iter()
        .filter(|p| *p != Part::BuiltIn || !find.is_empty())
        .map(|p| (p, of(p)))
        .filter(|(_, its)| !its.is_empty())
        .collect()
}

/// The harnesses that answered: those that get an icon.
pub fn answered(list: &SkillList) -> Vec<Provider> {
    let its = list
        .asked
        .iter()
        .filter(|a| !a.waiting && a.failed.is_none());
    its.map(|a| a.provider).collect()
}

pub fn waiting(list: &SkillList) -> Vec<Provider> {
    let its = list.asked.iter().filter(|a| a.waiting);
    its.map(|a| a.provider).collect()
}

/// Who was asked without the project's own files.
pub fn held(list: &SkillList) -> Vec<Provider> {
    let its = list.asked.iter().filter(|a| a.closed);
    its.map(|a| a.provider).collect()
}

/// What to say when a search, or all of it, finds nothing.
pub fn nothing(list: &SkillList, find: &str, project: &str) -> String {
    let who: Vec<_> = answered(list).into_iter().map(harness_name).collect();
    let find = query(find);
    match (who.is_empty(), find.is_empty()) {
        (true, _) => format!("No harness answered for {project}."),
        (false, true) => "No skills".into(),
        (false, false) => format!(
            "No skill \"{find}\". Looked in {} for {project}.",
            who.join(", ")
        ),
    }
}

/// Who did not answer. `all`: also those that are not on that computer, so that "no" is never a
/// guess.
pub fn silent(list: &SkillList, all: bool) -> Vec<String> {
    let its = list.asked.iter().filter_map(|a| {
        let why = a.failed.as_deref().filter(|w| all || *w != NOT_INSTALLED)?;
        Some(format!(
            "{} did not answer: {why}",
            harness_name(a.provider)
        ))
    });
    its.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::SkillsAsked;

    fn skill(name: &str, from: SkillFrom, about: &str) -> SkillInfo {
        SkillInfo {
            name: name.into(),
            about: Some(about.into()),
            from,
            path: None,
            uses: Vec::new(),
        }
    }

    fn names(list: &SkillList, find: &str) -> Vec<(Part, Vec<String>)> {
        let of = |its: Vec<&SkillInfo>| its.iter().map(|s| s.name.clone()).collect();
        let groups = groups(list, find).into_iter();
        groups.map(|(p, its)| (p, of(its))).collect()
    }

    #[test]
    fn groups_in_their_order_and_built_in_ones_only_in_a_search() {
        let list = SkillList {
            skills: vec![
                skill("docs", SkillFrom::BuiltIn, "Write documents"),
                skill("mine", SkillFrom::You, "Export a scene"),
                skill(
                    "review",
                    SkillFrom::Plugin("ponytail".into()),
                    "Is it right?",
                ),
                skill("ship", SkillFrom::Project, "Release this"),
            ],
            asked: Vec::new(),
        };
        let one = |p, n: &str| (p, vec![n.to_owned()]);
        assert_eq!(
            names(&list, " "),
            [
                one(Part::Project, "ship"),
                one(Part::You, "mine"),
                one(Part::Plugins, "review"),
            ]
        );
        assert_eq!(names(&list, "$Docs"), [one(Part::BuiltIn, "docs")]);
        assert_eq!(names(&list, "scene export"), [one(Part::You, "mine")]);
        assert_eq!(names(&list, "ponytail"), [one(Part::Plugins, "review")]);
        assert!(names(&list, "unslop").is_empty());
    }

    #[test]
    fn who_is_missing() {
        let asked = |provider, failed: Option<&str>, waiting| SkillsAsked {
            provider,
            failed: failed.map(Into::into),
            waiting,
            closed: provider == Provider::ClaudeCode,
        };
        let list = SkillList {
            skills: Vec::new(),
            asked: vec![
                asked(Provider::ClaudeCode, None, false),
                asked(Provider::Codex, Some("it took too long"), false),
                asked(Provider::Grok, None, true),
                asked(Provider::Antigravity, Some(NOT_INSTALLED), false),
            ],
        };
        assert_eq!(answered(&list), [Provider::ClaudeCode]);
        assert_eq!(waiting(&list), [Provider::Grok]);
        assert_eq!(
            silent(&list, false),
            ["Codex did not answer: it took too long"]
        );
        assert_eq!(silent(&list, true).len(), 2);
        assert_eq!(held(&list), [Provider::ClaudeCode]);
        assert_eq!(
            nothing(&list, "x", "app"),
            "No skill \"x\". Looked in Claude Code for app."
        );
        let none = SkillList {
            skills: Vec::new(),
            asked: vec![asked(Provider::Codex, Some("it took too long"), false)],
        };
        assert_eq!(nothing(&none, "x", "app"), "No harness answered for app.");
        assert_eq!(nothing(&none, "", "app"), "No harness answered for app.");
    }
}
