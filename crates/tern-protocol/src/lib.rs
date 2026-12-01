//! Wire protocol shared by the Tern server and clients.
//!
//! Frames are a `u32` little-endian length prefix followed by `postcard` bytes.
//! postcard encodes enum variants and struct fields by position, so changes are
//! append-only: add new variants and fields at the end, never reorder, rename
//! or remove.

mod frame;

pub use frame::{FrameError, MAX_FRAME, decode, encode, read_frame, write_frame};

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
/// Default QUIC (UDP) listen address.
pub const DEFAULT_ADDR: &str = "127.0.0.1:7878";
/// QUIC ALPN protocol id.
pub const ALPN: &[u8] = b"tern/1";

/// Application close codes used when the server rejects a connection.
pub mod close {
    pub const UNAUTHORIZED: u32 = 1;
    pub const VERSION_MISMATCH: u32 = 2;
    pub const BAD_HELLO: u32 = 3;
    pub const LAGGED: u32 = 4;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProjectId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThreadId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThreadStatus {
    Idle,
    Working,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Unix milliseconds.
    pub updated_at: i64,
    pub status: ThreadStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Monotonic per database; orders messages.
    pub id: i64,
    pub thread_id: ThreadId,
    pub role: Role,
    pub text: String,
    /// Unix milliseconds.
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    ListProjects,
    AddProject {
        path: String,
    },
    CreateThread {
        project_id: ProjectId,
        title: String,
    },
    SendPrompt {
        thread_id: ThreadId,
        text: String,
    },
    GetMessages {
        thread_id: ThreadId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Ok,
    Projects(Vec<Project>),
    Project(Project),
    Thread(Thread),
    Messages(Vec<Message>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    BadRequest,
    NotFound,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtoError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    ProjectAdded(Project),
    ThreadCreated(Thread),
    ThreadUpdated(Thread),
    MessageAppended {
        thread_id: ThreadId,
        role: Role,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// Must be the first message on the stream.
    Hello {
        protocol_version: u32,
        token: String,
        /// Last event seq the client has applied, if reconnecting.
        last_seq: Option<u64>,
    },
    Request {
        id: u64,
        req: Request,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMsg {
    /// `seq` is the log head at connect time. `snapshot` is `None` when the
    /// missed events are replayed as `Event` frames instead.
    Welcome {
        server_version: String,
        protocol_version: u32,
        seq: u64,
        snapshot: Option<Snapshot>,
    },
    Response {
        id: u64,
        result: Result<Response, ProtoError>,
    },
    Event {
        seq: u64,
        event: Event,
    },
}

/// Contents of the server's `pairing.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub addr: String,
    /// Lowercase hex SHA-256 of the server certificate (DER).
    pub cert_sha256: String,
    pub token: String,
}
