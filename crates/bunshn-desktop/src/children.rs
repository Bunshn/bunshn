//! Child threads (PLAN §9): "New sub-thread" and "Fork" open a draft that becomes a child of
//! the selected thread on first send. A spawned child reports each finished turn back to its
//! parent (the server adds a note there); a fork starts with the parent's conversation.

use bunshn_protocol::{PermissionMode, Provider, Request, Thread, ThreadId};
use gpui_kit::{Context, Window};

use crate::{BunshnApp, Draft, composer::To};

/// What a draft becomes on first send when it is not a top-level thread.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum ChildOf {
    Spawn(ThreadId),
    /// A fork with the parent's conversation before its n-th user message (all when `None`).
    Fork(ThreadId, Option<u32>),
}

/// The request that gives a new child the draft's settings, when they differ from the
/// parent's that it started with.
pub(crate) fn settings_change(
    t: &Thread,
    (provider, model, mode): (Provider, Option<String>, PermissionMode),
) -> Option<Request> {
    if t.provider != provider {
        Some(Request::SetThreadProvider {
            thread_id: t.id.clone(),
            provider,
            model,
        })
    } else if t.model != model || t.permission_mode != mode {
        Some(Request::SetThreadOptions {
            thread_id: t.id.clone(),
            model,
            permission_mode: mode,
        })
    } else {
        None
    }
}

impl BunshnApp {
    /// A draft for a fresh child of the selected thread.
    pub(crate) fn new_child_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.clone() {
            self.child_draft(ChildOf::Spawn(id), None, window, cx);
        }
    }

    /// A draft for a fork of the selected thread before its `before`-th user message (all of
    /// it when `None`), with `prompt` in the composer.
    pub(crate) fn fork_draft(
        &mut self,
        before: Option<u32>,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.selected.clone() {
            self.child_draft(ChildOf::Fork(id, before), prompt, window, cx);
        }
    }

    fn child_draft(
        &mut self,
        child: ChildOf,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = self.selected_thread().cloned() else {
            return;
        };
        self.write_to(To::New(Some(child.clone())), window, cx);
        self.selected = None;
        self.tl = Default::default();
        self.diagrams.clear(cx);
        self.draft = Some(Draft {
            project_id: parent.project_id,
            provider: parent.provider,
            model: parent.model,
            mode: parent.permission_mode,
            effort: parent.effort,
            child: Some(child),
        });
        self.ws = crate::git::WsDraft::default();
        self.sync_selects(window, cx);
        self.fetch_git(cx);
        self.input.update(cx, |i, cx| {
            if let Some(p) = prompt {
                i.set_value(p, window, cx);
            }
            i.focus(window, cx);
        });
        cx.notify();
    }

    /// The header title of a draft.
    pub(crate) fn draft_title(&self, d: &Draft) -> String {
        let name = |id: &ThreadId| {
            self.threads
                .iter()
                .find(|t| &t.id == id)
                .map(|t| t.title.clone())
                .unwrap_or_default()
        };
        match &d.child {
            None => "New thread".to_owned(),
            Some(ChildOf::Spawn(p)) => format!("New sub-thread of {}", name(p)),
            Some(ChildOf::Fork(p, _)) => format!("Fork of {}", name(p)),
        }
    }
}
