//! The real window, drawn without a screen or a server.

use bunshn_protocol::{PermissionMode, ProjectId, Provider, Thread, ThreadId, ThreadStatus};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};

use crate::settings::Settings;
use crate::{BunshnApp, theme};

/// The app in a window of its own, connected to nothing.
fn app(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext) {
    let settings = Settings::default();
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::install(&settings, cx);
    });
    // With nobody to hear from it, no network loop starts.
    let (net, closed) = async_channel::unbounded();
    drop(closed);
    let dir = std::env::temp_dir().join("bunshn-no-such-folder");
    cx.add_window_view(|window, cx| BunshnApp::new(net, dir, settings, window, cx))
}

fn working(n: i64) -> Thread {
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
    }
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
