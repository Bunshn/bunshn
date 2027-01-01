//! Delete a thread (with its children) or remove a project, each after a confirm dialog that
//! says what goes. The server does the work and broadcasts `ThreadDeleted` / `ProjectRemoved`.

use std::collections::HashSet;

use bunshn_client::words::deleted_with;
use bunshn_protocol::{ProjectId, Request, ThreadId, Workspace};
use gpui_kit::component::{WindowExt as _, button::ButtonVariant};
use gpui_kit::{Context, ParentElement as _, Window};

use crate::BunshnApp;
use crate::branchmenu::FateView;

/// `n` and the noun, plural when it needs one.
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

impl BunshnApp {
    pub(crate) fn confirm_delete_thread(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.threads.iter().find(|t| t.id == id) else {
            return;
        };
        let title = t.title.clone();
        let mut description = deleted_with(&self.threads, &id);
        if let Some(stops) = self.stops_actions(&id) {
            description = format!("{stops} {description}");
        }
        let fate = FateView::new(&self.doomed_stashes(Ok(&id)), cx);
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id, fate) = (app.clone(), id.clone(), fate.clone());
            alert
                .title(format!("Delete “{title}”?"))
                .description(description.clone())
                .children(fate.clone())
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    let thread_id = id.clone();
                    let req = match fate.as_ref().map(|f| f.read(cx).fate) {
                        None => Request::DeleteThread { thread_id },
                        Some(stashes) => Request::DeleteThreadStashed { thread_id, stashes },
                    };
                    app.update(cx, |app, cx| app.fire(req, cx));
                    true
                })
        });
    }

    pub(crate) fn confirm_remove_project(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.projects.iter().find(|p| p.id == id) else {
            return;
        };
        // In a joined entry, say whose is removed.
        let name = match self.host_of(&id) {
            Some((on, _)) => format!("{} on {on}", p.name),
            None => p.name.clone(),
        };
        let its: Vec<_> = self.threads.iter().filter(|t| t.project_id == id).collect();
        let own = its
            .iter()
            .any(|t| matches!(t.workspace, Workspace::Folder { .. }));
        let gone = format!(
            "Its {} are deleted with their conversations, {}scratchpads, checkpoints and history",
            count(its.len(), "thread"),
            if own { "files, " } else { "" }
        );
        let description = match p.folder() {
            Some(path) => format!(
                "{gone}, and their worktrees and their branches are removed. This cannot be \
                 undone. The folder {path}, its files and your own branches are untouched."
            ),
            None => format!("{gone}. This cannot be undone."),
        };
        let fate = FateView::new(&self.doomed_stashes(Err(&id)), cx);
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id, fate) = (app.clone(), id.clone(), fate.clone());
            alert
                .title(format!("Remove “{name}” from Bunshn?"))
                .description(description.clone())
                .children(fate.clone())
                .confirm()
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    let project_id = id.clone();
                    let req = match fate.as_ref().map(|f| f.read(cx).fate) {
                        None => Request::RemoveProject { project_id },
                        Some(stashes) => Request::RemoveProjectStashed {
                            project_id,
                            stashes,
                        },
                    };
                    app.update(cx, |app, cx| app.fire(req, cx));
                    true
                })
        });
    }

    /// Forget a deleted thread; if it was open, or a new one from it, show another of its project.
    pub(crate) fn thread_deleted(
        &mut self,
        id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self
            .threads
            .iter()
            .find(|t| &t.id == id)
            .map(|t| t.project_id.clone());
        self.threads.retain(|t| &t.id != id);
        self.helpers.forget(id);
        self.forget_gone_threads(cx);
        if self.unsent.to.as_ref().and_then(|to| to.thread()) == Some(id) {
            self.select_fallback(project, window, cx);
        }
    }

    /// Forget a removed project, its threads and its automations.
    pub(crate) fn project_removed(
        &mut self,
        id: &ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.projects.retain(|p| &p.id != id);
        self.threads.retain(|t| &t.project_id != id);
        self.stashes.retain(|s| &s.project_id != id);
        self.forget_gone_threads(cx);
        self.automations.retain(|a| &a.project_id != id);
        let env = self.project_env.remove(id);
        self.remotes.remove(id);
        self.asked_remotes.remove(id);
        self.settings.collapsed_projects.remove(id);
        self.forget_link(id);
        self.links.said.remove(id);
        self.settings.waiting.retain(|w| &w.project != id);
        self.rejoin();
        if let Some(env) = env {
            self.remember_seen(&env);
        }
        let gone = |to| self.project_of(to).is_none();
        if self.unsent.to.as_ref().is_some_and(gone) {
            self.select_fallback(None, window, cx);
        }
        self.sync_selects(window, cx);
    }

    /// Drop what is kept per thread for threads that no longer exist.
    fn forget_gone_threads(&mut self, cx: &mut Context<Self>) {
        if let crate::msgbox::Seat::Panel(id) = &self.dictation.seat
            && !self.threads.iter().any(|t| t.id == *id)
        {
            self.drop_dictation(cx);
            self.dictation.seat = Default::default();
        }
        let live: HashSet<&ThreadId> = self.threads.iter().map(|t| &t.id).collect();
        let live = |id: &ThreadId| live.contains(id);
        self.terms.retain(|(id, _), _| live(id));
        self.kids.boxes.retain(|id, _| live(id));
        self.term_front.retain(|id, _| live(id));
        self.runs.retain(|id, _| live(id));
        self.git.retain(|id, _| live(id));
        self.usage.retain(|id, _| live(id));
        self.usage_sum.retain(|id, _| live(id));
        self.agents.retain(|id, _| live(id));
        self.models.retain(|id, _| live(id));
        self.queued.retain(|id, _| live(id));
        self.flow.suggested.retain(|id, _| live(id));
        self.stops.retain(live);
        self.setups.retain(|id, _| live(id));
        self.goals.retain(live);
        self.activity_subs.retain(|id, _| live(id));
        self.auto_forms.retain(|id, _| live(id));
        self.files.kept.retain(|id, _| live(id));
        self.collapsed.retain(live);
        self.forget_gone_pads();
    }

    /// Select the leading thread of `project`, else of the first project that has one, else
    /// nothing.
    fn select_fallback(
        &mut self,
        project: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dictation.seat == crate::msgbox::Seat::Main {
            self.drop_dictation(cx);
        }
        let next = project
            .and_then(|p| self.projects.iter().find(|x| x.id == p))
            .and_then(|p| self.leading_thread(p))
            .or_else(|| self.first_thread());
        match next {
            Some(t) => self.select(t, window, cx),
            None => (self.selected, self.draft) = (None, None),
        }
    }
}
