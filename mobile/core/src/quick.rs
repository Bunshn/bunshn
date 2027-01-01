//! Dictating from the home screen: where the words go, and sending them there. It leaves the open
//! chat and every message box alone, so nothing half written goes out with it.

use std::time::Duration;

use bunshn_client::choices::{harness_key, harness_name, mode_label};
use bunshn_protocol::{
    AgentAccess, ChildOf, MessageTo, ProjectId, Response, Thread, ThreadSetup, Unsent,
};
use serde_json::{from_str, to_string};

use crate::model::State;
use crate::setup::Pick;
use crate::watch::start;
use crate::{Core, CoreError, Hold, Inner, LOST, Link, Pending, Polish, Reply, failed, key, lock};

/// What the sheet over the home screen would send to.
pub struct Aim {
    pub to: MessageTo,
    pub setup: Option<ThreadSetup>,
}

/// The same in words.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Quick {
    pub computer_name: String,
    /// The name of the orchestrator if it goes there, else "": then it makes a new thread.
    pub orchestrator: String,
    /// Its agent may work in every project of the computer.
    pub reaches_all: bool,
    pub project: String,
    /// As in `Setup::harness`.
    pub harness: String,
    pub agent: String,
    pub mode: String,
    pub online: bool,
}

/// Where the words go, fixed when the user says so: nothing that changes afterwards sends them
/// elsewhere.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Fixed {
    pub computer: String,
    /// As in `Chat::key`.
    pub key: String,
    /// `ThreadSetup` as JSON.
    pub setup: String,
    /// "Orchestrator", or the name of the project.
    pub name: String,
}

/// What came of it.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum QuickEnd {
    Sent,
    /// It is kept, and goes when the computer is back.
    Waits,
    /// It is in the message box `key` (`Core::open_unsent`), "" if there is none.
    Draft {
        why: String,
        key: String,
    },
}

/// The thread that reaches all projects, if the computer has one. Asking the computer for it would
/// make one.
fn orchestrator(state: &State) -> Option<&Thread> {
    let its = |t: &&Thread| t.projectless() && t.parent_id.is_none();
    state.threads.iter().find(its)
}

impl State {
    /// What there is to choose is for: the sheet over the home screen, else the open chat.
    pub fn aimed(&self) -> Option<&MessageTo> {
        let quick = self.quick.as_ref().map(|q| &q.to);
        quick.or(self.open.as_ref())
    }

    /// A new thread for a project.
    fn aim_new(&self, id: Option<&str>) -> Option<Aim> {
        let p = self.project_for_new(id)?;
        let to = match p.main_thread() {
            Some(id) if p.single_thread => MessageTo::Child(ChildOf::Spawn(id.clone())),
            _ => MessageTo::New(p.id.clone()),
        };
        let setup = self.begins_with(&to);
        Some(Aim { to, setup })
    }

    fn aim(&self) -> Option<Aim> {
        match orchestrator(self) {
            Some(t) => Some(Aim {
                to: MessageTo::Thread(t.id.clone()),
                setup: None,
            }),
            None => self.aim_new(None),
        }
    }

    fn project_name(&self, id: &ProjectId) -> String {
        let p = self.projects.iter().find(|p| p.id == *id);
        p.map_or(String::new(), |p| p.name.clone())
    }
}

impl Inner {
    fn quick(&self) -> Option<Quick> {
        let state = &self.state;
        let aim = state.quick.as_ref()?;
        let runs = state.runs_with(&aim.to)?;
        let thread = match &aim.to {
            MessageTo::Thread(id) => Some(state.thread(id)?),
            _ => None,
        };
        let all = |t: &Thread| t.agent_access.is_none_or(|a| a == AgentAccess::All);
        Some(Quick {
            computer_name: self.computers.get(&self.computer)?.name.clone(),
            orchestrator: thread.map_or(String::new(), |t| start(&t.title, 200)),
            reaches_all: thread.is_some_and(all),
            project: state
                .project_of(&aim.to)
                .map_or(String::new(), |id| state.project_name(id)),
            harness: harness_key(runs.provider).to_owned(),
            agent: format!(
                "{} · {}",
                harness_name(runs.provider),
                // Quick dictation never turns the extra mode on: a thread has what it has.
                state.model(&runs, thread.is_some_and(|t| state.thread_extra(&t.id)))
            ),
            mode: mode_label(runs.permission_mode).to_owned(),
            online: state.conn == Link::Online,
        })
    }

    /// Words that were not sent stay in their message box; if that is gone, in the one of a new
    /// thread.
    fn quick_draft(&mut self, mut u: Unsent, why: String) -> QuickEnd {
        if self.state.project_of(&u.to).is_none() {
            let Some(aim) = self.state.aim_new(None) else {
                return QuickEnd::Draft {
                    why,
                    key: String::new(),
                };
            };
            (u.to, u.setup) = (aim.to, aim.setup);
        }
        let key = key(&u.to);
        self.state.restore(u);
        self.save();
        QuickEnd::Draft { why, key }
    }

    /// The computer answered the message; `None` if the connection went first.
    pub(crate) fn quick_sent(&mut self, u: Unsent, reply: Option<Reply>) -> QuickEnd {
        match reply {
            Some(Ok(answer)) => {
                if let Response::Thread(t) = answer {
                    self.live().made(&u.to, &u.text, &t.id);
                    // Events may have said more about it already.
                    if self.state.thread(&t.id).is_none() {
                        self.state.threads.push(t);
                    }
                }
                QuickEnd::Sent
            }
            Some(Err(e)) => {
                self.live().refused(&u.to, &u.text);
                self.quick_draft(u, e.message)
            }
            None => self.quick_draft(u, format!("{LOST}: it may have arrived all the same")),
        }
    }
}

#[uniffi::export]
impl Core {
    /// The sheet over the home screen opens: choose where its words go, until `quick_close`.
    pub fn quick_open(&self) {
        lock(&self.inner).state.quick = None;
        self.quick();
    }

    pub fn quick_close(&self) {
        lock(&self.inner).state.quick = None;
        self.listener.changed();
    }

    /// Where the words go; `None` until the computer has said what there is. What is shown once
    /// stays, whatever the list does then.
    pub fn quick(&self) -> Option<Quick> {
        let mut me = lock(&self.inner);
        if me.state.quick.is_none() {
            me.state.quick = me.state.aim();
            me.state.looked_at = None;
            me.learn_model();
        }
        me.quick()
    }

    /// Why the words of a recording wait. As `Chat::hold`.
    pub fn hold(&self) -> Option<Hold> {
        lock(&self.inner).hold.clone()
    }

    /// Where they can go: "" is the orchestrator, the others are projects.
    pub fn quick_places(&self) -> Vec<Pick> {
        let me = lock(&self.inner);
        let to = me.state.quick.as_ref().map(|q| &q.to);
        let pick = |id: &str, name: &str, on: bool| Pick {
            id: id.to_owned(),
            name: name.to_owned(),
            on,
            free: true,
            missing: false,
            listed: false,
        };
        let there = matches!(to, Some(MessageTo::Thread(_)));
        let first = orchestrator(&me.state).map(|t| pick("", &t.title, there));
        let now = to.and_then(|to| me.state.project_of(to));
        let projects = me.state.projects.iter();
        let projects = projects.map(|p| pick(&p.id.0, &p.name, !there && now == Some(&p.id)));
        first.into_iter().chain(projects).collect()
    }

    /// Send them to one of `quick_places`, this one time.
    pub fn quick_place(&self, id: String) {
        let mut me = lock(&self.inner);
        let aim = match id.is_empty() {
            true => me.state.aim(),
            false => me.state.aim_new(Some(&id)),
        };
        if aim.is_some() {
            me.state.quick = aim;
            me.state.looked_at = None;
            me.learn_model();
        }
        drop(me);
        self.listener.changed();
    }

    /// The user has said that the words go there.
    pub fn quick_fix(&self) -> Option<Fixed> {
        let me = lock(&self.inner);
        let quick = me.quick()?;
        let aim = me.state.quick.as_ref()?;
        Some(Fixed {
            computer: me.computer.clone(),
            key: key(&aim.to),
            setup: to_string(&aim.setup).unwrap_or_default(),
            name: match quick.orchestrator.is_empty() {
                true => quick.project,
                false => quick.orchestrator,
            },
        })
    }

    /// The words of a recording for `to`. It waits for that computer.
    pub async fn quick_words(
        &self,
        to: Fixed,
        pcm: Vec<u8>,
        polish: Polish,
        custom: String,
    ) -> Result<String, CoreError> {
        let aim = to.aim().ok_or_else(|| failed("It has nowhere to go"))?;
        let own = aim.setup.map(|s| s.provider);
        let provider = own.or_else(|| lock(&self.inner).state.provider(&aim.to));
        let said = self.transcribe(provider, &to.computer, pcm, polish, &custom);
        Ok(said.await?.trim().to_owned())
    }

    /// Send them, once the computer is there. A thread that works gets them when its turn is done:
    /// they answer nothing that it asks.
    pub async fn quick_send(&self, to: Fixed, text: String) -> QuickEnd {
        let nowhere = |why: &str| QuickEnd::Draft {
            why: why.to_owned(),
            key: String::new(),
        };
        let Some(aim) = to.aim() else {
            return nowhere("It has nowhere to go");
        };
        let (tx, reply) = smol::channel::bounded(1);
        let u = Unsent {
            to: aim.to,
            text,
            setup: aim.setup,
            files: Vec::new(),
        };
        loop {
            let online = {
                let mut me = lock(&self.inner);
                if me.computer != to.computer || me.net.is_none() {
                    return nowhere("This phone is on another computer now");
                }
                if me.queues(&u.text) {
                    let online = me.state.conn == Link::Online;
                    if online && !me.kept.catching && me.state.project_of(&u.to).is_none() {
                        let end = me.quick_draft(u, "What it was for is gone".to_owned());
                        drop(me);
                        self.listener.changed();
                        return end;
                    }
                    match me.queue(u) {
                        Ok(id) if online => {
                            me.hearing.insert(id, tx);
                            crate::waiting::push(&self.inner, &mut me);
                        }
                        Ok(_) => {
                            drop(me);
                            self.listener.changed();
                            return QuickEnd::Waits;
                        }
                        Err(back) => {
                            let (u, why) = *back;
                            let end = me.quick_draft(u, why);
                            drop(me);
                            self.listener.changed();
                            return end;
                        }
                    }
                    break;
                }
                if me.state.conn == Link::Online && !me.kept.catching {
                    if me.state.project_of(&u.to).is_none() {
                        let end = me.quick_draft(u, "What it was for is gone".to_owned());
                        drop(me);
                        self.listener.changed();
                        return end;
                    }
                    me.post_as(u, |u| Pending::Quick(u, tx));
                    break;
                }
                let (wake, online) = smol::channel::bounded::<()>(1);
                (me.state.conn != Link::Online).then(|| {
                    me.until_online.push(wake);
                    online
                })
            };
            match online {
                Some(online) => _ = online.recv().await,
                // It is still saying what was missed: the thread may be gone.
                None => _ = smol::Timer::after(Duration::from_millis(100)).await,
            }
        }
        let end = reply.recv().await;
        self.listener.changed();
        end.unwrap_or_else(|_| nowhere(LOST))
    }

    /// Keep words that the user did not send in the message box they were for.
    pub fn quick_keep(&self, to: Fixed, text: String) -> QuickEnd {
        let mut me = lock(&self.inner);
        let why = "Your words are kept".to_owned();
        let aim = to.aim().filter(|_| me.computer == to.computer);
        let Some(aim) = aim else {
            let key = String::new();
            return QuickEnd::Draft { why, key };
        };
        let u = Unsent {
            to: aim.to,
            text,
            setup: aim.setup,
            files: Vec::new(),
        };
        let end = me.quick_draft(u, why);
        drop(me);
        self.listener.changed();
        end
    }
}

impl Fixed {
    fn aim(&self) -> Option<Aim> {
        Some(Aim {
            to: from_str(&self.key).ok()?,
            setup: from_str(&self.setup).ok()?,
        })
    }
}
