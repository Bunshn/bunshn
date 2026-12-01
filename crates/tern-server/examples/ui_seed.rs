//! Dev tool: write demo projects and threads (child threads, working / needs-you statuses) straight
//! into a server's database, for screenshots of the sidebar. Run it while the server is up (the server
//! resets non-idle statuses only on startup), then start a desktop: its snapshot reads the database.
//! `cargo run -p tern-server --example ui_seed -- --data-dir DIR`

use anyhow::Result;
use rusqlite::{Connection, params};

// (id, parent, origin 0 fork/1 spawn/2 agent, project, title, minutes ago, status 0 idle/1 work/2 ask, provider 0 claude/1 opencode)
type T = (
    &'static str,
    Option<&'static str>,
    Option<i64>,
    &'static str,
    &'static str,
    i64,
    i64,
    i64,
);

const THREADS: &[T] = &[
    ("ws", None, None, "tern", "Fix WS reconnect race", 0, 1, 0),
    (
        "wsfork",
        Some("ws"),
        Some(0),
        "tern",
        "Try exponential backoff",
        2,
        2,
        0,
    ),
    (
        "approvals",
        None,
        None,
        "tern",
        "Shell tool approvals",
        3,
        2,
        0,
    ),
    (
        "chunk",
        None,
        None,
        "godot",
        "Fix chunk loader stutter",
        12,
        1,
        1,
    ),
    (
        "tests",
        Some("d-tern"),
        Some(1),
        "tern",
        "Write reconnect tests",
        0,
        1,
        0,
    ),
    (
        "textarea",
        None,
        None,
        "tern",
        "Composer as Textarea",
        60,
        0,
        0,
    ),
    ("diff", None, None, "tern", "Diff panel wiring", 120, 0, 1),
    (
        "bump",
        None,
        None,
        "tern",
        "Bump gpui-kit to 0.12",
        1440,
        0,
        0,
    ),
    ("enemy", None, None, "godot", "Enemy AI pathing", 4320, 0, 1),
    (
        "navmesh",
        Some("enemy"),
        Some(2),
        "godot",
        "Grid navmesh spike",
        5,
        1,
        0,
    ),
    (
        "bench",
        Some("navmesh"),
        Some(1),
        "godot",
        "Benchmark A*",
        60,
        0,
        1,
    ),
    ("add", None, None, "dot", "Add WezTerm config", 5760, 0, 0),
];

const PROJECTS: &[(&str, &str, &str)] = &[
    ("tern", r"D:\Projects\Tern", "tern"),
    (
        "godot",
        r"D:\GodotProjects\escape-from-tonbridge",
        "godot-game",
    ),
    ("dot", r"D:\dotfiles", "dotfiles"),
];

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = match (args.next().as_deref(), args.next()) {
        (Some("--data-dir"), Some(d)) => std::path::PathBuf::from(d),
        _ => anyhow::bail!("usage: ui_seed --data-dir DIR"),
    };
    let db = Connection::open(dir.join("tern.db"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let ins = "INSERT OR REPLACE INTO threads(id, project_id, title, status, created_at, updated_at, provider, \
               model, permission_mode, parent_id, origin) VALUES (?1,?2,?3,?4,?5,?6,?7,NULL,0,?8,?9)";
    for (id, path, name) in PROJECTS {
        let default = format!("d-{id}");
        db.execute(
            "INSERT OR REPLACE INTO projects(id, path, name, created_at, default_thread_id) VALUES (?1,?2,?3,?4,?5)",
            params![id, path, name, now - 10_000_000_000, default],
        )?;
        // The tern default thread has been used; the others are untouched (not "recent").
        let ago = if *id == "tern" { 20 } else { 0 };
        let created = now - 10_000_000_000;
        let updated = if ago > 0 { now - ago * 60_000 } else { created };
        db.execute(
            ins,
            params![
                default,
                id,
                name,
                0,
                created,
                updated,
                0,
                None::<String>,
                None::<i64>
            ],
        )?;
    }
    for (id, parent, origin, project, title, mins, status, provider) in THREADS {
        let t = now - mins * 60_000;
        db.execute(
            ins,
            params![
                id,
                project,
                title,
                status,
                t - 60_000,
                t,
                provider,
                parent,
                origin
            ],
        )?;
    }
    // A short conversation on one thread, so the timeline has content.
    let msgs = [
        (0, "The WS client sometimes drops the first frame after a reconnect. Can you find the race and fix it?"),
        (1, "## Root cause

The reader task is spawned before the new sink is installed, so the first outbound frame is dropped. Fix:

- Install the sink under the connection lock, then spawn the reader
- Buffer outbound frames in a bounded queue while reconnecting

```rust
let sink = self.install_sink(conn).await;
self.reader = tokio::spawn(read_loop(conn, sink.clone()));
```"),
    ];
    for (i, (role, text)) in msgs.iter().enumerate() {
        db.execute(
            "INSERT OR REPLACE INTO messages(id, thread_id, role, text, created_at, message_id) VALUES (?1,?2,?3,?4,?5,NULL)",
            params![9_000_000 + i as i64, "wsfork", role, text, now - 120_000],
        )?;
    }
    println!("seeded {} threads", THREADS.len() + PROJECTS.len());
    Ok(())
}
