//! Delete a thread (with its children) or remove a project, each after a confirm dialog that
//! says what goes. The server does the work and broadcasts `ThreadDeleted` / `ProjectRemoved`.

use std::collections::HashSet;

use bunshn_client::words::deleted_with;
use bunshn_protocol::{ProjectId, Request, ThreadId, Workspace};
use gpui_kit::component::{WindowExt as _, button::ButtonVariant};
use gpui_kit::{Context, Window};

use crate::BunshnApp;

/// `n` and the noun, plural when it needs one.
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

impl BunshnApp {
    /// The thread and all its descendants.
    fn subtree(&self, id: &ThreadId) -> Vec<ThreadId> {
        let mut out = vec![id.clone()];
        let mut i = 0;
        while i < out.len() {
            let parent = out[i].clone();
            out.extend(
                self.threads
                    .iter()
                    .filter(|t| t.parent_id.as_ref() == Some(&parent))
                    .map(|t| t.id.clone()),
            );
            i += 1;
        }
        out
    }

    pub(crate) fn confirm_delete_thread(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.threads.iter().find(|t| t.id == id) else {
            return;
        };
        let (title, top) = (t.title.clone(), t.parent_id.is_none());
        let ids = self.subtree(&id);
        let worktree = self
            .threads
            .iter()
            .any(|t| ids.contains(&t.id) && matches!(t.workspace, Workspace::Worktree { .. }));
        let description = deleted_with(top, ids.len() - 1, worktree);
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id) = (app.clone(), id.clone());
            alert
                .title(format!("Delete “{title}”?"))
                .description(description.clone())
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    let thread_id = id.clone();
                    app.update(cx, |app, cx| {
                        app.fire(Request::DeleteThread { thread_id }, cx)
                    });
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
        let (name, path) = (p.name.clone(), p.path.clone());
        let n = self.threads.iter().filter(|t| t.project_id == id).count();
        let description = format!(
            "Its {} are deleted with their conversations, scratchpads, checkpoints and history, \
             and their worktrees and their branches are removed. This cannot be undone. The folder \
             {path}, its files and your own branches are untouched.",
            count(n, "thread")
        );
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id) = (app.clone(), id.clone());
            alert
                .title(format!("Remove “{name}” from Bunshn?"))
                .description(description.clone())
                .confirm()
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    let project_id = id.clone();
                    app.update(cx, |app, cx| {
                        app.fire(Request::RemoveProject { project_id }, cx)
                    });
                    true
                })
        });
    }

    /// Forget a deleted thread; if it was open, or a new one from it, show its project's default
    /// thread.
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
        self.forget_gone_threads();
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
        self.forget_gone_threads();
        self.automations.retain(|a| &a.project_id != id);
        self.project_env.remove(id);
        self.collapsed_projects.remove(id);
        let gone = |to| self.project_of(to).is_none();
        if self.unsent.to.as_ref().is_some_and(gone) {
            self.select_fallback(None, window, cx);
        }
        self.sync_selects(window, cx);
        self.sync_prefs_projects(window, cx);
    }

    /// Drop what is kept per thread for threads that no longer exist.
    fn forget_gone_threads(&mut self) {
        let live: HashSet<&ThreadId> = self.threads.iter().map(|t| &t.id).collect();
        let live = |id: &ThreadId| live.contains(id);
        self.terms.retain(|id, _| live(id));
        self.git.retain(|id, _| live(id));
        self.usage.retain(|id, _| live(id));
        self.usage_sum.retain(|id, _| live(id));
        self.agents.retain(|id, _| live(id));
        self.models.retain(|id, _| live(id));
        self.queued.retain(|id, _| live(id));
        self.activity_subs.retain(|id, _| live(id));
        self.auto_forms.retain(|id, _| live(id));
        self.files.kept.retain(|id, _| live(id));
        self.offers.quiet.retain(live);
        self.collapsed.retain(live);
        self.forget_gone_pads();
    }

    /// Select `project`'s default thread, else the first project's, else nothing.
    fn select_fallback(
        &mut self,
        project: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_dictation();
        let next = project
            .and_then(|p| self.projects.iter().find(|x| x.id == p))
            .or(self.projects.first())
            .map(|p| p.default_thread_id.clone());
        match next {
            Some(t) => self.select(t, window, cx),
            None => (self.selected, self.draft) = (None, None),
        }
    }
}
