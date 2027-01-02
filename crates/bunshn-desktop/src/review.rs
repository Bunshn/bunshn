//! Comments on lines of a diff or a file. They wait as chips above the message box and go with the
//! next message, inside its text (`bunshn_client::review`), so they are kept like the rest of it.

use std::collections::HashMap;

use bunshn_client::review::{Comment, join, parts, split};
use bunshn_protocol::{DiffLine, MessageTo};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Escape, InputEvent, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{self, Palette};
use crate::windows::KeepWindow as _;

#[derive(Default)]
pub(crate) struct Review {
    /// For the message boxes on screen; for the others they are in the text put aside.
    comments: HashMap<MessageTo, Vec<Comment>>,
    draft: Option<Draft>,
}

/// The comment that is being written.
struct Draft {
    to: MessageTo,
    /// Its lines; the text is in `input`.
    comment: Comment,
    /// The chip that is being changed, as it was.
    was: Option<Comment>,
    input: Entity<TextareaState>,
    /// It is written under this tool: Diff, Files, or a sub-thread's chat.
    tool: PanelTab,
    window: AnyWindowHandle,
}

impl Draft {
    /// The comment with its text so far; `None` while there is none.
    fn written(&self, cx: &App) -> Option<Comment> {
        let text = self.input.read(cx).value().trim().to_owned();
        let comment = self.comment.clone();
        (!text.is_empty()).then_some(Comment { text, ..comment })
    }
}

fn on(c: &Comment, path: &str, l: &DiffLine) -> bool {
    let at = if c.old { l.old_line } else { l.new_line };
    at.is_some_and(|n| c.covers(path, c.old, n))
}

impl Review {
    pub fn of(&self, to: &MessageTo) -> &[Comment] {
        self.comments.get(to).map_or(&[], Vec::as_slice)
    }

    pub fn put(&mut self, to: &MessageTo, list: Vec<Comment>) {
        // A chip that is gone (sent, or removed elsewhere) is not to be changed any more.
        let gone = |d: &Draft| d.to == *to && d.was.as_ref().is_some_and(|was| !list.contains(was));
        if self.draft.as_ref().is_some_and(gone) {
            self.draft = None;
        }
        if list.is_empty() {
            self.comments.remove(to);
        } else {
            self.comments.insert(to.clone(), list);
        }
    }

    /// The comments for `to`, with the one that is being written as if it were finished.
    pub fn with_draft(&self, to: &MessageTo, cx: &App) -> Vec<Comment> {
        let mut list = self.of(to).to_vec();
        let draft = self.draft.as_ref().filter(|d| d.to == *to);
        if let Some((d, c)) = draft.and_then(|d| Some((d, d.written(cx)?))) {
            match list.iter().position(|o| Some(o) == d.was.as_ref()) {
                Some(ix) => list[ix] = c,
                None if !list.contains(&c) => list.push(c),
                None => {}
            }
        }
        list
    }

    /// A text for `to` from its server, which has the comment that is being written as a finished
    /// one ([`Self::with_draft`]): it stays in its editor only. Without it there, it was sent or
    /// removed elsewhere, and the editor closes.
    pub fn leave_out_draft(&mut self, to: &MessageTo, text: String, cx: &App) -> String {
        let draft = self.draft.as_ref().filter(|d| d.to == *to);
        let Some((d, c)) = draft.and_then(|d| Some((d, d.written(cx)?))) else {
            return text;
        };
        let (typed, mut list) = split(&text);
        let Some(ix) = list.iter().position(|o| *o == c) else {
            self.draft = None;
            return text;
        };
        match &d.was {
            Some(was) => list[ix] = was.clone(),
            None => drop(list.remove(ix)),
        }
        join(&typed, &list)
    }

    /// Whether a waiting comment is about this line.
    pub fn said_on(&self, to: &MessageTo, path: &str, l: &DiffLine) -> bool {
        self.of(to).iter().any(|c| on(c, path, l))
    }

    #[cfg(test)]
    pub fn type_in_draft(&self, text: &str, window: &mut Window, cx: &mut App) {
        let input = &self.draft.as_ref().expect("no comment").input;
        input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
    }

    /// Whether a comment is being written.
    pub fn writing(&self) -> bool {
        self.draft.is_some()
    }

    /// Whether the open comment is.
    pub fn writing_on(&self, path: &str, l: &DiffLine) -> bool {
        self.draft.as_ref().is_some_and(|d| on(&d.comment, path, l))
    }
}

/// `a.rs:12-14`, or the address of a page.
fn place(c: &Comment) -> String {
    if c.page {
        let site = c.path.split_once("://").map_or(&*c.path, |(_, site)| site);
        return format!("Error in the page {}", site.trim_end_matches('/'));
    }
    let name = c.path.rsplit('/').next().unwrap_or(&c.path);
    format!("{name}:{}", c.lines())
}

fn comment_box(
    typed: SharedString,
    window: &mut Window,
    cx: &mut Context<BunshnApp>,
) -> Entity<TextareaState> {
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(2, 8)
            .placeholder("Comment")
            .submit_on_enter(true)
            .default_value(typed)
    });
    cx.subscribe_at(&input, window, |app, _, ev: &InputEvent, window, cx| {
        if let InputEvent::PressEnter { shift: false, .. } = ev {
            app.add_comment(window, cx);
        }
    })
    .detach();
    input
}

/// A message of the user: what was typed, and under it the comments that came with it. `draw`
/// makes an element of each of its texts.
pub(crate) fn said(
    text: &str,
    pal: &Palette,
    draw: impl FnOnce(&[String]) -> Vec<AnyElement>,
) -> Vec<Div> {
    let (typed, comments) = split(text);
    let has_typed = !typed.is_empty();
    let mut drawn = draw(&parts(typed, &comments)).into_iter();
    let typed = has_typed.then(|| div().children(drawn.next()));
    let comments = comments.into_iter().zip(drawn).map(|(c, text)| {
        div()
            .mt(px(6.))
            .pl(px(8.))
            .border_l_2()
            .border_color(pal.primary)
            .child(
                div()
                    .font_family(theme::mono())
                    .text_size(px(theme::text::XS))
                    .text_color(pal.muted_fg)
                    .child(place(&c)),
            )
            .child(text)
    });
    typed.into_iter().chain(comments).collect()
}

impl BunshnApp {
    /// Open an empty comment on some lines, for the next message of the open thread.
    pub(crate) fn start_comment(
        &mut self,
        tool: PanelTab,
        c: Comment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(to) = self.unsent.to.clone() {
            self.write_comment(to, tool, c, None, window, cx);
        }
    }

    /// The open comment is about these lines instead.
    pub(crate) fn move_comment(&mut self, c: Comment, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.review.draft {
            Some(d) => {
                d.comment = c;
                d.input.update(cx, |i, cx| i.focus(window, cx));
                cx.notify();
            }
            None => self.start_comment(PanelTab::Diff, c, window, cx),
        }
    }

    /// Before `tool` is drawn in `window`: a comment written under it has its box there. One
    /// whose tool is out of sight goes on under this one.
    pub(crate) fn comment_house(
        &mut self,
        tool: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = window.window_handle();
        let Some(d) = &self.review.draft else { return };
        let its = matches!(tool, PanelTab::Diff | PanelTab::Files)
            && self.unsent.to.as_ref() == Some(&d.to)
            && (d.tool == tool || !self.in_sight(d.tool));
        if !its || (d.tool, d.window) == (tool, here) {
            return;
        }
        let moved = d.window != here;
        let old = d.input.read(cx);
        let (typed, picked) = (old.value(), old.selected_range());
        let input = moved.then(|| {
            let input = comment_box(typed, window, cx);
            input.update(cx, |i, cx| i.set_selected_range(picked, cx));
            input
        });
        if let Some(d) = &mut self.review.draft {
            (d.tool, d.window) = (tool, here);
            d.input = input.unwrap_or_else(|| d.input.clone());
        }
    }

    fn write_comment(
        &mut self,
        to: MessageTo,
        tool: PanelTab,
        comment: Comment,
        was: Option<Comment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keep_comment(cx);
        let input = comment_box(comment.text.clone().into(), window, cx);
        input.update(cx, |i, cx| {
            let end = comment.text.len();
            i.set_selected_range(end..end, cx);
            i.focus(window, cx);
        });
        self.review.draft = Some(Draft {
            to,
            comment,
            was,
            input,
            tool,
            window: window.window_handle(),
        });
        cx.notify();
    }

    /// Close the open comment. What was written becomes a chip; nothing written changes nothing.
    pub(crate) fn keep_comment(&mut self, cx: &App) {
        let Some(to) = self.review.draft.as_ref().map(|d| d.to.clone()) else {
            return;
        };
        let list = self.review.with_draft(&to, cx);
        self.review.draft = None;
        self.review.put(&to, list);
    }

    /// Whether the comment being written is `to`'s and has the keyboard.
    pub(crate) fn commenting_on(&self, to: &MessageTo, window: &Window, cx: &App) -> bool {
        (self.review.draft.as_ref())
            .is_some_and(|d| d.to == *to && d.input.focus_handle(cx).is_focused(window))
    }

    fn add_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.review.draft.as_ref().map(|d| d.to.clone());
        self.keep_comment(cx);
        self.after_comment(to, window, cx);
    }

    fn leave_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.review.draft.take().map(|d| d.to);
        self.after_comment(to, window, cx);
    }

    fn after_comment(
        &mut self,
        to: Option<MessageTo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.in_main_window(window) {
            match to {
                Some(to) => self.focus_box(&to, window, cx),
                None => self.input.update(cx, |i, cx| i.focus(window, cx)),
            }
        } else {
            window.blur(cx);
        }
        cx.notify();
    }

    /// Change a chip, with its lines in view.
    fn edit_comment(
        &mut self,
        to: &MessageTo,
        c: Comment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One for a sub-thread is written in its chat.
        let mut tool = PanelTab::Thread;
        if self.unsent.to.as_ref() == Some(to) {
            let in_diff = self.diff_open() && self.diff.files.iter().any(|f| f.path == c.path);
            if in_diff || c.old {
                tool = PanelTab::Diff;
                if !in_diff || !self.at_home(tool, window, cx) {
                    self.set_panel_tab(tool, window, cx);
                }
                self.diff.reveal(&c, self.settings.diff_split);
            } else {
                tool = PanelTab::Files;
                self.open_file_at(c.path.clone(), c.first - 1, 0, window, cx);
            }
        }
        let to = to.clone();
        self.in_tool(tool, window, cx, move |app, window, cx| {
            app.write_comment(to, tool, c.clone(), Some(c), window, cx)
        });
    }

    /// The comments that go with the next message: click to change one, x to remove it.
    pub(crate) fn render_comments(&self, to: &MessageTo, cx: &mut Context<Self>) -> Option<Div> {
        let list = Some(self.review.of(to)).filter(|l| !l.is_empty())?;
        let pal = theme::palette(cx);
        let chips = list.iter().enumerate().map(|(ix, c)| {
            let text = if c.page {
                c.code.join("\n")
            } else {
                c.text.clone()
            };
            let first = text.lines().next().unwrap_or_default();
            let mut label: String = first.chars().take(40).collect();
            if label.len() < text.len() {
                label.push('…');
            }
            let (edit, gone) = ((to.clone(), c.clone()), (to.clone(), c.clone()));
            div()
                .flex()
                .items_center()
                .max_w_full()
                .rounded(px(8.))
                .border_1()
                .border_color(pal.border)
                .child(
                    Button::new(("comment", ix))
                        .ghost()
                        .xsmall()
                        .icon(icon(if c.page { "globe" } else { "message-square" }))
                        .label(format!("{}  {label}", place(c)))
                        .tooltip(match c.page {
                            true => format!("{}\n{text}", c.path),
                            false => format!("{}:{}\n{text}", c.path, c.lines()),
                        })
                        // The page's words are not the user's to change.
                        .when(!c.page, |b| {
                            b.on_click(cx.listener(move |app, _, window, cx| {
                                app.edit_comment(&edit.0, edit.1.clone(), window, cx)
                            }))
                        }),
                )
                .child(
                    Button::new(("comment-x", ix))
                        .ghost()
                        .xsmall()
                        .icon(icon("x"))
                        .tooltip(if c.page {
                            "Remove error"
                        } else {
                            "Remove comment"
                        })
                        .on_click(cx.listener(move |app, _, _, cx| {
                            let (to, c) = &gone;
                            let mut list = app.review.of(to).to_vec();
                            list.retain(|o| o != c);
                            app.review.put(to, list);
                            cx.notify();
                        })),
                )
        });
        Some(div().flex().flex_wrap().gap(px(4.)).children(chips))
    }

    /// The box in which a comment for `to` is written.
    pub(crate) fn render_comment_editor(
        &self,
        to: &MessageTo,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let d = self.review.draft.as_ref().filter(|d| d.to == *to)?;
        let pal = theme::palette(cx);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .capture_action(cx.listener(|app, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    app.leave_comment(window, cx)
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(theme::mono())
                                .text_size(px(theme::text::SM))
                                .text_color(pal.muted_fg)
                                .child(format!("{}:{}", d.comment.path, d.comment.lines()))
                                .when(d.comment.old, |e| e.child(" (old)")),
                        )
                        .child(
                            Button::new("comment-cancel")
                                .ghost()
                                .xsmall()
                                .icon(icon("x"))
                                .tooltip("Discard")
                                .on_click(
                                    cx.listener(|app, _, window, cx| app.leave_comment(window, cx)),
                                ),
                        )
                        .child(
                            Button::new("comment-add")
                                .primary()
                                .xsmall()
                                .label("Comment")
                                .on_click(
                                    cx.listener(|app, _, window, cx| app.add_comment(window, cx)),
                                ),
                        ),
                )
                .child(Textarea::new(&d.input)),
        )
    }

    /// The same, under the diff or the file: `tool`.
    pub(crate) fn render_comment_dock(
        &self,
        tool: PanelTab,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.review.draft.as_ref().filter(|d| d.tool == tool)?;
        let to = self.unsent.to.as_ref()?;
        let editor = self.render_comment_editor(to, cx)?;
        let dock = editor.flex_none().px_4().py_2();
        Some(dock.border_t_1().border_color(pal.border))
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        ApprovalId, DiffLineKind, DiffScope, FileDiff, FileStatus, GitStatus, Hunk, Request,
        Response, ThreadId, ThreadStatus, TurnId, TurnInfo,
    };
    use gpui_kit::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

    use super::*;
    // Not the one of gpui, which would expand to itself.
    use crate::diff::View;
    use crate::{drawn, net::Cmd};
    use core::prelude::v1::test;

    fn line(kind: DiffLineKind, old: u32, new: u32, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_line: (old > 0).then_some(old),
            new_line: (new > 0).then_some(new),
            text: text.into(),
        }
    }

    fn file() -> FileDiff {
        use DiffLineKind::*;
        FileDiff {
            path: "src/a.rs".into(),
            old_path: None,
            status: FileStatus::Modified,
            additions: 2,
            deletions: 1,
            binary: false,
            truncated: false,
            hunks: vec![Hunk {
                header: "@@ -7,3 +7,4 @@".into(),
                old_start: 7,
                new_start: 7,
                lines: vec![
                    line(Context, 7, 7, "one"),
                    line(Del, 8, 0, "two"),
                    line(Add, 0, 8, "TWO"),
                    line(Add, 0, 9, "more"),
                    line(Context, 9, 10, "three"),
                ],
            }],
        }
    }

    /// Two threads, the first open with a diff beside it, and what is asked of the server.
    fn window(
        cx: &mut TestAppContext,
    ) -> (
        Entity<BunshnApp>,
        async_channel::Receiver<Cmd>,
        &mut VisualTestContext,
    ) {
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded();
        cx.simulate_resize(size(px(1400.), px(900.)));
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.threads = vec![drawn::working(1), drawn::working(2)].into();
            for t in &mut app.threads {
                t.status = ThreadStatus::Idle;
            }
            app.select(ThreadId("t1".into()), window, cx);
            app.settings.places = crate::place::Places::docked(&[PanelTab::Diff]);
        });
        show(&app, false, cx);
        (app, asked, cx)
    }

    fn show(app: &Entity<BunshnApp>, split: bool, cx: &mut VisualTestContext) {
        app.update(cx, |app, cx| {
            app.settings.diff_split = split;
            app.diff.files = vec![file()];
            app.diff.scope = Some(DiffScope::Thread);
            app.diff.layout(split);
            cx.notify();
        });
        draw(cx);
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// Press beside row `from`, move to row `to` and let go. `x`: from the left of the diff.
    fn drag(
        app: &Entity<BunshnApp>,
        rows: (usize, usize),
        x: f32,
        keys: Modifiers,
        cx: &mut VisualTestContext,
    ) {
        let at = |ix: usize, cx: &mut VisualTestContext| {
            let b = app.read_with(cx, |app, _| app.diff.list.bounds_for_item(ix).unwrap());
            point(b.left() + px(x), b.center().y)
        };
        let (from, to) = (at(rows.0, cx), at(rows.1, cx));
        cx.simulate_mouse_down(from, MouseButton::Left, keys);
        draw(cx);
        cx.simulate_mouse_move(to, MouseButton::Left, keys);
        cx.simulate_mouse_up(to, MouseButton::Left, keys);
        draw(cx);
    }

    fn typed(app: &Entity<BunshnApp>, id: &str, cx: &mut VisualTestContext) -> String {
        let to = MessageTo::Thread(ThreadId(id.into()));
        app.read_with(cx, |app, cx| app.typed(&to, cx).text)
    }

    fn sent(asked: &async_channel::Receiver<Cmd>) -> Vec<Request> {
        std::iter::from_fn(|| asked.try_recv().ok())
            .map(|c| {
                // Never answered, but not lost: the notice about that needs a part of the window
                // that tests lack.
                std::mem::forget(c.reply);
                c.req
            })
            .collect()
    }

    #[gpui_kit::test]
    fn picked_lines_become_a_comment_of_the_next_message(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        // Rows 0 and 1 are the file and the hunk.
        drag(&app, (3, 5), 30., Modifiers::none(), cx);
        cx.simulate_input("Why both?");
        cx.simulate_keystrokes("enter");
        draw(cx);
        let mut first = Comment::new(
            "src/a.rs",
            8..=9,
            false,
            vec!["-two".into(), "+TWO".into(), "+more".into()],
        );
        first.text = "Why both?".into();
        assert_eq!(typed(&app, "t1", cx), join("", &[first.clone()]));

        // One line, then more of them with Shift, while the comment is open.
        drag(&app, (3, 3), 30., Modifiers::none(), cx);
        cx.simulate_input("Keep");
        drag(&app, (2, 2), 30., Modifiers::shift(), cx);
        cx.simulate_input(" it");
        // Not finished, and still there when the thread is left and opened again.
        app.update_in(cx, |app, window, cx| {
            app.select(ThreadId("t2".into()), window, cx)
        });
        assert_eq!(typed(&app, "t2", cx), "");
        app.update_in(cx, |app, window, cx| {
            app.select(ThreadId("t1".into()), window, cx)
        });
        let mut second = Comment::new("src/a.rs", 7..=7, false, vec![" one".into(), "-two".into()]);
        second.text = "Keep it".into();
        let both = [first.clone(), second.clone()];
        assert_eq!(typed(&app, "t1", cx), join("", &both));

        // A chip that is opened again changes in its place.
        let to = MessageTo::Thread(ThreadId("t1".into()));
        app.update_in(cx, |app, window, cx| {
            app.edit_comment(&to, first.clone(), window, cx)
        });
        draw(cx);
        let all = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        cx.simulate_keystrokes(all);
        cx.simulate_input("Why?");
        cx.simulate_keystrokes("enter");
        first.text = "Why?".into();
        let both = [first, second];
        let _ = sent(&asked);
        // Nothing is sent until the message is.
        app.update_in(cx, |app, window, cx| {
            app.input
                .update(cx, |i, cx| i.set_value("Look", window, cx));
            app.enter(window, cx);
        });
        let prompts: Vec<_> = sent(&asked)
            .into_iter()
            .filter(|r| matches!(r, Request::SendPrompt { .. }))
            .collect();
        let want = Request::SendPrompt {
            thread_id: ThreadId("t1".into()),
            text: join("Look", &both),
        };
        assert_eq!(prompts, [want]);
        assert_eq!(typed(&app, "t1", cx), "");
    }

    #[gpui_kit::test]
    fn a_side_of_the_split_view_is_picked_alone(cx: &mut TestAppContext) {
        let (app, _asked, cx) = window(cx);
        show(&app, true, cx);
        let open = |cx: &mut VisualTestContext| {
            app.read_with(cx, |app, _| {
                let c = &app.review.draft.as_ref().unwrap().comment;
                (c.old, c.lines(), c.code.clone())
            })
        };
        // Rows: 2 both, 3 changed, 4 added, 5 both.
        drag(&app, (2, 3), 20., Modifiers::none(), cx);
        let old = vec![" one".to_owned(), "-two".to_owned()];
        assert_eq!(open(cx), (true, "7-8".into(), old));
        let half = app.read_with(cx, |app, _| app.diff.list.viewport_bounds().size.width) / 2.;
        drag(&app, (3, 5), f32::from(half) + 20., Modifiers::none(), cx);
        let new = ["+TWO", "+more", " three"].map(str::to_owned).to_vec();
        assert_eq!(open(cx), (false, "8-10".into(), new));
        cx.simulate_keystrokes("escape");
        assert!(app.read_with(cx, |app, _| app.review.draft.is_none()));
        assert_eq!(typed(&app, "t1", cx), "");
    }

    /// A crash leaves what was written so far as a comment of the message.
    #[gpui_kit::test]
    fn a_comment_that_is_being_written_is_saved(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        let to = MessageTo::Thread(ThreadId("t1".into()));
        app.update_in(cx, |app, _, _| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
        });
        let saved = |cx: &mut VisualTestContext| {
            app.update(cx, |app, cx| app.save_unsent(cx));
            let all = sent(&asked).into_iter().filter_map(|r| match r {
                Request::SetUnsent(u) if u.to == to => Some(u),
                _ => None,
            });
            all.collect::<Vec<_>>().pop()
        };
        let arrives = |u: &bunshn_protocol::Unsent, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.unsent_changed(u.clone(), false, window, cx)
            });
        };
        let writing = |cx: &mut VisualTestContext| {
            app.read_with(cx, |app, cx| {
                let c = app.review.draft.as_ref()?.written(cx)?;
                Some((c.text, app.review.of(&to).len()))
            })
        };
        drag(&app, (3, 3), 30., Modifiers::none(), cx);
        cx.simulate_input("Why bo");
        let mut u = saved(cx).expect("it is saved");
        let comments = split(&u.text).1;
        assert_eq!((comments.len(), comments[0].text.as_str()), (1, "Why bo"));
        // The server has it, and another device adds words: it is still being written, once.
        arrives(&u, cx);
        u.text = join("Look", &comments);
        arrives(&u, cx);
        assert_eq!(writing(cx), Some(("Why bo".into(), 0)));
        assert_eq!(typed(&app, "t1", cx), "Look");
        assert_eq!(saved(cx), None);
        // Finished, it is one comment.
        cx.simulate_input("th?");
        cx.simulate_keystrokes("enter");
        let mut done = comments[0].clone();
        done.text = "Why both?".into();
        let u = saved(cx).expect("the end of it is saved");
        assert_eq!(u.text, join("Look", &[done.clone()]));
        arrives(&u, cx);
        // One that is changed and then left stays as it was.
        app.update_in(cx, |app, window, cx| {
            app.edit_comment(&to, done.clone(), window, cx)
        });
        draw(cx);
        cx.simulate_input(" Or");
        let changed = saved(cx).expect("the change is saved");
        arrives(&changed, cx);
        assert_eq!(split(&changed.text).1[0].text, "Why both? Or");
        cx.simulate_keystrokes("escape");
        assert_eq!(saved(cx).map(|u| u.text), Some(u.text.clone()));
        arrives(&u, cx);
        // Sent from another device, it is not here any more.
        drag(&app, (3, 3), 30., Modifiers::none(), cx);
        cx.simulate_input("More");
        let more = saved(cx).expect("saved");
        arrives(&more, cx);
        arrives(&bunshn_protocol::Unsent::nothing(to.clone()), cx);
        assert_eq!(writing(cx), None);
        assert_eq!(typed(&app, "t1", cx), "");
    }

    /// The diff is read again whenever its tab opens, and the answer can come during a drag.
    #[gpui_kit::test]
    fn an_answer_during_a_drag_ends_it_only_if_the_diff_changed(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        app.update(cx, |app, _| app.diff.view = View::Uncommitted);
        let drag_over = |now: FileDiff, cx: &mut VisualTestContext| {
            show(&app, false, cx);
            let _ = sent(&asked);
            app.update(cx, |app, cx| app.refresh_diff(cx));
            let b = app.read_with(cx, |app, _| app.diff.list.bounds_for_item(3).unwrap());
            let at = point(b.left() + px(30.), b.center().y);
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            let cmd = asked.try_recv().expect("a request");
            cmd.reply.try_send(Ok(Response::Diff(vec![now]))).unwrap();
            draw(cx);
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            app.update(cx, |app, _| app.review.draft.take().is_some())
        };
        assert!(drag_over(file(), cx));
        let mut other = file();
        other.hunks[0].lines.remove(1);
        assert!(!drag_over(other, cx));
    }

    /// Two texts put together, as after a message that could not be sent, keep their comments.
    #[gpui_kit::test]
    fn a_message_that_comes_back_brings_its_comments(cx: &mut TestAppContext) {
        let (app, _asked, cx) = window(cx);
        let mut c = Comment::new("a", 1..=1, false, Vec::new());
        c.text = "x".into();
        let list = [c];
        app.update_in(cx, |app, window, cx| {
            app.input
                .update(cx, |i, cx| i.set_value("since", window, cx));
            let lost = crate::unsent::message(ThreadId("t1".into()), join("lost", &list));
            app.restore(lost, window, cx);
            assert_eq!(app.input.read(cx).value(), "lost\nsince");
        });
        assert_eq!(typed(&app, "t1", cx), join("lost\nsince", &list));
    }

    /// A draft can have both, also while another thread is open.
    #[gpui_kit::test]
    fn a_draft_keeps_its_comments_and_its_files(cx: &mut TestAppContext) {
        let (app, _asked, cx) = window(cx);
        let mut c = Comment::new("a", 1..=1, false, Vec::new());
        c.text = "x".into();
        let text = join("look", &[c]);
        let sent = bunshn_protocol::with_attachments(&["/d/1/b.txt".into()], &text);
        let u = crate::unsent::message(ThreadId("t1".into()), sent);
        assert_eq!((u.text.as_str(), u.files.len()), (text.as_str(), 1));
        app.update_in(cx, |app, window, cx| app.restore(u.clone(), window, cx));
        for open in ["t1", "t2", "t1"] {
            app.update_in(cx, |app, window, cx| {
                app.select(ThreadId(open.into()), window, cx);
                let now = app.typed(&u.to, cx);
                assert_eq!((&now.text, &now.files), (&u.text, &u.files), "{open}");
            });
        }
    }

    #[gpui_kit::test]
    fn comments_alone_do_not_deny_what_the_agent_asks(cx: &mut TestAppContext) {
        use crate::timeline::{ApprovalItem, Item};
        let (app, asked, cx) = window(cx);
        let to = MessageTo::Thread(ThreadId("t1".into()));
        let mut c = Comment::new("a", 1..=1, false, Vec::new());
        c.text = "x".into();
        app.update(cx, |app, cx| {
            app.threads[0].status = ThreadStatus::NeedsYou;
            app.review.put(&to, vec![c]);
            app.tl.items.push(Item::Approval(ApprovalItem::new(
                ApprovalId("q".into()),
                None,
                "Bash".into(),
                "ls".into(),
                "{}".into(),
            )));
            app.sync_timeline(false);
            cx.notify();
        });
        draw(cx);
        draw(cx);
        std::thread::sleep(std::time::Duration::from_millis(750));
        let _ = sent(&asked);
        app.update_in(cx, |app, window, cx| {
            assert!(app.ask_seen(window, cx));
            app.enter(window, cx)
        });
        let sent = sent(&asked);
        assert!(
            matches!(
                &sent[..],
                [Request::AnswerApproval {
                    decision: bunshn_protocol::ApprovalDecision::AllowOnce,
                    ..
                }]
            ),
            "{sent:?}"
        );
        app.read_with(cx, |app, _| assert_eq!(app.review.of(&to).len(), 1));
    }

    fn status() -> GitStatus {
        GitStatus {
            branch: Some("work".into()),
            upstream: None,
            ahead: 0,
            behind: 0,
            dirty_files: Vec::new(),
            is_worktree: false,
            remote_url: None,
            default_branch: Some("main".into()),
        }
    }

    fn diffs(asked: &async_channel::Receiver<Cmd>) -> Vec<DiffScope> {
        let scope = |r| match r {
            Request::GetDiff { scope, .. } => Some(scope),
            _ => None,
        };
        sent(asked).into_iter().filter_map(scope).collect()
    }

    #[gpui_kit::test]
    fn a_scope_of_git_is_asked_for_again_when_the_checkout_changes(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        let _ = sent(&asked);
        app.update_in(cx, |app, window, cx| {
            app.set_diff_view(View::Uncommitted, window, cx);
            assert!(
                app.diff.files.is_empty(),
                "the other scope's changes are gone"
            );
        });
        assert_eq!(diffs(&asked), [DiffScope::Uncommitted]);
        let status = status();
        let env = app.read_with(cx, |app, _| app.envs[0].cfg.id.clone());
        app.update_in(cx, |app, window, cx| {
            let changed = bunshn_protocol::Event::GitStatusChanged {
                thread_id: ThreadId("t1".into()),
                status,
            };
            app.apply(env, crate::net::NetEvent::Event(changed), window, cx);
        });
        assert_eq!(diffs(&asked), [DiffScope::Uncommitted]);
        app.update_in(cx, |app, window, cx| {
            app.set_diff_view(View::Base, window, cx);
            app.pick_diff_base("dev", cx);
        });
        let base = |b: Option<&str>| DiffScope::Base(b.map(str::to_owned));
        assert_eq!(diffs(&asked), [base(None), base(Some("dev"))]);
        draw(cx);
    }

    #[gpui_kit::test]
    fn a_hunk_goes_back_and_a_refusal_shows_the_file_as_it_is(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        let answer = |reply: Result<Response, String>, cx: &mut VisualTestContext| {
            let _ = sent(&asked);
            app.update_in(cx, |app, window, cx| app.revert_hunk(0, 0, window, cx));
            let cmd = asked.try_recv().expect("a request");
            let want = file().hunks.remove(0);
            let Request::RevertHunk { path, hunk, .. } = &cmd.req else {
                panic!("{:?}", cmd.req)
            };
            assert_eq!((path.as_str(), hunk), ("src/a.rs", &want));
            cmd.reply.try_send(reply).expect("someone waits");
            cx.run_until_parked();
            diffs(&asked).len()
        };
        // Checkpoints still list it, so it is only marked.
        assert_eq!(answer(Ok(Response::Ok), cx), 0);
        assert!(app.read_with(cx, |app, _| app.diff.took_back()));
        app.update(cx, |app, _| {
            app.diff.forget_reverts();
            app.turns = vec![TurnInfo {
                turn_id: TurnId("u".into()),
                thread_id: ThreadId("t1".into()),
                started_at: 0,
                finished_at: Some(1),
                ok: Some(true),
                has_checkpoint: true,
                reverted: false,
                files_changed: 1,
                additions: 2,
                deletions: 1,
                usage: None,
            }];
            app.diff.view = View::Thread;
        });
        assert_eq!(answer(Err("changed".into()), cx), 1);
        app.read_with(cx, |app, _| {
            assert!(!app.diff.took_back());
            assert_eq!(app.error.as_deref(), Some("changed"));
        });
    }

    #[gpui_kit::test]
    fn the_commit_dialog_asks_for_the_hunks(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        let id = ThreadId("t1".into());
        let _ = sent(&asked);
        let view = app.update_in(cx, |app, window, cx| {
            app.git.insert(id.clone(), status());
            app.commit_view(id, window, cx)
        });
        let cmd = asked.try_recv().expect("a request");
        let scope = DiffScope::Uncommitted;
        assert!(matches!(&cmd.req, Request::GetDiff { scope: s, .. } if *s == scope));
        cmd.reply
            .try_send(Ok(Response::Diff(vec![file()])))
            .unwrap();
        cx.run_until_parked();
        // It changed after the status was read, which had nothing.
        let paths = view.unwrap().read_with(cx, |v, _| v.paths());
        assert_eq!(paths, ["src/a.rs"]);
    }
}
