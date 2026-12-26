//! The real window, drawn without a screen or a server.

use bunshn_protocol::{
    DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk, PermissionMode, Project, ProjectId,
    Provider, Thread, ThreadId, ThreadStatus,
};
use gpui_kit::{
    Entity, MouseButton, MouseDownEvent, Pixels, PlatformInput, Point, TestAppContext,
    VisualTestContext, point, px,
};

use crate::settings::{PanelTab, Settings};
use crate::{BunshnApp, theme};

/// The app in a window of its own, connected to nothing.
pub(crate) fn app(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext) {
    let settings = Settings::default();
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::install(&settings, cx);
    });
    // With nobody to hear from it, no network loop starts.
    let (net, closed) = async_channel::unbounded();
    drop(closed);
    let dir = std::env::temp_dir().join("bunshn-no-such-folder");
    let (app, cx) = cx.add_window_view(|window, cx| BunshnApp::new(net, dir, settings, window, cx));
    // Settings are never saved, so a test leaves nothing on the disk. The notice about it needs
    // a part of the window that only the program has.
    app.update(cx, |app, _| {
        app.settings.unread = Some("a test".into());
        app.settings_err_shown.set(true);
    });
    (app, cx)
}

pub(crate) fn working(n: i64) -> Thread {
    Thread {
        id: ThreadId(format!("t{n}")),
        project_id: ProjectId("p".into()),
        title: format!("Thread {n}"),
        created_at: 0,
        updated_at: n,
        status: ThreadStatus::Working,
        provider: Provider::ClaudeCode,
        model: None,
        permission_mode: PermissionMode::Default,
        parent_id: None,
        origin: None,
        workspace: bunshn_protocol::Workspace::Main,
        branch: None,
        pr: None,
        agent: None,
        agent_access: None,
        auto_continue: false,
        archived: false,
        settled_at: None,
        effort: None,
        pinned_at: None,
        tools: None,
    }
}

pub(crate) fn project(id: &str, main_thread: &str) -> Project {
    Project {
        id: ProjectId(id.into()),
        path: format!("/{id}"),
        name: id.into(),
        default_thread_id: ThreadId(main_thread.into()),
        single_thread: false,
        steering: String::new(),
        folders: Vec::new(),
    }
}

#[gpui_kit::test]
fn a_thread_needs_no_project(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        let names = |list: Vec<&Project>| list.iter().map(|p| p.id.0.clone()).collect::<Vec<_>>();
        let id = |t: Option<ThreadId>| t.map(|t| t.0);

        // The first start: "No project" is all there is.
        app.put_project(env.clone(), project("none", ""));
        assert_eq!(app.first_thread(), None);
        app.new_draft_here(window, cx);
        assert_eq!(app.draft.as_ref().unwrap().project_id.0, "none");
        assert!(!app.can_new_worktree(), "there is nothing to branch from");

        // Its newest thread stands for it, never a sub-thread or an archived one.
        app.threads = (1..=4).map(working).collect();
        for t in &mut app.threads {
            t.project_id.0 = "none".into();
        }
        app.threads[2].parent_id = Some(app.threads[0].id.clone());
        app.threads[3].archived = true;
        assert_eq!(id(app.first_thread()).as_deref(), Some("t2"));

        // Behind the projects in the list, before them where a new thread chooses.
        app.put_project(env.clone(), project("a", "main-a"));
        app.put_project(env.clone(), project("b", "main-b"));
        assert_eq!(names(app.projects.iter().collect()), ["a", "b", "none"]);
        assert_eq!(names(app.projects_on(&env)), ["none", "a", "b"]);
        assert_eq!(id(app.first_thread()).as_deref(), Some("main-a"));
        app.draft = None;
        app.new_draft_here(window, cx);
        assert_eq!(app.draft.as_ref().unwrap().project_id.0, "a");
        assert!(app.can_new_worktree());
    });
}

#[gpui_kit::test]
fn the_sidebar_button_always_changes_what_is_shown(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    cx.simulate_resize(gpui_kit::size(px(1000.), px(700.)));
    let mut press = |details: Option<bool>| {
        app.update_in(cx, |app, window, cx| {
            if let Some(open) = details {
                app.settings.details_open = open;
                app.settings.panel_max = false;
                cx.notify();
            } else {
                app.run(crate::keymap::Cmd::ToggleSidebar, window, cx);
            }
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| (app.sidebar_shown, app.settings.details_open))
    };
    assert_eq!(press(Some(false)), (true, false));
    assert_eq!(press(None), (false, false));
    assert_eq!(press(None), (true, false));
    // No room for both: the panel hides the sidebar, and the button brings it back instead.
    assert_eq!(press(Some(true)), (false, true));
    assert_eq!(press(None), (true, false));
}

#[gpui_kit::test]
fn a_long_diff_line_wraps_until_turned_off(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    let line = |text: String| DiffLine {
        kind: DiffLineKind::Add,
        old_line: None,
        new_line: Some(1),
        text,
    };
    let file = FileDiff {
        path: "a.txt".into(),
        old_path: None,
        status: FileStatus::Modified,
        additions: 2,
        deletions: 0,
        binary: false,
        truncated: false,
        hunks: vec![Hunk {
            header: "@@".into(),
            old_start: 1,
            new_start: 1,
            lines: vec![line("short".into()), line("word ".repeat(200))],
        }],
    };
    app.update(cx, |app, _| {
        app.threads = vec![working(1)];
        app.selected = Some(app.threads[0].id.clone());
        app.settings.details_open = true;
        app.settings.panel_tabs = vec![PanelTab::Diff];
        app.settings.panel_tab = PanelTab::Diff;
        app.diff.files = vec![file];
    });
    // The heights of the two lines, below the rows of the file and the hunk.
    let mut heights = |split: bool| {
        app.update(cx, |app, cx| {
            app.diff.layout(split);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        app.read_with(cx, |app, _| {
            [2, 3].map(|ix| app.diff.list.bounds_for_item(ix).unwrap().size.height)
        })
    };
    for split in [false, true] {
        let [short, long] = heights(split);
        assert!(short == px(20.) && long > px(60.), "{short} and {long}");
    }
    app.update_in(cx, |app, window, cx| app.toggle_wrap(window, cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let [short, long] = app.read_with(cx, |app, _| {
        [2, 3].map(|ix| app.diff.list.bounds_for_item(ix).unwrap().size.height)
    });
    assert!(short == long, "{short} and {long}");
}

/// Press the left button. True when the app leaves the press to the system, which on Windows
/// then moves the window (one press) or maximises it (the second).
fn press(cx: &mut VisualTestContext, position: Point<Pixels>, click_count: usize) -> bool {
    let down = MouseDownEvent {
        button: MouseButton::Left,
        position,
        click_count,
        ..Default::default()
    };
    cx.update(|window, cx| {
        window
            .dispatch_event(PlatformInput::MouseDown(down), cx)
            .propagate
    })
}

#[gpui_kit::test]
fn the_window_can_be_dragged_with_and_without_a_thread(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    let long = Thread {
        title: "A long title ".repeat(40),
        ..working(0)
    };
    let mut drag = Default::default();
    for threads in [vec![], vec![long]] {
        app.update(cx, |app, cx| {
            app.settings.details_open = false;
            app.selected = threads.first().map(|t| t.id.clone());
            app.threads = threads;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        drag = cx.debug_bounds("drag").expect("a place to drag by");
        assert!(
            drag.size.width > px(200.) && drag.size.height > px(30.),
            "too small to drag by: {drag:?}"
        );
        // Elsewhere the press starts the move itself, which a test window cannot do.
        if cfg!(windows) {
            assert!(press(cx, drag.center(), 1), "the press must reach Windows");
        }
    }
    // The title is part of that place; a double-click on it renames instead of maximising.
    let title = point(drag.left() + px(20.), drag.center().y);
    assert!(!press(cx, title, 2), "Windows would maximise the window");
    assert!(app.read_with(cx, |app, _| app.renaming));
}

#[gpui_kit::test]
fn a_working_agent_does_not_rebuild_the_window(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    app.update(cx, |app, cx| {
        app.threads = (0..500).map(working).collect();
        cx.notify();
    });
    let asked = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.simulate_next_frame(cx)
    });
    assert_eq!(asked, 0, "something asks for frame after frame");
    app.read_with(cx, |app, _| {
        let built = |ix| app.side_list.bounds_for_item(ix).is_some();
        assert_eq!(app.side_list.item_count(), 500);
        assert!(built(0) && !built(499), "only the rows in sight are built");
    });
}

/// Right-click the sidebar's row `ix`, then choose with the keys.
fn choose(app: &Entity<BunshnApp>, ix: usize, keys: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let row = app.read_with(cx, |app, _| app.side_list.bounds_for_item(ix));
    let at = row.expect("the row is drawn").center();
    cx.simulate_mouse_down(at, MouseButton::Right, Default::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Default::default());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn projects_move_within_their_computer(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    cx.simulate_resize(gpui_kit::size(px(1000.), px(700.)));
    app.update(cx, |app, cx| {
        app.settings.group = crate::settings::Group::Projects;
        let env = app.envs[0].cfg.id.clone();
        for (id, main) in [("a", "t1"), ("b", "t2"), ("none", "")] {
            app.put_project(env.clone(), project(id, main));
        }
        app.put_project("away".into(), project("far", "t3"));
        app.settings.project_order = vec![ProjectId("elsewhere".into())];
        cx.notify();
    });
    let names = |cx: &mut VisualTestContext| {
        app.read_with(cx, |app, _| {
            let names = app.projects.iter().map(|p| p.id.0.clone());
            names.collect::<Vec<_>>().join(" ")
        })
    };
    // "Rename…", "Project folders…", then "Move up": only "b" can.
    choose(&app, 1, "down down down enter", cx);
    assert_eq!(names(cx), "b a none far");
    app.update(cx, |app, cx| {
        for (id, up) in [("b", true), ("a", false), ("far", true), ("none", true)] {
            app.move_project(&ProjectId(id.into()), up, cx);
        }
        // News of a project leaves it in its place; a project of a computer that is away has one.
        app.put_project(app.envs[0].cfg.id.clone(), project("a", "t1"));
        assert_eq!(app.settings.project_order[0].0, "elsewhere");
    });
    assert_eq!(names(cx), "b a none far");
}

#[gpui_kit::test]
fn a_threads_menu_works_on_its_own_row(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    cx.simulate_resize(gpui_kit::size(px(1000.), px(700.)));
    app.update(cx, |app, cx| {
        app.threads = vec![working(1), working(2)];
        app.selected = Some(app.threads[1].id.clone());
        cx.notify();
    });
    // The newest is on top. "Rename…", "Pin to top", then "New sub-thread".
    choose(&app, 1, "down down down enter", cx);
    app.read_with(cx, |app, _| {
        let child = app.draft.as_ref().and_then(|d| d.child.clone());
        let first = ThreadId("t1".into());
        assert_eq!(child, Some(bunshn_protocol::ChildOf::Spawn(first)));
    });
}

/// Files dropped on the composer and a pasted picture are uploaded, go with the message, and
/// come back into the box when it is not sent.
#[gpui_kit::test]
fn dropped_and_pasted_files_go_with_the_message(cx: &mut TestAppContext) {
    use bunshn_protocol::{Attachment, Request, Response};
    use gpui_kit::{ClipboardItem, ExternalPaths, FileDropEvent, Image, ImageFormat};

    let file = std::env::temp_dir().join(format!("bunshn-drop-{}.txt", std::process::id()));
    std::fs::write(&file, "hello").unwrap();
    let (app, cx) = app(cx);
    cx.executor().allow_parking();
    cx.simulate_resize(gpui_kit::size(px(1200.), px(800.)));
    let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].status = crate::net::Status::Connected;
        app.envs[0].cmds = cmds;
        app.put_project(env, project("p", "t1"));
        app.threads = vec![Thread {
            status: ThreadStatus::Idle,
            ..working(1)
        }];
        app.select(ThreadId("t1".into()), window, cx);
        app.input.update(cx, |i, cx| i.focus(window, cx));
        app.loading = false;
        cx.notify();
    });
    cx.run_until_parked();
    // The server's side: the next request of this kind, past the others.
    let next = |cx: &mut VisualTestContext, want: fn(&Request) -> bool| {
        for _ in 0..500 {
            cx.run_until_parked();
            while let Ok(cmd) = asked.try_recv() {
                if want(&cmd.req) {
                    return cmd;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("not asked for");
    };
    let upload = |r: &Request| matches!(r, Request::UploadAttachment { .. });
    let store = |cx: &mut VisualTestContext, cmd: crate::net::Cmd, id: &str| {
        let Request::UploadAttachment { name, data } = cmd.req else {
            unreachable!()
        };
        let a = Attachment {
            id: id.into(),
            name,
            media_type: "text/plain".into(),
            size: data.len() as u64,
        };
        let answer = Ok(Response::Attachment(a.clone()));
        cmd.reply.try_send(answer).unwrap();
        cx.run_until_parked();
        a
    };

    let position = point(px(700.), px(740.));
    let paths = ExternalPaths([file.clone()].into_iter().collect());
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    cx.simulate_event(FileDropEvent::Pending { position });
    cx.simulate_event(FileDropEvent::Submit { position });
    let cmd = next(cx, upload);
    let one = store(cx, cmd, "one");
    assert!(one.name.ends_with(".txt") && one.size == 5);

    let mut png = std::io::Cursor::new(Vec::new());
    let picture = image::DynamicImage::new_rgb8(40, 30);
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let picture = Image::from_bytes(ImageFormat::Png, png.into_inner());
    cx.write_to_clipboard(ClipboardItem::new_image(&picture));
    cx.dispatch_action(gpui_kit::component::input::Paste);
    let cmd = next(cx, upload);
    let two = store(cx, cmd, "two");
    assert_eq!(two.name, "picture.png");

    let to = bunshn_protocol::MessageTo::Thread(ThreadId("t1".into()));
    let typed =
        |cx: &mut VisualTestContext| app.read_with(cx, |app, cx| app.typed(&to, cx).attachments);
    assert_eq!(typed(cx), [one.clone(), two.clone()]);
    app.update_in(cx, |app, window, cx| app.send(window, cx));
    assert!(typed(cx).is_empty());
    let sent = next(cx, |r| matches!(r, Request::SendPrompt { .. }));
    let Request::SendPrompt {
        text, attachments, ..
    } = &sent.req
    else {
        unreachable!()
    };
    assert_eq!((text.as_str(), &attachments[..]), ("", &[one, two][..]));
    sent.reply.try_send(Err("no".into())).unwrap();
    cx.run_until_parked();
    assert_eq!(typed(cx).len(), 2);
    let _ = std::fs::remove_file(file);
}
