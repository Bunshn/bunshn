//! The real window, drawn without a screen or a server.

use bunshn_protocol::{
    DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk, PermissionMode, Project, ProjectId,
    Provider, Thread, ThreadId, ThreadStatus,
};
use gpui_kit::{
    App, AppContext as _, Entity, MouseButton, MouseDownEvent, Pixels, PlatformInput, Point,
    TestAppContext, VisualTestContext, point, px,
};

use crate::settings::{PanelTab, Settings};
use crate::{BunshnApp, theme, windows};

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
    let hears = app.downgrade();
    cx.update(|_, cx| {
        let tell = move |event, cx: &mut gpui_kit::App| {
            let _ = hears.update(cx, |app, cx| app.window_event(event, cx));
        };
        crate::windows::install(Default::default(), tell, cx);
    });
    (app, cx)
}

/// The app as the program opens it: in the main window, and others can open beside it.
pub(crate) fn main_window(
    cx: &mut TestAppContext,
) -> (Entity<BunshnApp>, &'static mut VisualTestContext) {
    let settings = Settings::default();
    let made = std::rc::Rc::new(std::cell::OnceCell::<Entity<BunshnApp>>::new());
    let window = cx.update(|cx| {
        gpui_kit::init(cx);
        theme::install(&settings, cx);
        crate::keymap::bind(&Default::default(), cx);
        let hears = made.clone();
        let tell = move |event, cx: &mut App| {
            if let Some(app) = hears.get() {
                app.update(cx, |app, cx| app.window_event(event, cx));
            }
        };
        windows::install(Default::default(), tell, cx);
        let (net, _) = async_channel::unbounded();
        let dir = std::env::temp_dir().join("bunshn-no-such-folder");
        let options = crate::chrome::window_options();
        windows::open(windows::MAIN, None, options, cx, |window, cx| {
            let app = cx.new(|cx| {
                let mut app = BunshnApp::new(net, dir, settings, window, cx);
                app.settings.unread = Some("a test".into());
                app.settings_err_shown.set(true);
                app
            });
            let _ = made.set(app.clone());
            app
        })
        .unwrap()
    });
    cx.run_until_parked();
    let app = made.get().unwrap().clone();
    (app, VisualTestContext::from_window(window, cx).into_mut())
}

/// The user presses something about the thread "t1", and `answer` to what it asks opens a dialog.
/// That takes the keyboard, unless they write in the message box by then: after going back to it,
/// or as `sends`, when the press was in that box.
pub(crate) fn asks_beside(
    cx: &mut TestAppContext,
    sends: bool,
    press: impl Fn(&mut BunshnApp, &mut gpui_kit::Window, &mut gpui_kit::Context<BunshnApp>),
    answer: impl Fn(&bunshn_protocol::Request) -> Option<bunshn_protocol::Response>,
) {
    use gpui_kit::Focusable as _;
    use gpui_kit::component::WindowExt as _;
    let (app, cx) = main_window(cx);
    let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
    app.update(cx, |app, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = cmds;
        app.put_project(env, project("p", "t1"));
        app.threads = vec![working(1)].into();
        app.threads[0].status = ThreadStatus::Idle;
        app.selected = Some(ThreadId("t1".into()));
        cx.notify();
    });
    let write = |app: &mut BunshnApp, window: &mut gpui_kit::Window, cx: &mut App| {
        app.input.update(cx, |i, cx| i.focus(window, cx));
    };
    for writes in [sends, true] {
        app.update_in(cx, |app, window, cx| write(app, window, cx));
        cx.run_until_parked();
        app.update_in(cx, |app, window, cx| press(app, window, cx));
        cx.run_until_parked();
        if writes && !sends {
            app.update_in(cx, |app, window, cx| write(app, window, cx));
            cx.run_until_parked();
        }
        while let Ok(cmd) = asked.try_recv() {
            match answer(&cmd.req) {
                Some(answer) => _ = cmd.reply.try_send(Ok(answer)),
                None => std::mem::forget(cmd.reply),
            }
            cx.run_until_parked();
        }
        app.update_in(cx, |app, window, cx| {
            assert!(window.has_active_dialog(cx), "it is seen");
            let writing = app.input.read(cx).focus_handle(cx).is_focused(window);
            assert_eq!(writing, writes);
            window.close_all_dialogs(cx);
        });
        cx.run_until_parked();
    }
}

/// The app ends. Not `cx.quit()` in a test: a context made with `into_mut` is freed by that, while
/// it is still in use.
pub(crate) fn quit(cx: &mut VisualTestContext) {
    cx.cx.update(|cx| cx.shutdown());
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
        handoff: None,
        unread_at: None,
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
        actions: Vec::new(),
        setup: Default::default(),
        update_method: Default::default(),
        folders: Vec::new(),
    }
}

/// A new folder for a test's data.
pub(crate) fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("bunshn-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The next start of the app with its data in `dir`, not connected yet, and what it asks.
pub(crate) fn start(
    app: &Entity<BunshnApp>,
    dir: &std::path::Path,
    cx: &mut VisualTestContext,
) -> async_channel::Receiver<crate::net::Cmd> {
    let (cmds, asked) = async_channel::unbounded();
    app.update(cx, |app, _| {
        app.envs[0].cmds = cmds;
        app.load_unsent(dir);
    });
    asked
}

/// The server says what it has, and is there.
pub(crate) fn connect(
    app: &Entity<BunshnApp>,
    unsent: Vec<bunshn_protocol::Unsent>,
    cx: &mut VisualTestContext,
) {
    use crate::net::{NetEvent, Status};
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        let snapshot = bunshn_protocol::Snapshot {
            projects: vec![project("p", "t1")],
            threads: vec![working(1)],
            ..Default::default()
        };
        app.apply(env.clone(), NetEvent::Snapshot(snapshot), window, cx);
        app.apply(env.clone(), NetEvent::Unsent(unsent), window, cx);
        app.apply(env, NetEvent::Status(Status::Connected), window, cx);
    });
    cx.run_until_parked();
}

/// It ends without a word: another start can have its folder.
pub(crate) fn kill(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    app.update(cx, |app, _| app.unsent.store = None);
}

pub(crate) fn cut_off(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
    app.update(cx, |app, _| {
        app.envs[0].status = crate::net::Status::Disconnected("cable".into());
    });
}

/// What it asked of the server since the last look.
fn asked_for(asked: &async_channel::Receiver<crate::net::Cmd>) -> Vec<bunshn_protocol::Request> {
    let all = std::iter::from_fn(|| asked.try_recv().ok());
    // Never answered, but not lost: the notice about that needs a part of the window that tests
    // lack.
    let req = |c: crate::net::Cmd| {
        std::mem::forget(c.reply);
        c.req
    };
    all.map(req).collect()
}

#[gpui_kit::test]
fn text_typed_without_a_connection_outlives_the_app(cx: &mut TestAppContext) {
    use bunshn_protocol::{MessageTo, Request, Unsent};
    let dir = folder("typed-away");
    let to = MessageTo::Thread(ThreadId("t1".into()));
    let text = |t: &str| Unsent {
        text: t.into(),
        ..Unsent::nothing(to.clone())
    };
    let list = dir.join("unsent-here").join("list.json");
    let tick = |app: &Entity<BunshnApp>, cx: &mut VisualTestContext| {
        app.update(cx, |app, cx| app.save_unsent(cx));
        cx.run_until_parked();
    };
    let write = |app: &Entity<BunshnApp>, t: &str, cx: &mut VisualTestContext| {
        app.update_in(cx, |app, window, cx| {
            app.input
                .update(cx, |i, cx| i.set_value(t.to_owned(), window, cx));
        });
    };
    {
        let (app, cx) = app(cx);
        let _asked = start(&app, &dir, cx);
        connect(&app, vec![text("half")], cx);
        write(&app, "half a", cx);
        tick(&app, cx);
        assert!(!list.exists(), "a server that answers has it");
        app.update_in(cx, |app, window, cx| {
            app.unsent_changed(text("half a"), false, window, cx)
        });
        cut_off(&app, cx);
        write(&app, "half a day", cx);
        tick(&app, cx);
        kill(&app, cx);
    }
    let (app, cx) = app(cx);
    let asked = start(&app, &dir, cx);
    // Not a word is lost while there is no connection.
    tick(&app, cx);
    assert!(list.exists());
    connect(&app, vec![text("half a")], cx);
    app.read_with(cx, |app, cx| {
        assert_eq!(app.input.read(cx).value(), "half a day")
    });
    let _ = asked_for(&asked);
    tick(&app, cx);
    let saved = |r: &Request| matches!(r, Request::SetUnsent(u) if *u == text("half a day"));
    assert!(asked_for(&asked).iter().any(saved));
    assert!(list.exists(), "the server has not said that it has it");
    app.update_in(cx, |app, window, cx| {
        app.unsent_changed(text("half a day"), false, window, cx)
    });
    tick(&app, cx);
    assert!(!list.exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui_kit::test]
fn a_file_that_no_server_has_outlives_the_app(cx: &mut TestAppContext) {
    use bunshn_protocol::{FileAt, MessageTo, Request, Response, Unsent, UnsentFile};
    let dir = folder("file-away");
    let picked = folder("file-away-picked");
    std::fs::create_dir_all(&picked).unwrap();
    let file = picked.join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let to = MessageTo::Thread(ThreadId("t1".into()));
    let kept = || {
        let all = std::fs::read_dir(dir.join("unsent-here"))
            .into_iter()
            .flatten()
            .flatten();
        let mut all: Vec<_> = all.map(|f| f.file_name().into_string().unwrap()).collect();
        all.sort();
        all
    };
    let tick = |app: &Entity<BunshnApp>, cx: &mut VisualTestContext| {
        app.update(cx, |app, cx| app.save_unsent(cx));
        cx.run_until_parked();
    };
    let attach = |app: &Entity<BunshnApp>, cx: &mut VisualTestContext| {
        app.update_in(cx, |app, window, cx| {
            app.attach_paths(&to, std::slice::from_ref(&file), window, cx)
        });
        // It is read on a thread of its own.
        cx.run_until_parked();
    };
    let uploads = |asked: &async_channel::Receiver<crate::net::Cmd>| {
        let all: Vec<_> = std::iter::from_fn(|| asked.try_recv().ok()).collect();
        let (uploads, other): (Vec<_>, Vec<_>) = all
            .into_iter()
            .partition(|c| matches!(c.req, Request::Upload { .. }));
        other.into_iter().for_each(|c| std::mem::forget(c.reply));
        uploads
    };
    {
        let (app, cx) = app(cx);
        let _asked = start(&app, &dir, cx);
        connect(&app, vec![], cx);
        cut_off(&app, cx);
        attach(&app, cx);
        attach(&app, cx);
        assert_eq!(kept().len(), 3);
        // One is taken out again.
        app.update(cx, |app, cx| app.detach(&to, 1, cx));
        cx.run_until_parked();
        assert_eq!(kept().len(), 2);
        // The file itself is gone too.
        kill(&app, cx);
    }
    std::fs::remove_dir_all(&picked).unwrap();
    // The next start is on a slow connection, and is killed too.
    let upload = |asked: &async_channel::Receiver<crate::net::Cmd>| {
        let mut all = uploads(asked);
        assert_eq!(all.len(), 1);
        let up = all.remove(0);
        let Request::Upload { name, bytes, .. } = &up.req else {
            unreachable!()
        };
        assert_eq!(
            (name.as_str(), bytes.as_slice()),
            ("notes.txt", &b"notes"[..])
        );
        up
    };
    {
        let (app, cx) = app(cx);
        let asked = start(&app, &dir, cx);
        connect(&app, vec![], cx);
        std::mem::forget(upload(&asked).reply);
        tick(&app, cx);
        assert_eq!(kept().len(), 2);
        kill(&app, cx);
    }
    let (app, cx) = app(cx);
    let asked = start(&app, &dir, cx);
    connect(&app, vec![], cx);
    let up = upload(&asked);
    up.reply
        .try_send(Ok(Response::Uploaded("one".into())))
        .unwrap();
    cx.run_until_parked();
    // The server has the file, but not yet the text that names it.
    assert_eq!(kept(), ["list.json"]);
    let now = Unsent {
        files: vec![UnsentFile {
            at: FileAt::Upload("one".into()),
            name: "notes.txt".into(),
            size: 5,
        }],
        ..Unsent::nothing(to.clone())
    };
    let saved = |r: &Request| matches!(r, Request::SetUnsent(u) if *u == now);
    assert!(asked_for(&asked).iter().any(saved));
    app.update_in(cx, |app, window, cx| {
        app.unsent_changed(now.clone(), false, window, cx)
    });
    tick(&app, cx);
    assert!(kept().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui_kit::test]
fn a_restart_from_elsewhere_does_not_lose_a_file(cx: &mut TestAppContext) {
    use crate::updater::Restart;
    use bunshn_protocol::MessageTo;
    use std::time::{Duration, Instant};
    let dir = folder("file-restart");
    let to = MessageTo::Thread(ThreadId("t1".into()));
    let (app, cx) = app(cx);
    let _asked = start(&app, &dir, cx);
    connect(&app, vec![], cx);
    let file = dir.join("notes.txt");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&file, "notes").unwrap();
    let asked = |app: &mut BunshnApp| {
        app.updates.asked = Some(Instant::now());
        app.asked_restart()
    };
    app.update_in(cx, |app, window, cx| {
        app.attach_paths(&to, std::slice::from_ref(&file), window, cx);
        // Still being read: it waits, and in the end the user says.
        assert_eq!(asked(app), None);
        app.updates.asked = Instant::now().checked_sub(Duration::from_secs(40));
        assert_eq!(app.asked_restart(), Some(Restart::Ask));
        assert_eq!(asked(app), None);
    });
    cx.run_until_parked();
    app.update(cx, |app, cx| {
        assert!(app.uploading(&to), "no answer from the server yet");
        assert_eq!(app.asked_restart(), Some(Restart::Now));
        assert_eq!(app.asked_restart(), None, "once");
        drop(app.save_unsent_at_quit(cx));
    });
    let store = app.update(cx, |app, _| app.unsent.store.take());
    drop(store);
    let found = bunshn_client::here::Store::open(&dir);
    assert_eq!(found.here.files.len(), 1, "the next start uploads it");
    // With the bytes on the disk, but in no list: the next start would not find them.
    let list = dir.join("unsent-here").join("list.json.tmp");
    std::fs::create_dir(&list).unwrap();
    app.update_in(cx, |app, window, cx| {
        app.unsent.store = found.store.map(Into::into);
        app.attach_paths(&to, std::slice::from_ref(&file), window, cx)
    });
    cx.run_until_parked();
    app.update(cx, |app, cx| {
        assert_eq!(asked(app), None, "no room for the list");
        app.updates.asked = Instant::now().checked_sub(Duration::from_secs(40));
        assert_eq!(app.asked_restart(), Some(Restart::Ask));
        std::fs::remove_dir(&list).unwrap();
        app.save_unsent(cx);
        assert_eq!(asked(app), None, "the list is not written yet");
    });
    cx.run_until_parked();
    assert_eq!(app.update(cx, |app, _| asked(app)), Some(Restart::Now));
    // Without room on the disk it is not safe before the server has it.
    app.update(cx, |app, _| app.unsent.store = None);
    app.update_in(cx, |app, window, cx| {
        app.attach_paths(&to, std::slice::from_ref(&file), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(app.update(cx, |app, _| asked(app)), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui_kit::test]
fn a_reply_lost_with_the_connection_is_said(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    app.update(cx, |app, cx| {
        app.on_reply(None, cx);
        // Taken before a render: the notice needs a part of the window that tests lack.
        assert_eq!(std::mem::take(&mut app.reply_lost).len(), 1);
        assert_eq!(app.error, None, "the reconnect would clear it");
    });
}

#[gpui_kit::test]
fn a_shell_asked_for_as_the_connection_drops_is_attached_again(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    let (net, sent) = async_channel::unbounded();
    let thread = ThreadId("t1".into());
    app.update(cx, |app, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = net;
        app.put_project(env, project("p", "t1"));
        app.threads = vec![working(1)].into();
        app.selected = Some(thread.clone());
        app.open_terminal(thread.clone(), cx);
    });
    // Its reply is lost.
    drop(sent.try_recv().unwrap());
    cx.run_until_parked();
    app.update(cx, |app, cx| {
        app.settings.places.open(PanelTab::Terminal);
        let env = app.envs[0].cfg.id.clone();
        app.terminals_back(&env, cx);
        app.settings.places.close(PanelTab::Terminal);
    });
    let again = sent.try_recv().expect("attached again").req;
    assert!(matches!(
        again,
        bunshn_protocol::Request::OpenTerminal { .. }
    ));
}

#[gpui_kit::test]
fn hidden_tabs_reload_when_shown(cx: &mut TestAppContext) {
    use bunshn_protocol::{Event, Request};

    let (app, cx) = app(cx);
    let (net, sent) = async_channel::unbounded();
    let asked = move || -> usize {
        let reqs = std::iter::from_fn(|| sent.try_recv().ok().map(|c: crate::net::Cmd| c.req));
        reqs.filter(|r| matches!(r, Request::ListDir { .. } | Request::CodeMap { .. }))
            .count()
    };
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = net;
        app.put_project(env.clone(), project("p", "t1"));
        app.threads = vec![working(1)].into();
        let id = app.threads[0].id.clone();
        app.selected = Some(id.clone());
        app.files.thread = Some(id.clone());
        app.code.thread = Some(id.clone());
        app.settings.places.show_dock(false);
        let reverted = Event::FilesReverted {
            thread_id: id,
            paths: Vec::new(),
        };
        app.apply(env, crate::net::NetEvent::Event(reverted), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(asked(), 0, "hidden tabs ask for nothing");
    app.update_in(cx, |app, window, cx| {
        app.set_panel_tab(PanelTab::Files, window, cx)
    });
    cx.run_until_parked();
    assert!(asked() > 0, "the folders reload when shown");
    app.update_in(cx, |app, _, cx| app.list_by_name(true, cx));
    cx.run_until_parked();
    assert_eq!(asked(), 1, "and the names when they are");
}

#[gpui_kit::test]
fn a_long_page_is_made_in_the_background(cx: &mut TestAppContext) {
    use bunshn_protocol::{FileText, Request, Response};

    let (app, cx) = app(cx);
    let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
    let text = format!(
        "![a](https://example.com/a.png)\n{}",
        "word\n".repeat(crate::files::PAGE_AT_ONCE / 4)
    );
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = net;
        app.put_project(env, project("p", "t1"));
        app.threads = vec![working(1)].into();
        app.selected = Some(app.threads[0].id.clone());
        app.files.thread = app.selected.clone();
        app.open_file("big.md".into(), window, cx);
    });
    while let Ok(cmd) = sent.try_recv() {
        if let Request::ReadFile { path, .. } = cmd.req {
            let file = FileText {
                path,
                size: text.len() as u64,
                text: Some(text.clone()),
                truncated: false,
                version: None,
            };
            cmd.reply.try_send(Ok(Response::File(file))).unwrap();
        }
    }
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        let page = app.files.page_text().expect("a page");
        assert!(page.starts_with("[a]("), "labelled: {}", &page[..40]);
    });
}

#[gpui_kit::test]
fn a_dropped_dictation_still_lets_go_of_the_model(cx: &mut TestAppContext) {
    use crate::dictate::Phase;

    let (app, cx) = app(cx);
    app.update(cx, |app, cx| {
        app.dictation.phase = Phase::Polishing {
            heard: String::new(),
            _task: gpui_kit::Task::ready(()),
        };
        app.drop_dictation(cx);
        assert!(app.dictation.used(), "the unload counts from here");
    });
}

#[gpui_kit::test]
fn a_sub_thread_that_failed_to_load_is_asked_for_again(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
    app.update(cx, |app, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = net;
        app.put_project(env, project("p", "t1"));
        app.threads = vec![working(1), working(2)].into();
        app.threads[1].parent_id = Some(app.threads[0].id.clone());
        app.selected = Some(app.threads[0].id.clone());
        app.load_kids(cx);
    });
    let first = sent.try_recv().unwrap();
    first.reply.try_send(Err("busy".into())).unwrap();
    cx.run_until_parked();
    assert!(sent.try_recv().is_err(), "no retry at once");
    app.update(cx, |app, cx| app.load_kids(cx));
    assert!(sent.try_recv().is_ok());
}

/// The chat pages asked for: whose, and how many messages.
fn pages_asked(sent: &async_channel::Receiver<crate::net::Cmd>) -> Vec<(String, u32)> {
    let all = std::iter::from_fn(|| sent.try_recv().ok());
    let page = |c: crate::net::Cmd| match c.req {
        bunshn_protocol::Request::GetTimelinePage {
            thread_id, limit, ..
        } => Some((thread_id.0, limit)),
        _ => None,
    };
    all.filter_map(page).collect()
}

#[gpui_kit::test]
fn the_open_chat_comes_first_and_settled_sub_threads_only_when_needed(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
    let page = |id: &str| (id.to_owned(), crate::TIMELINE_PAGE);
    let reply = |id: &str| (id.to_owned(), 1);
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = net;
        app.put_project(env, project("p", "t1"));
        app.threads = (1..=5).map(working).collect::<Vec<_>>().into();
        for t in &mut app.threads[1..] {
            t.parent_id = Some(ThreadId("t1".into()));
        }
        for t in &mut app.threads[2..] {
            (t.status, t.settled_at) = (ThreadStatus::Idle, Some(1));
        }
        app.select(ThreadId("t1".into()), window, cx);
    });
    assert_eq!(
        pages_asked(&sent),
        [
            page("t1"),
            page("t2"),
            reply("t3"),
            reply("t4"),
            reply("t5")
        ]
    );
    // One is opened beside its parent, and one works again.
    app.update_in(cx, |app, window, cx| {
        app.open_kid_panel(ThreadId("t3".into()), window, cx);
    });
    assert_eq!(pages_asked(&sent), [page("t3")]);
    app.update_in(cx, |app, window, cx| {
        let mut t = app.threads[3].clone();
        (t.status, t.settled_at) = (ThreadStatus::Working, None);
        let ev = bunshn_protocol::Event::ThreadUpdated(t);
        let env = app.envs[0].cfg.id.clone();
        app.apply(env, crate::net::NetEvent::Event(ev), window, cx);
        app.load_kids(cx);
    });
    assert_eq!(pages_asked(&sent), [page("t4")], "once, and no other");
}

#[gpui_kit::test]
fn a_nested_sub_thread_is_loaded_while_it_works_or_asks(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
    let page = |id: &str| (id.to_owned(), crate::TIMELINE_PAGE);
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = net;
        app.put_project(env, project("p", "t1"));
        app.threads = (1..=6).map(working).collect::<Vec<_>>().into();
        // 1 > 2 > 3, 4 and 5; 5 > 6.
        for (n, up) in [(2, 1), (3, 2), (4, 2), (5, 2), (6, 5)] {
            let t: &mut Thread = &mut app.threads[n - 1];
            t.parent_id = Some(ThreadId(format!("t{up}")));
            t.origin = Some(bunshn_protocol::ThreadOrigin::Agent);
        }
        app.threads[3].status = ThreadStatus::NeedsYou;
        app.threads[4].status = ThreadStatus::Idle;
        app.select(ThreadId("t1".into()), window, cx);
    });
    let asked = pages_asked(&sent);
    assert_eq!(asked, ["t1", "t2", "t3", "t4", "t6"].map(page));
    app.update_in(cx, |app, window, cx| {
        for status in [ThreadStatus::Working, ThreadStatus::NeedsYou] {
            let mut t = app.threads[4].clone();
            t.status = status;
            let ev = bunshn_protocol::Event::ThreadUpdated(t);
            let env = app.envs[0].cfg.id.clone();
            app.apply(env, crate::net::NetEvent::Event(ev), window, cx);
        }
    });
    assert_eq!(pages_asked(&sent), [page("t5")], "once, as it works again");
}

#[gpui_kit::test]
fn the_card_of_a_settled_sub_thread_has_its_reply_and_when_it_ran(cx: &mut TestAppContext) {
    use bunshn_protocol::{Message, Request, Response, Role, Timeline, TurnId, TurnInfo};
    let (app, cx) = app(cx);
    let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
    let id = ThreadId("t2".into());
    app.update(cx, |app, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = net;
        app.put_project(env, project("p", "t1"));
        app.threads = vec![working(1), working(2)].into();
        let t = &mut app.threads[1];
        t.parent_id = Some(ThreadId("t1".into()));
        (t.status, t.settled_at) = (ThreadStatus::Idle, Some(1));
        app.selected = Some(ThreadId("t1".into()));
        app.load_kids(cx);
    });
    let turn = |n: i64| TurnInfo {
        turn_id: TurnId(n.to_string()),
        thread_id: id.clone(),
        started_at: n * 1000,
        finished_at: Some(n * 1000 + 500),
        ok: Some(true),
        has_checkpoint: false,
        reverted: false,
        files_changed: 0,
        additions: 0,
        deletions: 0,
        usage: None,
    };
    // A note came last, so its page is asked for after all.
    for (role, limit) in [(Role::System, 1), (Role::Assistant, crate::TIMELINE_PAGE)] {
        let c = sent.try_recv().unwrap();
        let its = matches!(&c.req, Request::GetTimelinePage { limit: l, .. } if *l == limit);
        assert!(its, "{:?}", c.req);
        let message = Message {
            id: 9,
            thread_id: id.clone(),
            role,
            text: "Built it.".into(),
            created_at: 9,
            message_id: None,
        };
        let timeline = Timeline {
            messages: vec![message],
            ..Timeline::default()
        };
        let page = Response::TimelinePage {
            timeline,
            more: true,
            users_before: 2,
        };
        c.reply.try_send(Ok(page)).unwrap();
        cx.run_until_parked();
    }
    let c = sent.try_recv().unwrap();
    assert!(matches!(c.req, Request::GetTurns { .. }));
    let turns = Response::Turns(vec![turn(1), turn(2)]);
    c.reply.try_send(Ok(turns)).unwrap();
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        let work = app.work_below();
        let w = &work.rows[0].1;
        assert_eq!(w.state, bunshn_client::workers::State::Done);
        assert_eq!((w.began, w.ended), (Some(2000), Some(2500)));
        assert_eq!(w.line, "Built it.");
    });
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
        assert_eq!(app.ws_label(), "No folder");

        // Its newest thread stands for it, never a sub-thread or an archived one.
        app.threads = (1..=4).map(working).collect::<Vec<_>>().into();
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
        assert_eq!(app.ws_label(), "Local checkout");

        // A project may have no folder either. A thread that began there keeps its own.
        app.projects[0].path.clear();
        assert_eq!(app.ws_label(), "No folder");
        app.draft = None;
        let id = app.threads[0].id.clone();
        app.threads[0].project_id.0 = "a".into();
        app.threads[0].workspace = bunshn_protocol::Workspace::Folder { path: "t1".into() };
        app.projects[0].path = "a".into();
        app.selected = Some(id);
        assert_eq!(app.ws_label(), "No folder");
    });
}

#[gpui_kit::test]
fn a_new_thread_opens_empty_also_beside_one_main_thread(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        for (id, main) in [("a", "t1"), ("b", "t2")] {
            app.put_project(env.clone(), project(id, main));
        }
        app.threads = vec![working(1), working(2)].into();
        for (t, p) in app.threads.iter_mut().zip(["a", "b"]) {
            t.project_id.0 = p.into();
        }
        app.projects[0].single_thread = true;
        let alone = |app: &BunshnApp| {
            assert_eq!(app.selected, None);
            let d = app.draft.as_ref().expect("the empty new thread");
            assert_eq!(d.project_id.0, "a");
            assert!(d.child.is_none(), "beside the main thread, not below it");
        };

        app.select(ThreadId("t1".into()), window, cx);
        // A maximised tool panel would hide it: the panel goes back beside the chat.
        app.settings.places = crate::place::Places::docked(&[PanelTab::Files]);
        app.settings.panel_max = true;
        app.run(crate::keymap::Cmd::NewThread, window, cx);
        alone(app);
        assert!(!app.settings.panel_max && app.settings.places.dock_open());

        // The same thread when the project is picked in the message box.
        app.new_thread(ProjectId("b".into()), window, cx);
        app.move_draft(ProjectId("a".into()), window, cx);
        alone(app);

        // Who wants the main thread there says so in Settings.
        let opens = crate::settings::NewOpens::Default;
        app.settings.new_opens.insert("a".into(), opens);
        app.settings.panel_max = true;
        app.new_thread(ProjectId("a".into()), window, cx);
        assert_eq!(app.selected, Some(ThreadId("t1".into())));
        assert!(!app.settings.panel_max);
    });
}

#[gpui_kit::test]
fn the_sidebar_button_always_changes_what_is_shown(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    cx.simulate_resize(gpui_kit::size(px(1000.), px(700.)));
    app.update(cx, |app, _| app.settings.places.add(PanelTab::Files));
    let mut press = |details: Option<bool>| {
        app.update_in(cx, |app, window, cx| {
            if let Some(open) = details {
                app.settings.places.show_dock(open);
                app.settings.panel_max = false;
                cx.notify();
            } else {
                app.run(crate::keymap::Cmd::ToggleSidebar, window, cx);
            }
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            (app.sidebar_shown, app.settings.places.dock_open())
        })
    };
    assert_eq!(press(Some(false)), (true, false));
    assert_eq!(press(None), (false, false));
    assert_eq!(press(None), (true, false));
    // No room for both: the panel hides the sidebar, and the button brings it back instead.
    assert_eq!(press(Some(true)), (false, true));
    assert_eq!(press(None), (true, false));
}

#[gpui_kit::test]
fn the_diff_shortcut_hides_only_a_dock_with_the_diff(cx: &mut TestAppContext) {
    use crate::place::{Places, Strip};
    let (app, cx) = app(cx);
    app.update_in(cx, |app, window, cx| {
        app.settings.places = Places::docked(&[PanelTab::Files, PanelTab::Diff]);
        app.toggle_diff(window, cx);
        assert!(app.diff_open());
        app.toggle_diff(window, cx);
        assert!(!app.settings.places.dock_open());
        // In a window, the dock is not its own.
        app.settings.places = Places::docked(&[PanelTab::Files, PanelTab::Diff]);
        app.settings.places.take_out(PanelTab::Diff);
        app.toggle_diff(window, cx);
        assert!(app.settings.places.dock_open() && app.diff_open());
        let place = app.settings.places.place(PanelTab::Diff);
        assert_eq!(place, Some(Strip::Own(PanelTab::Diff)));
    });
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
        app.threads = vec![working(1)].into();
        app.selected = Some(app.threads[0].id.clone());
        app.settings.places = crate::place::Places::docked(&[PanelTab::Diff]);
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
    let on_branch = Thread {
        branch: Some("fix/a-branch".into()),
        ..long.clone()
    };
    let mut drag = Default::default();
    for threads in [vec![], vec![long], vec![on_branch]] {
        app.update(cx, |app, cx| {
            app.settings.places.show_dock(false);
            app.selected = threads.first().map(|t| t.id.clone());
            app.threads = threads.into();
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
fn a_click_on_the_parents_name_opens_it_and_does_not_drag(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    let parent = Thread {
        title: "A long parent title ".repeat(10),
        ..working(0)
    };
    let child = Thread {
        parent_id: Some(parent.id.clone()),
        title: "Review the change".into(),
        ..working(1)
    };
    app.update(cx, |app, cx| {
        app.selected = Some(child.id.clone());
        app.threads = vec![parent.clone(), child].into();
        cx.notify();
    });
    let mut widths = |w: f32| {
        cx.simulate_resize(gpui_kit::size(px(w), px(700.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        ["header-parent", "thread-title"].map(|name| cx.debug_bounds(name).unwrap().size.width)
    };
    // As the window gets narrow, the parent's name is cut before the title is.
    let [name, title] = widths(1600.);
    let narrow = (6..16)
        .rev()
        .map(|n| widths(n as f32 * 100.))
        .find(|w| w[0] < name - px(40.))
        .expect("the name gets shorter");
    assert!(title - narrow[1] < px(1.), "the title is cut first");
    widths(1600.);
    let at = cx.debug_bounds("header-parent").unwrap().center();
    assert!(!press(cx, at, 1), "the press must not drag the window");
    cx.simulate_mouse_up(at, MouseButton::Left, Default::default());
    app.read_with(cx, |app, _| assert_eq!(app.selected, Some(parent.id)));
}

#[gpui_kit::test]
fn a_working_agent_does_not_rebuild_the_window(cx: &mut TestAppContext) {
    let (app, cx) = app(cx);
    app.update(cx, |app, cx| {
        app.threads = (0..500).map(working).collect::<Vec<_>>().into();
        cx.notify();
    });
    let asked = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.simulate_next_frame(cx)
    });
    assert_eq!(asked, 0, "something asks for frame after frame");
    app.read_with(cx, |app, _| {
        let built = |ix| app.side_list.bounds_for_item(ix).is_some();
        // The heading and its threads.
        assert_eq!(app.side_list.item_count(), 501);
        assert!(built(0) && !built(500), "only the rows in sight are built");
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
        app.threads = vec![working(1), working(2)].into();
        app.selected = Some(app.threads[1].id.clone());
        cx.notify();
    });
    // Under the heading the newest is on top. "Rename…", "Pin to top", then "New sub-thread".
    choose(&app, 2, "down down down enter", cx);
    app.read_with(cx, |app, _| {
        let child = app.draft.as_ref().and_then(|d| d.child.clone());
        let first = ThreadId("t1".into());
        assert_eq!(child, Some(bunshn_protocol::ChildOf::Spawn(first)));
    });
}

/// Files dropped on the composer and a pasted picture are uploaded, are saved with the unsent text,
/// go with the message, and come back into the box when it is not sent.
#[gpui_kit::test]
fn dropped_and_pasted_files_go_with_the_message(cx: &mut TestAppContext) {
    use bunshn_protocol::{FileAt, Request, Response, Unsent, UnsentFile};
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
        }]
        .into();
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
    let upload = |r: &Request| matches!(r, Request::Upload { .. });
    let store = |cx: &mut VisualTestContext, cmd: crate::net::Cmd, id: &str| {
        let Request::Upload { name, bytes, .. } = cmd.req else {
            unreachable!()
        };
        let a = UnsentFile {
            at: FileAt::Upload(id.into()),
            name,
            size: bytes.len() as u64,
        };
        let answer = Ok(Response::Uploaded(id.into()));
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
    assert_eq!(two.name, "pasted-image.png");

    let to = bunshn_protocol::MessageTo::Thread(ThreadId("t1".into()));
    let typed = |cx: &mut VisualTestContext| app.read_with(cx, |app, cx| app.typed(&to, cx).files);
    assert_eq!(typed(cx), [one.clone(), two.clone()]);
    let saved = next(
        cx,
        |r| matches!(r, Request::SetUnsent(u) if u.files.len() == 2),
    );
    let Request::SetUnsent(kept) = saved.req else {
        unreachable!()
    };
    // Another device takes one out while a third file is on its way here.
    app.update_in(cx, |app, window, cx| {
        // The server says what it has after each save.
        let first = Unsent {
            files: vec![one.clone()],
            ..kept.clone()
        };
        app.unsent_changed(first, false, window, cx);
        app.unsent_changed(kept.clone(), false, window, cx);
        app.attach_paths(&kept.to, std::slice::from_ref(&file), window, cx);
        let files = vec![two.clone()];
        app.unsent_changed(Unsent { files, ..kept }, false, window, cx);
    });
    assert_eq!(typed(cx), std::slice::from_ref(&two));
    let cmd = next(cx, upload);
    let three = store(cx, cmd, "three");
    assert_eq!(typed(cx), [two.clone(), three.clone()]);

    app.update_in(cx, |app, window, cx| app.send(window, cx));
    assert!(typed(cx).is_empty());
    let sent = next(cx, |r| matches!(r, Request::SendWithFiles { .. }));
    let Request::SendWithFiles { text, files, .. } = &sent.req else {
        unreachable!()
    };
    assert_eq!((text.as_str(), files.join(" ")), ("", "two three".into()));
    sent.reply.try_send(Err("no".into())).unwrap();
    cx.run_until_parked();
    assert_eq!(typed(cx), [two, three]);
    let _ = std::fs::remove_file(file);
}

/// `cargo test -p bunshn-desktop frame_time -- --ignored --nocapture`
#[gpui_kit::test]
#[ignore = "measures"]
fn frame_time_with_many_threads(cx: &mut TestAppContext) {
    use bunshn_protocol::ThreadOrigin;
    let (app, cx) = main_window(cx);
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(1600.), gpui_kit::px(1000.)));
    for (n, asks) in [(201, false), (201, true), (1000, false), (1000, true)] {
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            // Each main thread has three below it.
            let all = (1..=n).map(|i| {
                let mut t = working(i);
                t.status = ThreadStatus::Idle;
                if i % 4 != 1 {
                    t.parent_id = Some(ThreadId(format!("t{}", i - (i - 1) % 4)));
                    t.origin = Some(ThreadOrigin::Agent);
                }
                t
            });
            app.threads = all.collect::<Vec<_>>().into();
            app.threads[1].status = ThreadStatus::Working;
            if asks {
                app.threads[2].status = ThreadStatus::NeedsYou;
            }
            app.select(ThreadId("t1".into()), window, cx);
            app.loading = false;
            cx.notify();
        });
        let mut took = Vec::new();
        for _ in 0..80 {
            app.update(cx, |_, cx| cx.notify());
            cx.update(|window, cx| {
                let start = std::time::Instant::now();
                window.draw(cx).clear(cx);
                took.push(start.elapsed().as_secs_f64() * 1000.);
            });
        }
        took.sort_by(f64::total_cmp);
        eprintln!("{n} threads, one asks: {asks}: {:.2} ms", took[40]);
    }
}
