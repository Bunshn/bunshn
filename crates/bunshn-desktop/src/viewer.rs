//! What is shown large, over a whole window: a diagram or a picture. It has the keyboard until it
//! closes, so no key reaches what waits behind it.

use gpui_kit::component::{
    ActiveTheme as _, FocusTrapElement as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;

use crate::windows::KeepWindow as _;
use crate::{BunshnApp, diagram::Drawing, image_view::ImageView, sidebar::icon, theme};

/// From the window's top to the toolbar, and the toolbar's height.
pub(crate) const TOP: f32 = 6.;
pub(crate) const TOOLBAR: f32 = 44.;

pub(crate) enum Shows {
    Diagram(Drawing),
    Picture(Entity<ImageView>),
}

pub(crate) struct Viewer {
    /// The one it is over.
    window: AnyWindowHandle,
    pub(crate) shows: Shows,
    focus: FocusHandle,
    /// What gets the keyboard back.
    before: Option<FocusHandle>,
}

impl BunshnApp {
    /// Before a press moves the keyboard: where it is, for a viewer that the press opens.
    pub(crate) fn note_press(&mut self, window: &Window, cx: &App) {
        self.pressed_from = window.focused(cx);
        self.boards.ring = None;
    }

    pub(crate) fn open_large(&mut self, shows: Shows, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle();
        let pressed = self.pressed_from.take();
        let before = match &self.viewer {
            Some(v) if v.window == here => v.before.clone(),
            _ if window.last_input_was_keyboard() => window.focused(cx),
            _ => pressed,
        };
        self.close_viewer(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.viewer = Some(Viewer {
            window: here,
            shows,
            focus,
            before,
        });
        cx.notify();
    }

    pub(crate) fn close_viewer(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.viewer.take() else { return };
        // A card behind it was in view for nobody.
        self.asked.card.set(None);
        match v.shows {
            Shows::Diagram(drawing) => self.free_drawing(drawing, cx),
            Shows::Picture(_) => self.linked_images.update(cx, |cache, _| cache.pin(None)),
        }
        let (window, focus, before) = (v.window, v.focus, v.before);
        // Its window may be the one at work now.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                if !focus.contains_focused(window, cx) {
                    return;
                }
                match before {
                    Some(before) => window.focus(&before, cx),
                    None => window.blur(cx),
                }
            });
        });
        cx.notify();
    }

    pub(crate) fn viewer_over(&self, at: AnyWindowHandle) -> bool {
        self.viewer.as_ref().is_some_and(|v| v.window == at)
    }

    /// Close it if it is over this window. Whether it was.
    pub(crate) fn close_viewer_in(&mut self, at: AnyWindowHandle, cx: &mut Context<Self>) -> bool {
        let its = self.viewer_over(at);
        if its {
            self.close_viewer(cx);
        }
        its
    }

    /// Whether something lies over this window that a key pressed now is meant for: a dialog, or
    /// what is shown large. No key answers a request behind it.
    pub(crate) fn covered(&self, window: &mut Window, cx: &mut App) -> bool {
        self.viewer_over(window.window_handle()) || window.has_active_dialog(cx)
    }

    /// The keyboard comes back to the viewer, as when the button that had it is gone. A dialog
    /// over the viewer keeps it.
    fn hold_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle();
        if let Some(v) = self.viewer.as_ref().filter(|v| v.window == here)
            && !v.focus.contains_focused(window, cx)
            && !window.has_active_dialog(cx)
        {
            window.focus(&v.focus, cx);
        }
    }

    fn viewer_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if ev.keystroke.key == "escape" {
            self.close_viewer(cx);
        } else if let Some(Shows::Picture(view)) = self.viewer.as_ref().map(|v| &v.shows) {
            view.update(cx, |view, cx| view.key(ev, window, cx));
        }
    }

    pub(crate) fn render_viewer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let here = window.window_handle();
        let v = self.viewer.as_ref().filter(|v| v.window == here)?;
        cx.defer_at(window, Self::hold_keyboard);
        let pal = theme::palette(cx);
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(TOOLBAR))
            .px(px(12.))
            .border_b_1()
            .border_color(pal.border)
            .text_size(px(theme::text::SM))
            .text_color(pal.muted_fg);
        let (toolbar, body) = match &v.shows {
            Shows::Diagram(drawing) => self.render_drawing(drawing, toolbar, window, cx),
            Shows::Picture(view) => self.render_picture(view, toolbar, cx),
        };
        let close = Button::new("viewer-close")
            .icon(icon("x"))
            .ghost()
            .small()
            .tooltip("Close (Esc)")
            .on_click(cx.listener(|app, _, _, cx| app.close_viewer(cx)));
        let dim = if cx.theme().is_dark() { 0.6 } else { 0.35 };
        Some(
            div()
                .id("viewer-scrim")
                .debug_selector(|| "viewer".into())
                .absolute()
                .inset_0()
                .occlude()
                .p(px(24.))
                // Its buttons end above the first notification.
                .pt(px(TOP))
                .bg(hsla(0., 0., 0., dim))
                .on_key_down(cx.listener(Self::viewer_key))
                // It has the keyboard, so Enter and Space click it too.
                .on_click(cx.listener(|app, ev: &ClickEvent, _, cx| {
                    if !ev.is_keyboard() {
                        app.close_viewer(cx)
                    }
                }))
                .child(
                    div()
                        .id("viewer-card")
                        .size_full()
                        .flex()
                        .flex_col()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(pal.border)
                        .bg(pal.background)
                        .overflow_hidden()
                        // Clicks inside stay inside (the scrim closes).
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            toolbar
                                .child(div().debug_selector(|| "viewer-close".into()).child(close)),
                        )
                        .child(body),
                )
                .focus_trap("viewer-trap", &v.focus)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use async_channel::Receiver;
    use bunshn_protocol::{FileText, Request, Response, Role, ThreadId};
    use gpui_kit::{
        AnyWindowHandle, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext,
        point, px, size,
    };

    use super::Shows;
    use crate::linked_image::Source;
    use crate::net::{Cmd, Status};
    use crate::settings::PanelTab;
    use crate::timeline::Item;
    use crate::{BunshnApp, drawn, place, windows};

    const WEB: &str = "https://example.com/a.png";
    const SENT: &str = "/d/shot.png";

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn web() -> Source {
        Source::Web(WEB.parse().unwrap())
    }

    /// The chat with a web picture (loaded or not) and one that the user sent, the keyboard in
    /// the message box, and what goes to the server.
    fn chat(
        loaded: bool,
        cx: &mut TestAppContext,
    ) -> (
        Entity<BunshnApp>,
        Receiver<Cmd>,
        &'static mut VisualTestContext,
    ) {
        let (app, cx) = drawn::main_window(cx);
        cx.simulate_resize(size(px(1400.), px(900.)));
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.envs[0].status = Status::Connected;
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)].into();
            app.threads[0].status = bunshn_protocol::ThreadStatus::Idle;
            app.select(ThreadId("t1".into()), window, cx);
            let sent = bunshn_protocol::with_attachments(&[SENT.into()], "Like this?");
            app.tl.items = vec![
                Item::message(Role::User, sent, 1),
                Item::message(Role::Assistant, format!("Done.\n\n[Page]({WEB})"), 2),
            ];
            app.thumb_for_test(SENT);
            app.sync_timeline(false);
            if loaded {
                app.linked_images
                    .update(cx, |cache, _| cache.put(web(), 3000, 2000));
            }
            app.input.update(cx, |i, cx| i.focus(window, cx));
        });
        draw(cx);
        draw(cx);
        (app, asked, cx)
    }

    fn shown(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> Option<Source> {
        app.read_with(cx, |app, cx| match &app.viewer.as_ref()?.shows {
            Shows::Picture(view) => Some(view.read(cx).source().clone()),
            Shows::Diagram(_) => None,
        })
    }

    fn click(what: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(what).expect(what).center();
        cx.simulate_click(at, Modifiers::default());
        draw(cx);
    }

    fn writes(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> bool {
        app.update_in(cx, |app, window, cx| {
            app.input.read(cx).focus_handle(cx).is_focused(window)
        })
    }

    /// Nothing waits for an answer when the test closes.
    fn end(asked: &Receiver<Cmd>) {
        while let Ok(cmd) = asked.try_recv() {
            std::mem::forget(cmd.reply);
        }
    }

    #[gpui_kit::test]
    fn a_click_opens_a_picture_and_esc_gives_the_keyboard_back(cx: &mut TestAppContext) {
        let (app, asked, cx) = chat(true, cx);
        click("tile", cx);
        assert!(shown(&app, cx) == Some(web()));
        assert!(!writes(&app, cx));
        app.read_with(cx, |app, _| assert!(!app.settings.places.dock_open()));
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(shown(&app, cx).is_none() && writes(&app, cx));

        end(&asked);
        click("sent", cx);
        let sent = Source::Sent(ThreadId("t1".into()), SENT.into());
        assert!(shown(&app, cx) == Some(sent));
        let cmd = asked.try_recv().expect("the whole picture is asked for");
        assert!(matches!(&cmd.req, Request::ReadImage { path, .. } if path == SENT));
        std::mem::forget(cmd.reply);
        // Beside it.
        cx.simulate_click(point(px(8.), px(450.)), Modifiers::default());
        draw(cx);
        assert!(shown(&app, cx).is_none() && writes(&app, cx));
        end(&asked);
    }

    #[gpui_kit::test]
    fn no_key_gets_past_it(cx: &mut TestAppContext) {
        let (app, asked, cx) = chat(true, cx);
        app.update_in(cx, |app, window, cx| {
            app.input
                .update(cx, |i, cx| i.set_value("half a message", window, cx));
        });
        end(&asked);
        click("tile", cx);
        for keys in ["enter", "x", "tab", "tab", "tab", "tab", "shift-tab"] {
            cx.simulate_keystrokes(keys);
            draw(cx);
            let kept = app.update_in(cx, |app, window, cx| {
                let v = app.viewer.as_ref();
                v.is_none_or(|v| v.focus.contains_focused(window, cx))
            });
            assert!(kept, "{keys}");
            if shown(&app, cx).is_none() {
                break;
            }
        }
        assert!(shown(&app, cx).is_some());
        cx.simulate_keystrokes(crate::keymap::Cmd::Palette.defaults()[0]);
        draw(cx);
        app.read_with(cx, |app, cx| {
            assert!(app.palette.is_none());
            assert_eq!(app.input.read(cx).value(), "half a message");
        });
        // The picture's own keys, wherever the keyboard is in it.
        cx.simulate_keystrokes("+");
        draw(cx);
        assert!(cx.debug_bounds("image-fit").is_some());
        cx.simulate_keystrokes("0");
        draw(cx);
        assert!(cx.debug_bounds("image-fit").is_none());
        let sends = |c: Cmd| {
            let sends = matches!(c.req, Request::SendPrompt { .. });
            std::mem::forget(c.reply);
            sends
        };
        assert!(!std::iter::from_fn(|| asked.try_recv().ok()).any(sends));
    }

    #[gpui_kit::test]
    fn a_web_picture_waits_for_load_image(cx: &mut TestAppContext) {
        let (app, asked, cx) = chat(false, cx);
        let at = cx.debug_bounds("linked-image").expect("a tile");
        cx.simulate_click(at.origin + point(px(12.), px(12.)), Modifiers::default());
        draw(cx);
        assert!(shown(&app, cx).is_none());
        app.read_with(cx, |app, cx| {
            assert!(app.linked_images.read(cx).state(&web()).is_none());
        });
        end(&asked);
    }

    #[gpui_kit::test]
    fn a_live_page_does_not_cover_it(cx: &mut TestAppContext) {
        let (app, asked, cx) = chat(true, cx);
        app.update_in(cx, |app, window, cx| {
            app.preview = true;
            app.set_panel_tab(PanelTab::Preview, window, cx);
            assert!(app.preview_seen(window, cx));
            app.open_picture(web(), window, cx);
            assert!(!app.preview_seen(window, cx));
            assert!(app.preview, "it goes on");
        });
        end(&asked);
    }

    /// A picture in a document, beside the chat and in a window of its own.
    #[gpui_kit::test]
    fn a_picture_in_a_document_opens_over_the_window_it_is_in(cx: &mut TestAppContext) {
        // A click reads the file again, in a thread of its own.
        cx.executor().allow_parking();
        for opens in [place::Opens::Dock, place::Opens::Windows] {
            // Markdown, and the HTML that READMEs use.
            let text = match opens {
                place::Opens::Dock => "![Plan](a.png) is the plan",
                _ => "<p><img src=\"a.png\" alt=\"Plan\"></p>",
            };
            let (app, asked, cx) = chat(true, cx);
            let main = app.read_with(cx, |app, _| app.main);
            app.update_in(cx, |app, window, cx| {
                app.set_opens(opens, cx);
                let root = app.image_workspace();
                let source = Source::from_link("docs/a.png", root.as_deref()).unwrap();
                app.linked_images
                    .update(cx, |cache, _| cache.put(source, 400, 300));
                app.open_file_at("docs/a.md".into(), 0, 0, window, cx);
            });
            for _ in 0..3 {
                draw(cx);
                while let Ok(cmd) = asked.try_recv() {
                    let answer = match &cmd.req {
                        Request::ListDir { .. } => Response::Dir(vec![]),
                        Request::ReadFile { path, .. } => Response::File(FileText {
                            path: path.clone(),
                            size: 9,
                            text: Some(text.into()),
                            truncated: false,
                            version: None,
                        }),
                        _ => {
                            std::mem::forget(cmd.reply);
                            continue;
                        }
                    };
                    let _ = cmd.reply.try_send(Ok(answer));
                }
            }
            let home = app.read_with(cx, |app, cx| app.window_of(PanelTab::Files, cx).unwrap());
            assert_eq!(home == main, opens == place::Opens::Dock);
            let its = |cx: &mut VisualTestContext| {
                VisualTestContext::from_window(home, &cx.cx.clone()).into_mut()
            };
            let there = its(cx);
            draw(there);
            let page = there.debug_bounds("file-page").expect("a page");
            let before = keyboards(cx);
            there.simulate_click(page.origin + point(px(60.), px(60.)), Modifiers::default());
            draw(there);
            let name = |s: Option<Source>| s.map(|s| s.location().replace('\\', "/"));
            assert_eq!(name(shown(&app, cx)).as_deref(), Some("docs/a.png"));
            app.read_with(cx, |app, _| assert!(app.viewer_over(home)));
            there.simulate_keystrokes("escape");
            draw(there);
            assert!(shown(&app, cx).is_none());
            assert_eq!(keyboards(cx), before);
            end(&asked);
        }
    }

    /// The window in front, and what has the keyboard in each.
    fn keyboards(
        cx: &mut VisualTestContext,
    ) -> Vec<(AnyWindowHandle, bool, Option<gpui_kit::FocusHandle>)> {
        let all = cx.windows();
        let of = |w: AnyWindowHandle| {
            let at = w.update(cx, |_, window, cx| {
                (w, window.is_window_active(), window.focused(cx))
            });
            at.unwrap()
        };
        all.into_iter().map(of).collect()
    }

    #[gpui_kit::test]
    fn commands_do_nothing_behind_it_and_one_from_elsewhere_closes_it(cx: &mut TestAppContext) {
        use crate::keymap::Cmd::{MoveTool, Palette};
        let (app, asked, cx) = chat(true, cx);
        app.update_in(cx, |app, window, cx| {
            app.pick_tab(PanelTab::Files, window, cx);
            app.pick_tab(PanelTab::Diff, window, cx);
            app.run(MoveTool, window, cx);
        });
        draw(cx);
        let tool = app.read_with(cx, |app, cx| app.window_of(PanelTab::Diff, cx).unwrap());
        app.update_in(cx, |app, window, cx| {
            assert!(app.window_of(PanelTab::Diff, cx) != Some(app.main));
            app.open_picture(web(), window, cx);
            app.run(MoveTool, window, cx);
        });
        draw(cx);
        app.read_with(cx, |app, cx| {
            assert!(app.window_of(PanelTab::Files, cx) == Some(app.main));
            assert!(app.viewer_over(app.main));
        });
        // From the tool's window, the palette of the main one.
        let run = |cx: &mut VisualTestContext| {
            tool.update(cx, |_, window, cx| {
                app.update(cx, |app, cx| app.run(Palette, window, cx));
            })
            .unwrap();
            draw(cx);
        };
        run(cx);
        app.read_with(cx, |app, _| {
            assert!(app.viewer.is_none() && app.palette.is_some())
        });
        app.update_in(cx, |app, window, cx| app.close_palette(window, cx));
        // Over the tool's own window it stays, and so does the main one.
        tool.update(cx, |_, window, cx| {
            window.activate_window();
            app.update(cx, |app, cx| app.open_picture(web(), window, cx));
        })
        .unwrap();
        draw(cx);
        let before = keyboards(cx);
        run(cx);
        assert_eq!(keyboards(cx), before);
        app.read_with(cx, |app, _| {
            assert!(app.viewer_over(tool) && app.palette.is_none())
        });
        // The keyboard comes back to it in this window too.
        tool.update(cx, |_, window, cx| {
            let behind = app.read(cx).boards.focus(PanelTab::Files).clone();
            window.focus(&behind, cx);
        })
        .unwrap();
        let there = VisualTestContext::from_window(tool, &cx.cx.clone()).into_mut();
        draw(there);
        draw(there);
        app.update_in(there, |app, window, cx| {
            let v = app.viewer.as_ref().unwrap();
            assert!(v.focus.contains_focused(window, cx));
        });
        end(&asked);
    }

    #[gpui_kit::test]
    fn no_notification_covers_its_buttons(cx: &mut TestAppContext) {
        use gpui_kit::component::ActiveTheme as _;
        let (_app, asked, cx) = chat(true, cx);
        click("tile", cx);
        let buttons = cx.debug_bounds("viewer-close").expect("a button");
        let first = cx.update(|_, cx| cx.theme().notification.margins.top);
        assert!(buttons.bottom() <= first, "{buttons:?} {first:?}");
        end(&asked);
    }

    #[gpui_kit::test]
    fn it_goes_with_its_window(cx: &mut TestAppContext) {
        let (app, asked, cx) = chat(true, cx);
        app.update_in(cx, |app, window, cx| {
            app.set_opens(place::Opens::Windows, cx);
            app.pick_tab(PanelTab::Files, window, cx);
        });
        draw(cx);
        let home = app.read_with(cx, |app, cx| app.window_of(PanelTab::Files, cx).unwrap());
        let main = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
        let before = main(cx);
        home.update(cx, |_, window, cx| {
            app.update(cx, |app, cx| app.open_picture(web(), window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(main(cx), before, "the main window keeps its keyboard");
        home.update(cx, |_, window, cx| windows::close(window, cx))
            .unwrap();
        draw(cx);
        assert!(shown(&app, cx).is_none());
        end(&asked);
    }
}
