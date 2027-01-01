//! Child threads (PLAN §9): "New sub-thread" and "Fork" open a draft that becomes a child of
//! the selected thread on first send. A spawned child reports each finished turn back to its
//! parent (the server adds a note there); a fork starts with the parent's conversation.

use bunshn_protocol::{ChildOf, MessageTo, ThreadId, Unsent};
use gpui_kit::{Context, Window};

use crate::{BunshnApp, Draft};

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

    pub(crate) fn child_draft(
        &mut self,
        child: ChildOf,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = MessageTo::Child(child.clone());
        let parent = self.threads.iter().find(|t| Some(&t.id) == to.thread());
        let Some(parent) = parent.cloned() else {
            return;
        };
        // A side chat has none; the server gives the others the parent's.
        let extra = !matches!(child, ChildOf::Side(_)) && self.thread_extra(&parent);
        let draft = Draft {
            project_id: parent.project_id,
            provider: parent.provider,
            model: parent.model,
            mode: parent.permission_mode,
            effort: parent.effort,
            extra,
            child: Some(child),
        };
        // Not over an edit of it that was left unsent.
        let fresh = self.typed(&to, cx).is_empty();
        if self.open_draft(draft, window, cx)
            && let Some(text) = prompt.filter(|_| fresh)
        {
            let (text, files) = bunshn_client::unsent::unattached(&text);
            let u = Unsent {
                text,
                files,
                ..Unsent::nothing(to)
            };
            self.put_typed(u, window, cx);
        }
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
            Some(ChildOf::Side(p)) => format!("Side chat about {}", name(p)),
        }
    }
}
