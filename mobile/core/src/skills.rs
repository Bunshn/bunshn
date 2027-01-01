//! The page Skills: what the harnesses of the computer have for a project, to read and search.
//! Groups, search and who is missing are `bunshn_client::skills`, as on the desktop.

use bunshn_client::choices::{harness_key, harness_name};
use bunshn_client::skills as page;
use bunshn_protocol::{ProjectId, Request, Response, SkillInfo, SkillList, SkillState};

use crate::{Core, CoreError, failed, lock};

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct SkillPage {
    pub groups: Vec<SkillGroup>,
    /// Said under the groups: nothing was found, and who did not answer.
    pub notes: Vec<String>,
    /// "Asking Grok Build" while harnesses have yet to answer, else "".
    pub asking: String,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct SkillGroup {
    pub title: String,
    pub rows: Vec<SkillRow>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct SkillRow {
    pub name: String,
    /// The line under the name, or "".
    pub line: String,
    /// It waits for a yes, which only the computer can give: `line` says so.
    pub waits: bool,
    /// One for each harness that answered, none while it waits.
    pub uses: Vec<SkillIcon>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct SkillIcon {
    /// "claude", for the harness's mark.
    pub harness: String,
    pub can: bool,
    /// "Codex has it switched off".
    pub says: String,
}

const WAITS: &str = "Look at it on the computer first";

fn shown(list: &SkillList, project: &str, find: &str) -> SkillPage {
    let answered = page::answered(list);
    let row = |s: &SkillInfo| {
        let waits = s.uses.iter().any(|u| u.state == SkillState::Waits);
        let icons = answered.iter().filter(|_| !waits).map(|&p| {
            let state = s.uses.iter().find(|u| u.provider == p).map(|u| u.state);
            let says = match state {
                Some(SkillState::On) => "can use it",
                Some(SkillState::Off) => "has it switched off",
                Some(SkillState::Waits) => "waits for your yes",
                None => "does not have it",
            };
            SkillIcon {
                harness: harness_key(p).to_owned(),
                can: state == Some(SkillState::On),
                says: format!("{} {says}", harness_name(p)),
            }
        });
        SkillRow {
            name: s.name.clone(),
            line: if waits {
                WAITS.to_owned()
            } else {
                page::line(s).unwrap_or_default()
            },
            waits,
            uses: icons.collect(),
        }
    };
    let groups = page::groups(list, find).into_iter();
    let groups: Vec<_> = groups
        .map(|(part, skills)| SkillGroup {
            title: part.title(project),
            rows: skills.into_iter().map(row).collect(),
        })
        .collect();
    let waiting: Vec<_> = page::waiting(list).into_iter().map(harness_name).collect();
    let none = groups.is_empty() && waiting.is_empty();
    let nothing = none.then(|| match page::query(find) {
        typed if typed.is_empty() => "No skills".to_owned(),
        typed => {
            let who: Vec<_> = answered.iter().map(|&p| harness_name(p)).collect();
            let who = who.join(", ");
            format!("No skill \"{typed}\". Looked in {who} for {project}.")
        }
    });
    // Who is not installed matters only to a "no".
    let silent = page::silent(list, none);
    SkillPage {
        groups,
        notes: nothing.into_iter().chain(silent).collect(),
        asking: match waiting.is_empty() {
            true => String::new(),
            false => format!("Asking {}", waiting.join(", ")),
        },
    }
}

#[uniffi::export]
impl Core {
    /// Ask for the project's skills and keep them for `skills_page`. True while harnesses have
    /// yet to answer: ask again then. The computer holds that answer back a moment.
    pub async fn ask_skills(&self, project: String) -> Result<bool, CoreError> {
        // An older server ends the connection on a request it does not know.
        let announced = {
            let me = lock(&self.inner);
            me.lists_skills == Some(me.conn)
        };
        if !announced {
            return Err(failed("Update Bunshn on your computer to see skills"));
        }
        let project_id = ProjectId(project);
        let req = Request::ListSkills {
            project_id: project_id.clone(),
            again: false,
        };
        let Response::Skills(list) = self.ask(req).await? else {
            return Err(failed("Unexpected answer"));
        };
        let waits = !page::waiting(&list).is_empty();
        lock(&self.inner).state.skills = Some((project_id, list));
        Ok(waits)
    }

    /// The kept list, searched for `find`. `None` until this project's has come.
    pub fn skills_page(&self, project: String, find: String) -> Option<SkillPage> {
        let me = lock(&self.inner);
        let (of, list) = me.state.skills.as_ref()?;
        let its = me.state.projects.iter().find(|p| p.id == *of);
        let name = its.map_or("", |p| p.name.as_str());
        (of.0 == project).then(|| shown(list, name, &find))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use bunshn_protocol::{Provider, SkillFrom, SkillUse, SkillsAsked};

    use super::*;

    fn skill(name: &str, from: SkillFrom, uses: &[(Provider, SkillState)]) -> SkillInfo {
        let of = |&(provider, state): &(Provider, SkillState)| SkillUse { provider, state };
        SkillInfo {
            name: name.into(),
            about: Some(format!("About {name}")),
            from,
            path: None,
            uses: uses.iter().map(of).collect(),
        }
    }

    fn asked(provider: Provider, failed: Option<&str>, waiting: bool) -> SkillsAsked {
        SkillsAsked {
            provider,
            failed: failed.map(Into::into),
            waiting,
            closed: false,
        }
    }

    pub(crate) fn list(waiting: bool) -> SkillList {
        use Provider::{ClaudeCode, Codex, Grok};
        SkillList {
            skills: vec![
                skill(
                    "deploy",
                    SkillFrom::Project,
                    &[(ClaudeCode, SkillState::Waits)],
                ),
                skill(
                    "release",
                    SkillFrom::Project,
                    &[(ClaudeCode, SkillState::On)],
                ),
                skill("docs", SkillFrom::BuiltIn, &[(Codex, SkillState::Off)]),
            ],
            asked: vec![
                asked(ClaudeCode, None, false),
                asked(Codex, None, false),
                asked(Grok, None, waiting),
            ],
        }
    }

    #[test]
    fn groups_icons_and_the_one_that_waits() {
        let got = shown(&list(true), "shop", "");
        assert_eq!(got.asking, "Asking Grok Build");
        assert!(got.notes.is_empty());
        let [group] = &got.groups[..] else {
            panic!("{got:?}")
        };
        assert_eq!(group.title, "In shop");
        let [deploy, release] = &group.rows[..] else {
            panic!("{group:?}")
        };
        assert!(deploy.waits && deploy.uses.is_empty());
        assert_eq!(deploy.line, "Look at it on the computer first");
        assert_eq!(release.line, "About release");
        let icons: Vec<_> = release.uses.iter().map(|u| (&*u.says, u.can)).collect();
        assert_eq!(
            icons,
            [
                ("Claude Code can use it", true),
                ("Codex does not have it", false)
            ]
        );
        assert_eq!(release.uses[0].harness, "claude");
    }

    #[test]
    fn a_search_finds_built_in_ones_and_says_who_was_asked_for_a_no() {
        let got = shown(&list(false), "shop", "$docs");
        assert_eq!(got.groups[0].title, "Built in");
        assert_eq!(
            got.groups[0].rows[0].uses[1].says,
            "Codex has it switched off"
        );
        let got = shown(&list(false), "shop", " Unslop");
        assert!(got.groups.is_empty() && got.asking.is_empty());
        assert_eq!(
            got.notes,
            ["No skill \"unslop\". Looked in Claude Code, Codex, Grok Build for shop."]
        );
        let none = SkillList {
            skills: Vec::new(),
            asked: vec![asked(Provider::Codex, Some("it took too long"), false)],
        };
        assert_eq!(
            shown(&none, "shop", "").notes,
            ["No skills", "Codex did not answer: it took too long"]
        );
    }
}
