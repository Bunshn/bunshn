//! Before a prompt that starts with `/name`, or names a skill with `$name`, goes to Claude, the
//! user is asked if that skill or command of the project allows itself something (`skill_check.rs`). Every prompt goes through
//! `Core::run_turn`, whoever wrote it: the user, the queue, an automation or an agent. The turn is
//! open while the question is, and goes on with the answer.
//!
//! "Always allow" holds for exactly this content (its SHA-256) in this project, "Allow once" for
//! this prompt. Only a client answers approvals; no agent has a tool for it. Only one on the
//! server's own computer may say always, and only if the card shows all of it.

use std::{collections::HashMap, sync::Mutex};

use bunshn_client::words::{LANGUAGE_SERVER, SKILL_ASK};
use bunshn_protocol::{
    ApprovalDecision, ApprovalId, Event, ProjectId, ProtoError, Provider, Request, ThreadId,
    ThreadStatus, TurnId,
};
use rusqlite::params;
use serde_json::{Value, json};

use crate::{
    Core,
    acp_adapter::{APPROVAL_JSON_MAX, approval_json},
    git_trust,
    skill_check::{self, Found, Listed},
    skills,
    store::{Store, ThreadCtx, internal, lock, now_ms},
};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS skills_trust(
    project_id TEXT NOT NULL, hash TEXT NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(project_id, hash));
";

/// The most characters of the command's name in the question.
const NAME_MAX: usize = 80;

/// A turn whose prompt waits for the user's yes.
pub struct Asked {
    pub ctx: ThreadCtx,
    pub turn_id: TurnId,
    pub text: String,
    /// What a yes allows for this prompt, with what was allowed before ([`Found::id`]).
    pub once: Vec<String>,
    /// What "always" allows for good ([`Found::hash`]).
    pub always: Vec<String>,
    /// The question is about the project's settings (`project_trust::Found::id`), not a skill. A
    /// no then sends the prompt without them.
    pub project: Option<String>,
    /// Every answer to that is a no (`project_trust::Found::blocked`).
    pub blocked: bool,
}

pub type Asks = Mutex<HashMap<ApprovalId, Asked>>;

/// Kept free on the card for what stands beside [`describe`].
pub const CARD_REST: usize = 4 * 1024;

/// What the card says about them, beside the name, and whether that is all of it. If the other
/// files do not fit, they are only named.
pub fn describe(found: &[Found]) -> (Value, bool) {
    let fits = |card: &Value| card.to_string().len() <= APPROVAL_JSON_MAX - CARD_REST;
    let all = card_of(found, true);
    if fits(&all) {
        return (all, true);
    }
    (card_of(found, false), false)
}

fn card_of(found: &[Found], texts: bool) -> Value {
    let mut card = json!({});
    for (i, f) in found.iter().enumerate() {
        let n = match i {
            0 => String::new(),
            i => format!(" ({})", i + 1),
        };
        card[format!("What it wants{n}")] = json!(f.wants.join("\n"));
        card[format!("File{n}")] = json!(f.file);
        card[format!("Text{n}")] = json!(f.text);
        for (name, text) in f.others.iter().filter(|_| texts) {
            card[format!("Other file{n}: {name}")] = json!(text);
        }
        if !texts && !f.others.is_empty() {
            let names: Vec<&str> = f.others.iter().map(|(name, _)| &**name).collect();
            card[format!("Other files{n}, too long to show")] = json!(names.join("\n"));
        }
    }
    card
}

impl Core {
    /// The skills that `prompt` names with `$` and that the thread's harness has to be told of.
    /// Codex and OpenCode's server take them along with the prompt instead.
    pub(crate) async fn dollar_skills(&self, ctx: &ThreadCtx, prompt: &str) -> Vec<String> {
        let provider = ctx.thread.provider;
        let takes = provider == Provider::Codex
            || provider == Provider::OpenCode && self.opencode.takes_skills();
        let mentioned = skills::mentioned(prompt);
        // A goal's prompt is the text of a command that Claude reads as the goal.
        if takes || ctx.goal.is_some() || mentioned.is_empty() {
            return Vec::new();
        }
        let listed = match self.bin(provider) {
            Ok(bin) => {
                let project = &ctx.thread.project_id;
                self.skills_soon(provider, bin, project, &ctx.cwd).await
            }
            Err(_) => Vec::new(),
        };
        let mut names = skills::named(prompt, provider, &listed);
        // The list can be of before the user's yes to the project's settings, or before the file.
        if provider == Provider::ClaudeCode && self.claude.may_open(ctx) {
            let places = self.claude.skill_places(&ctx.cwd, ctx.extra_folders());
            for (_, _, name) in mentioned {
                if !names.contains(&name) && skill_check::in_project(&name, &places) {
                    names.push(name);
                }
            }
        }
        names
    }

    /// Whether the prompt `text` waits for the user now. If so, the turn goes on in
    /// [`Self::answer_skill`], or ends there or in [`Self::drop_skill_ask`].
    pub(crate) async fn asks_about_skill(
        &self,
        ctx: &ThreadCtx,
        turn_id: &TurnId,
        text: &str,
        once: &[String],
        dollar: &[String],
    ) -> bool {
        // Closed, it has none of the project's skills.
        if ctx.thread.provider != Provider::ClaudeCode || ctx.closed {
            return false;
        }
        let thread = &ctx.thread.id;
        // `claude::begin` sends a `/goal clear` first, and a skill can have that name too.
        let clears = ctx.goal.is_none() && lock(&self.store).goal_armed(thread);
        let names = [skill_check::command(text), clears.then_some("goal")];
        let names = names.into_iter().flatten().map(str::to_owned);
        let names: Vec<String> = names.chain(dollar.iter().cloned()).collect();
        if names.is_empty() {
            return false;
        }
        // First, so that what it has read is what is looked at.
        let skills = self.claude.reload_skills(thread).await;
        let places = self.claude.skill_places(&ctx.cwd, ctx.extra_folders());
        let looked = tokio::task::spawn_blocking(move || {
            let look = |name: &String| {
                let listed = skills.as_ref().map(|s| skill_check::listed(s, name));
                skill_check::look(name, &places, listed.unwrap_or(Listed::No))
            };
            let each = |name: &String| {
                look(name)
                    .into_iter()
                    .map(|f| (name.clone(), f))
                    .collect::<Vec<_>>()
            };
            names.iter().flat_map(each).collect::<Vec<_>>()
        });
        let mut found = match looked.await {
            Ok(found) => found,
            Err(e) => vec![(
                "skill".to_owned(),
                Found {
                    file: String::new(),
                    text: String::new(),
                    others: Vec::new(),
                    whole: false,
                    wants: vec![format!("Bunshn could not look at it: {e}")],
                    hash: None,
                },
            )],
        };
        {
            let store = lock(&self.store);
            found.retain(|(_, f)| {
                let hash = f.hash.as_deref();
                !once.contains(&f.id())
                    && !hash.is_some_and(|h| store.trusts_skill(&ctx.thread.project_id, h))
            });
        }
        // `/name` and `$name` can be the same one.
        let mut seen = std::collections::HashSet::new();
        found.retain(|(_, f)| seen.insert(f.id()));
        let Some((name, _)) = found.first().cloned() else {
            return false;
        };
        let found = found.into_iter().map(|(_, f)| f).collect();
        self.ask_about(ctx, turn_id, text, once, &name, found);
        true
    }

    fn ask_about(
        &self,
        ctx: &ThreadCtx,
        turn_id: &TurnId,
        text: &str,
        once: &[String],
        name: &str,
        found: Vec<Found>,
    ) {
        let name: String = name.chars().take(NAME_MAX).collect();
        let (mut card, whole) = describe(&found);
        let always: Vec<String> = found.iter().filter_map(|f| f.hash.clone()).collect();
        let whole = whole && found.iter().all(|f| f.whole);
        let always = if whole { always } else { Vec::new() };
        if !always.is_empty() {
            card["always_allow"] = json!("Exactly this content, in this project");
        }
        let wants = found.iter().flat_map(|f| f.wants.iter());
        let wants: Vec<&str> = wants.map(String::as_str).collect();
        let summary = format!("/{name}: {}", wants.join("; "));
        let ids = found.iter().map(Found::id);
        let asked = Asked {
            ctx: ctx.clone(),
            turn_id: turn_id.clone(),
            text: text.to_owned(),
            once: once.iter().cloned().chain(ids).collect(),
            always,
            project: None,
            blocked: false,
        };
        self.put_question(asked, format!("{SKILL_ASK}{name}"), summary, &card);
    }

    /// Show the card, and keep the turn until it is answered.
    pub(crate) fn put_question(
        &self,
        asked: Asked,
        tool_name: String,
        input_summary: String,
        card: &Value,
    ) {
        let thread = &asked.ctx.thread.id;
        let approval_id = ApprovalId(uuid::Uuid::now_v7().to_string());
        let question = Event::ApprovalRequested {
            thread_id: thread.clone(),
            approval_id: approval_id.clone(),
            tool_name,
            input_summary,
            input_json: approval_json(card),
            call_id: None,
        };
        // Held until the question is out: Stop finds the turn here or in `starting`.
        let mut asks = lock(&self.skill_asks);
        let stopped = lock(&self.starting).remove(thread) == Some(true);
        let shown = !stopped && {
            let needs = Some(ThreadStatus::NeedsYou);
            let shown = lock(&self.store).emit(thread, needs, vec![question]);
            shown
                .inspect_err(|e| eprintln!("asking the user first: {}", e.message))
                .is_ok()
        };
        if !shown {
            drop(asks);
            return self.end_before_start(&asked.ctx, asked.turn_id);
        }
        asks.insert(approval_id, asked);
    }

    /// Whether `req` would trust a skill, a project's settings or its language servers for good.
    pub(crate) fn trusts_a_skill(&self, req: &Request) -> bool {
        matches!(req, Request::AnswerApproval { approval_id, decision: ApprovalDecision::AllowAlways, .. }
            if lock(&self.skill_asks).contains_key(approval_id)
                || self.shared.asks_about(approval_id, LANGUAGE_SERVER))
    }

    /// The user's answer. `None`: it is about neither a skill nor a project's settings.
    pub(crate) async fn answer_skill(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
    ) -> Option<Result<ThreadId, ProtoError>> {
        let asked = {
            let mut asks = lock(&self.skill_asks);
            let asked = asks.remove(approval_id)?;
            if decision != ApprovalDecision::Deny || asked.project.is_some() {
                lock(&self.starting).insert(asked.ctx.thread.id.clone(), false);
            }
            asked
        };
        let thread = asked.ctx.thread.id.clone();
        if decision == ApprovalDecision::Deny && asked.project.is_none() {
            lock(&self.store).goal_stays(&thread);
            self.end_asked(approval_id, asked);
            return Some(Ok(thread));
        }
        let decision = match decision {
            // An older app offers it.
            _ if asked.blocked => ApprovalDecision::Deny,
            ApprovalDecision::AllowAlways if asked.always.is_empty() => ApprovalDecision::AllowOnce,
            decision => decision,
        };
        let fresh = {
            let mut store = lock(&self.store);
            let always = decision == ApprovalDecision::AllowAlways;
            let project = &asked.ctx.thread.project_id;
            let trusted = match &asked.project {
                Some(id) => {
                    let loads = decision != ApprovalDecision::Deny;
                    store.answer_project(&asked.ctx.thread, id, loads);
                    if loads && id.starts_with(git_trust::ID) {
                        git_trust::allow(id);
                    }
                    match always {
                        true => store.trust_project(project, id),
                        false => Ok(()),
                    }
                }
                None if always => store.trust_skills(project, &asked.always),
                None => Ok(()),
            };
            if let Err(e) = trusted {
                eprintln!("trusting it for good: {}", e.message);
            }
            let resolved = Event::ApprovalResolved {
                approval_id: approval_id.clone(),
                decision,
                thread_id: thread.clone(),
            };
            store.emit_answer(&thread, ThreadStatus::Working, vec![resolved]);
            store.ctx(&thread)
        };
        if asked.project.is_some() && decision == ApprovalDecision::AllowAlways {
            // They were listed without the project's.
            self.commands.forget_projects();
        }
        // The user may have chosen another mode or model meanwhile.
        let ctx = match fresh {
            Ok(fresh) => ThreadCtx {
                asked: asked.ctx.asked,
                before: asked.ctx.before,
                rewind_note: asked.ctx.rewind_note,
                goal: asked.ctx.goal,
                ..fresh
            },
            Err(e) => {
                lock(&self.starting).remove(&thread);
                return Some(Err(e));
            }
        };
        // Looks again: a file that changed while the question was open is another one.
        let run = Box::pin(self.run_turn(ctx, asked.turn_id, asked.text, asked.once));
        Some(run.await.map(|()| thread))
    }

    /// End the turn of `thread` if it waits for such an answer.
    pub(crate) fn drop_skill_ask(&self, thread: &ThreadId) -> bool {
        let mut asks = lock(&self.skill_asks);
        let id = asks.iter().find(|(_, a)| a.ctx.thread.id == *thread);
        let Some(id) = id.map(|(id, _)| id.clone()) else {
            return false;
        };
        let asked = asks.remove(&id).expect("found");
        drop(asks);
        self.end_asked(&id, asked);
        true
    }

    fn end_asked(&self, approval_id: &ApprovalId, asked: Asked) {
        let thread = &asked.ctx.thread.id;
        let resolved = Event::ApprovalResolved {
            approval_id: approval_id.clone(),
            decision: ApprovalDecision::Deny,
            thread_id: thread.clone(),
        };
        lock(&self.store).emit_answer(thread, ThreadStatus::Working, vec![resolved]);
        self.end_before_start(&asked.ctx, asked.turn_id);
    }
}

impl Store {
    fn trusts_skill(&self, project: &ProjectId, hash: &str) -> bool {
        let sql = "SELECT 1 FROM skills_trust WHERE project_id = ?1 AND hash = ?2";
        self.db()
            .query_row(sql, [&project.0, hash], |_| Ok(()))
            .is_ok()
    }

    fn trust_skills(&mut self, project: &ProjectId, hashes: &[String]) -> Result<(), ProtoError> {
        self.mutate(|tx, _| {
            for hash in hashes {
                tx.execute(
                    "INSERT OR REPLACE INTO skills_trust(project_id, hash, at) VALUES (?1, ?2, ?3)",
                    params![project.0, hash, now_ms()],
                )
                .map_err(internal)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app's card has no part for this: what it shows of any tool has to do.
    #[test]
    fn the_card_shows_all_of_it() {
        let found = Found {
            file: "C:/p/.claude/skills/x/SKILL.md".into(),
            text: "---\nallowed-tools: Bash\n---\nPush\u{202e}.".into(),
            others: vec![("run.sh".into(), "echo\u{200b} 1\nexit".into())],
            whole: true,
            wants: vec!["Allows itself: Bash".into()],
            hash: None,
        };
        let card = approval_json(&describe(&[found.clone(), found.clone()]).0);
        let same = |id: &str| id.to_owned();
        let p = bunshn_client::words::permit("the project's /x", "", &card, &same);
        assert_eq!(p.title, "Use the project's /x?");
        let all = format!("{p:?}");
        for part in [
            "Allows itself: Bash",
            "SKILL.md",
            "Push",
            "Other file: run.sh",
            r"echo\\u{200b} 1",
            "Text (2)",
        ] {
            assert!(all.contains(part), "{part}: {all}");
        }

        // Too much for a card: named, and not all of it.
        let mut long = found;
        long.others[0].1 = "x".repeat(APPROVAL_JSON_MAX);
        let (card, whole) = describe(&[long]);
        let text = approval_json(&card);
        assert!(!whole && text.contains("run.sh") && text.contains("Allows itself: Bash"));
        assert!(serde_json::from_str::<Value>(&text).is_ok());
    }
}
