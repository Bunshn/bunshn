//! SQLite state plus the broadcast side of the event log.
//!
//! Every mutation commits its rows and event(s) in one transaction, then
//! broadcasts them while still holding the store lock, so subscribers see events
//! in seq order with no gaps.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use tern_protocol::{
    ErrorCode, Event, Message, Project, ProjectId, ProtoError, Request, Response, Role, Snapshot,
    Thread, ThreadId, ThreadStatus,
};
use tokio::sync::broadcast;

pub type SeqEvent = (u64, Event);

pub struct Store {
    db: Connection,
    bus: broadcast::Sender<SeqEvent>,
}

/// Everything a new connection needs, captured atomically.
pub struct Attach {
    pub head: u64,
    pub snapshot: Option<Snapshot>,
    pub replay: Vec<SeqEvent>,
    pub live: broadcast::Receiver<SeqEvent>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn bad(msg: impl Into<String>) -> ProtoError {
    ProtoError {
        code: ErrorCode::BadRequest,
        message: msg.into(),
    }
}

fn internal(e: impl std::fmt::Display) -> ProtoError {
    ProtoError {
        code: ErrorCode::Internal,
        message: e.to_string(),
    }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects(
    id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, name TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS threads(
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id), title TEXT NOT NULL,
    status INTEGER NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS messages(
    id INTEGER PRIMARY KEY, thread_id TEXT NOT NULL REFERENCES threads(id),
    role INTEGER NOT NULL, text TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY, payload BLOB NOT NULL);
";

fn status_to_i(s: ThreadStatus) -> i64 {
    match s {
        ThreadStatus::Idle => 0,
        ThreadStatus::Working => 1,
    }
}

fn status_from_i(i: i64) -> ThreadStatus {
    if i == 1 {
        ThreadStatus::Working
    } else {
        ThreadStatus::Idle
    }
}

fn role_to_i(r: Role) -> i64 {
    match r {
        Role::User => 0,
        Role::Assistant => 1,
    }
}

fn role_from_i(i: i64) -> Role {
    if i == 0 { Role::User } else { Role::Assistant }
}

fn project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId(r.get(0)?),
        path: r.get(1)?,
        name: r.get(2)?,
    })
}

fn thread_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Thread> {
    Ok(Thread {
        id: ThreadId(r.get(0)?),
        project_id: ProjectId(r.get(1)?),
        title: r.get(2)?,
        status: status_from_i(r.get(3)?),
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

const THREAD_COLS: &str = "id, project_id, title, status, created_at, updated_at";

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        db.execute_batch(SCHEMA)?;
        let (bus, _) = broadcast::channel(1024);
        Ok(Self { db, bus })
    }

    fn head(&self) -> Result<u64> {
        let head: Option<i64> = self
            .db
            .query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0))?;
        Ok(head.unwrap_or(0) as u64)
    }

    fn snapshot(&self) -> Result<Snapshot> {
        let projects = self
            .db
            .prepare("SELECT id, path, name FROM projects ORDER BY created_at, id")?
            .query_map([], project_row)?
            .collect::<rusqlite::Result<_>>()?;
        let threads = self
            .db
            .prepare(&format!(
                "SELECT {THREAD_COLS} FROM threads ORDER BY created_at, id"
            ))?
            .query_map([], thread_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Snapshot { projects, threads })
    }

    fn events_after(&self, seq: u64) -> Result<Vec<SeqEvent>> {
        let mut stmt = self
            .db
            .prepare("SELECT seq, payload FROM events WHERE seq > ?1 ORDER BY seq")?;
        let rows = stmt.query_map([seq as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, payload) = row?;
            out.push((seq as u64, postcard::from_bytes(&payload)?));
        }
        Ok(out)
    }

    /// Subscribe and read the catch-up data under one lock, so nothing is missed or duplicated.
    pub fn attach(&self, last_seq: Option<u64>) -> Result<Attach> {
        let live = self.bus.subscribe();
        let head = self.head()?;
        let first: Option<i64> = self
            .db
            .query_row("SELECT MIN(seq) FROM events", [], |r| r.get(0))?;
        // The log is replayable if `n` is at most the head and every event after it is still stored.
        let replayable = |n: u64| n <= head && first.is_none_or(|f| n + 1 >= f as u64);
        match last_seq.filter(|&n| replayable(n)) {
            Some(n) => Ok(Attach {
                head,
                snapshot: None,
                replay: self.events_after(n)?,
                live,
            }),
            None => Ok(Attach {
                head,
                snapshot: Some(self.snapshot()?),
                replay: Vec::new(),
                live,
            }),
        }
    }

    pub fn handle(&mut self, req: Request) -> Result<Response, ProtoError> {
        match req {
            Request::ListProjects => Ok(Response::Projects(
                self.snapshot().map_err(internal)?.projects,
            )),
            Request::AddProject { path } => self.add_project(path),
            Request::CreateThread { project_id, title } => self.create_thread(project_id, title),
            Request::SendPrompt { thread_id, text } => self.send_prompt(thread_id, text),
            Request::GetMessages { thread_id } => self.get_messages(thread_id),
        }
    }

    /// Run `f` in a transaction, then broadcast the events it appended.
    fn mutate<T>(
        &mut self,
        f: impl FnOnce(&Transaction<'_>, &mut Vec<SeqEvent>) -> Result<T, ProtoError>,
    ) -> Result<T, ProtoError> {
        let tx = self.db.transaction().map_err(internal)?;
        let mut events = Vec::new();
        let out = f(&tx, &mut events)?;
        tx.commit().map_err(internal)?;
        for ev in events {
            // No receivers is fine.
            let _ = self.bus.send(ev);
        }
        Ok(out)
    }

    fn add_project(&mut self, path: String) -> Result<Response, ProtoError> {
        let p = Path::new(&path);
        if !p.is_dir() {
            return Err(bad(format!("not a directory: {path}")));
        }
        let name = p
            .file_name()
            .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
        let project = Project {
            id: ProjectId(new_id()),
            path,
            name,
        };
        self.mutate(|tx, events| {
            let res = tx.execute(
                "INSERT INTO projects(id, path, name, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![project.id.0, project.path, project.name, now_ms()],
            );
            match res {
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    return Err(bad("project already added"));
                }
                other => other.map_err(internal)?,
            };
            append(tx, events, Event::ProjectAdded(project.clone()))?;
            Ok(Response::Project(project))
        })
    }

    fn create_thread(
        &mut self,
        project_id: ProjectId,
        title: String,
    ) -> Result<Response, ProtoError> {
        self.mutate(|tx, events| {
            let exists = tx
                .query_row(
                    "SELECT 1 FROM projects WHERE id = ?1",
                    [&project_id.0],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?;
            if exists.is_none() {
                return Err(ProtoError {
                    code: ErrorCode::NotFound,
                    message: "no such project".into(),
                });
            }
            let now = now_ms();
            let thread = Thread {
                id: ThreadId(new_id()),
                project_id,
                title,
                created_at: now,
                updated_at: now,
                status: ThreadStatus::Idle,
            };
            tx.execute(
                "INSERT INTO threads(id, project_id, title, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![
                    thread.id.0,
                    thread.project_id.0,
                    thread.title,
                    status_to_i(thread.status),
                    now
                ],
            )
            .map_err(internal)?;
            append(tx, events, Event::ThreadCreated(thread.clone()))?;
            Ok(Response::Thread(thread))
        })
    }

    fn get_messages(&self, thread_id: ThreadId) -> Result<Response, ProtoError> {
        let exists = self
            .db
            .query_row(
                "SELECT 1 FROM threads WHERE id = ?1",
                [&thread_id.0],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?;
        if exists.is_none() {
            return Err(ProtoError {
                code: ErrorCode::NotFound,
                message: "no such thread".into(),
            });
        }
        let messages = self
            .db
            .prepare(
                "SELECT id, role, text, created_at FROM messages WHERE thread_id = ?1 ORDER BY id",
            )
            .map_err(internal)?
            .query_map([&thread_id.0], |r| {
                Ok(Message {
                    id: r.get(0)?,
                    thread_id: thread_id.clone(),
                    role: role_from_i(r.get(1)?),
                    text: r.get(2)?,
                    created_at: r.get(3)?,
                })
            })
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)?;
        Ok(Response::Messages(messages))
    }

    fn send_prompt(&mut self, thread_id: ThreadId, text: String) -> Result<Response, ProtoError> {
        self.mutate(|tx, events| {
            let now = now_ms();
            let changed = tx
                .execute("UPDATE threads SET updated_at = ?2 WHERE id = ?1", params![thread_id.0, now])
                .map_err(internal)?;
            if changed == 0 {
                return Err(ProtoError { code: ErrorCode::NotFound, message: "no such thread".into() });
            }
            // TODO(M1): hand the prompt to a provider; until then echo it back.
            for (role, text) in [(Role::User, text.clone()), (Role::Assistant, format!("echo: {text}"))] {
                tx.execute(
                    "INSERT INTO messages(thread_id, role, text, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![thread_id.0, role_to_i(role), text, now],
                )
                .map_err(internal)?;
                append(tx, events, Event::MessageAppended { thread_id: thread_id.clone(), role, text })?;
            }
            let thread = tx
                .query_row(
                    &format!("SELECT {THREAD_COLS} FROM threads WHERE id = ?1"),
                    [&thread_id.0],
                    thread_row,
                )
                .map_err(internal)?;
            append(tx, events, Event::ThreadUpdated(thread))?;
            Ok(Response::Ok)
        })
    }
}

fn append(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    event: Event,
) -> Result<(), ProtoError> {
    let payload = postcard::to_stdvec(&event).map_err(internal)?;
    tx.execute("INSERT INTO events(payload) VALUES (?1)", [payload])
        .map_err(internal)?;
    events.push((tx.last_insert_rowid() as u64, event));
    Ok(())
}
