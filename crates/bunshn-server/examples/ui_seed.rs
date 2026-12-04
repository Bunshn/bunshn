//! Dev tool: write demo projects and threads (child threads, working / needs-you statuses) straight
//! into a server's database, for screenshots of the sidebar. Run it while the server is up (the server
//! resets non-idle statuses only on startup), then start a desktop: its snapshot reads the database.
//! `cargo run -p bunshn-server --example ui_seed -- --data-dir DIR`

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
    ("ws", None, None, "bunshn", "Fix WS reconnect race", 0, 1, 0),
    (
        "wsfork",
        Some("ws"),
        Some(0),
        "bunshn",
        "Try exponential backoff",
        2,
        2,
        0,
    ),
    (
        "approvals",
        None,
        None,
        "bunshn",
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
        Some("d-bunshn"),
        Some(1),
        "bunshn",
        "Write reconnect tests",
        0,
        1,
        0,
    ),
    (
        "textarea",
        None,
        None,
        "bunshn",
        "Composer as Textarea",
        60,
        0,
        0,
    ),
    ("diff", None, None, "bunshn", "Diff panel wiring", 120, 0, 1),
    (
        "bump",
        None,
        None,
        "bunshn",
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
    ("bunshn", r"D:\Projects\Bunshn", "bunshn"),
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
    let db = Connection::open(dir.join("bunshn.db"))?;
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
        // The bunshn default thread has been used; the others are untouched (not "recent").
        let ago = if *id == "bunshn" { 20 } else { 0 };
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
    // Turns with usage and approval waits for the Overview: each thread works up to its last
    // update (children over a shorter stretch); working ones run on, needs-you ones wait.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = |lo: i64, hi: i64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        lo + (seed % (hi - lo + 1) as u64) as i64
    };
    let mut all: Vec<(&str, i64, i64, i64)> = THREADS
        .iter()
        .map(|(id, parent, _, _, _, mins, status, _)| {
            let depth = match parent {
                None => 0,
                Some(p) if p.starts_with("d-") => 1,
                Some(p) => 1 + i64::from(THREADS.iter().any(|t| t.0 == *p && t.1.is_some())),
            };
            (*id, *mins, *status, depth)
        })
        .collect();
    all.push(("d-bunshn", 20, 0, 0));
    for (id, mins, status, depth) in all {
        let end = now - mins * 60_000;
        let mut t = end - [300, 170, 90][depth.min(2) as usize] * 60_000;
        db.execute(
            "UPDATE threads SET created_at = ?2 WHERE id = ?1",
            params![id, t - 60_000],
        )?;
        let mut n = 0;
        while t < end {
            let d = rnd(4, 26) * 60_000;
            let last = t + d >= end;
            let running = last && status != 0;
            let wait = rnd(0, 3) == 0 || (last && status == 2);
            if wait {
                let w = rnd(2, 12) * 60_000;
                let open = last && status == 2;
                db.execute(
                    "INSERT OR REPLACE INTO waits(approval_id, thread_id, started_at, ended_at) VALUES (?1,?2,?3,?4)",
                    params![format!("w-{id}-{n}"), id, t + d / 3, (!open).then_some(t + d / 3 + w)],
                )?;
            }
            let tokens = rnd(8, 140) * 1000;
            let usage = format!(
                r#"{{"input_tokens":{},"output_tokens":{},"cost_usd":{:.3},"context_used":{},"context_window":200000}}"#,
                tokens * 9 / 10,
                tokens / 10,
                tokens as f64 * 0.000_009,
                rnd(20, 160) * 1000
            );
            let files = rnd(0, 9);
            db.execute(
                "INSERT OR REPLACE INTO turns(turn_id, thread_id, started_at, finished_at, ok, files_changed, additions, deletions, usage)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    format!("t-{id}-{n}"),
                    id,
                    t,
                    (!running).then_some((t + d).min(end)),
                    (!running).then_some(rnd(0, 12) != 0),
                    files,
                    files * rnd(3, 40),
                    files * rnd(0, 12),
                    usage
                ],
            )?;
            t += d + rnd(2, 18) * 60_000;
            n += 1;
        }
    }
    println!("seeded {} threads", THREADS.len() + PROJECTS.len());
    Ok(())
}
