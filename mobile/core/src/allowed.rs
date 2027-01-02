//! The page Allowed: what runs on the computer without asking, until the user takes it back.

use bunshn_client::words::offers;
use bunshn_protocol::{AllowScope, AllowedLine, Request, Response};

use crate::model::State;
use crate::{Answer, Core, CoreError, failed, lock};

/// For what "Always allow" can count.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Lasting {
    /// "In the project shop".
    pub label: String,
    pub answer: Answer,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AllowedGroup {
    pub title: String,
    pub rows: Vec<AllowedRow>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AllowedRow {
    pub id: i64,
    pub text: String,
    /// The folder of a command, and who asked for it.
    pub under: String,
    /// It is a command, not a tool.
    pub command: bool,
}

/// What the card of a request lets the user choose; `project` is its name.
pub fn lasting(input_json: &str, project: Option<&str>) -> Vec<Lasting> {
    let one = |scope: AllowScope| {
        let (label, answer) = match (scope, project) {
            (AllowScope::Thread, _) => ("In this thread".to_owned(), Answer::InThread),
            (AllowScope::Project, Some(p)) => (format!("In the project {p}"), Answer::InProject),
            (AllowScope::Project, None) => ("In the project".to_owned(), Answer::InProject),
            (AllowScope::Everywhere, _) => ("Everywhere".to_owned(), Answer::Everywhere),
        };
        Lasting { label, answer }
    };
    offers(input_json).into_iter().map(one).collect()
}

fn groups(state: &State, lines: &[AllowedLine]) -> Vec<AllowedGroup> {
    let name = |l: &AllowedLine| {
        let project = state
            .projects
            .iter()
            .find(|p| Some(&p.id) == l.project_id.as_ref());
        let thread = state
            .threads
            .iter()
            .find(|t| Some(&t.id) == l.thread_id.as_ref());
        match l.scope {
            AllowScope::Everywhere => "Everywhere".to_owned(),
            AllowScope::Project => project.map_or("A project".to_owned(), |p| p.name.clone()),
            AllowScope::Thread => {
                thread.map_or("A thread".to_owned(), |t| format!("Thread \"{}\"", t.title))
            }
        }
    };
    let of = |l: &AllowedLine| (l.scope, l.project_id.clone(), l.thread_id.clone());
    let mut out: Vec<(_, AllowedGroup)> = Vec::new();
    for scope in [
        AllowScope::Everywhere,
        AllowScope::Project,
        AllowScope::Thread,
    ] {
        for l in lines.iter().filter(|l| l.scope == scope) {
            let row = AllowedRow {
                id: l.id,
                text: l.text.clone(),
                under: match &l.folder {
                    Some(folder) => format!("{folder} \u{b7} {}", l.by),
                    None => l.by.clone(),
                },
                command: matches!(&*l.kind, "command" | "run"),
            };
            match out.iter_mut().find(|(its, _)| *its == of(l)) {
                Some((_, group)) => group.rows.push(row),
                None => out.push((
                    of(l),
                    AllowedGroup {
                        title: name(l),
                        rows: vec![row],
                    },
                )),
            }
        }
    }
    out.into_iter().map(|(_, group)| group).collect()
}

#[uniffi::export]
impl Core {
    /// Ask for the list and keep it for `allowed_page`.
    pub async fn ask_allowed(&self) -> Result<(), CoreError> {
        // An older server ends the connection on a request it does not know.
        if !lock(&self.inner).state.keeps_allowed {
            return Err(failed("Update Bunshn on your computer to see this list"));
        }
        let Response::Allowed(lines) = self.ask(Request::ListAllowed).await? else {
            return Err(failed("Unexpected answer"));
        };
        lock(&self.inner).state.allowed = Some(lines);
        Ok(())
    }

    /// The kept list; `None` until it has come.
    pub fn allowed_page(&self) -> Option<Vec<AllowedGroup>> {
        let me = lock(&self.inner);
        let lines = me.state.allowed.as_ref()?;
        Some(groups(&me.state, lines))
    }

    /// Goes up when the list is another one: ask for it again.
    pub fn allowed_news(&self) -> u32 {
        lock(&self.inner).state.allowed_news
    }

    /// From now on it asks again.
    pub async fn take_back_allowed(&self, id: i64) -> Result<(), CoreError> {
        self.ask(Request::TakeBackAllowed { id }).await?;
        let mut me = lock(&self.inner);
        if let Some(lines) = &mut me.state.allowed {
            lines.retain(|l| l.id != id);
        }
        Ok(())
    }
}
