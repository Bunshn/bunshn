//! One terminal per thread: a shell on a pseudo-terminal in the thread's workspace. What agents
//! run on terminals of their own is in `runs.rs`.
//!
//! Output is broadcast as `TerminalOutput` (live only) and the last `SCROLLBACK` bytes are
//! kept, so a client that (re)attaches replays them first. Every output chunk carries its
//! byte offset, so replay and live output join without gaps or repeats.

use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use bunshn_protocol::{EphemeralEvent, ThreadId};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::{
    runs::Runs,
    store::{Store, lock},
};

/// Output kept for re-attaching clients.
const SCROLLBACK: usize = 256 * 1024;

/// The most output one event carries: the live-event channel holds up to 1024 events for
/// slow clients.
const CHUNK: usize = 16 * 1024;
/// How long gathering waits for the next read before sending what it has.
const GATHER_GAP: Duration = Duration::from_millis(2);
/// The longest output is held back while more keeps arriving.
const GATHER_MAX: Duration = Duration::from_millis(8);
/// How long a shell may take to end after a hangup, before it is killed.
#[cfg(unix)]
const HANGUP: Duration = Duration::from_secs(2);

/// The next output to send: one read, plus any that follow it closely (each within
/// `GATHER_GAP`, for at most `GATHER_MAX`, until it reaches `CHUNK` bytes). `None` once the pty
/// closed and everything was sent. A keystroke's echo waits at most `GATHER_GAP`.
fn gather(rx: &Receiver<Vec<u8>>) -> Option<Vec<u8>> {
    let mut data = rx.recv().ok()?;
    let start = Instant::now();
    while data.len() < CHUNK {
        let left = GATHER_MAX.saturating_sub(start.elapsed());
        match rx.recv_timeout(GATHER_GAP.min(left)) {
            Ok(more) => data.extend_from_slice(&more),
            Err(_) => break,
        }
    }
    Some(data)
}

#[derive(Default)]
pub struct Scroll {
    buf: VecDeque<u8>,
    /// Bytes printed since the start.
    pub end: u64,
}

impl Scroll {
    /// Add output, and return where it starts.
    pub fn push(&mut self, data: &[u8]) -> u64 {
        let offset = self.end;
        self.end += data.len() as u64;
        self.buf.extend(data);
        let extra = self.buf.len().saturating_sub(SCROLLBACK);
        self.buf.drain(..extra);
        offset
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.buf.iter().copied().collect()
    }
}

/// On Windows the programs in a terminal, and the threads that read it, end only when `master`
/// is dropped: once the shell has gone, nothing may keep a `Pty`.
pub struct Pty {
    master: Box<dyn MasterPty + Send>,
    /// To the thread that writes: it waits while no program reads.
    pub typed: Sender<Vec<u8>>,
    /// Its columns and rows.
    size: (u16, u16),
}

impl Pty {
    pub fn resize(&mut self, size: PtySize) -> Result<()> {
        self.master.resize(size)?;
        self.size = (size.cols, size.rows);
        Ok(())
    }
}

/// Run `cmd` on a new pseudo-terminal. `on_output` gets what it writes, in order; the receiver
/// closes after the last of it, once the `Pty` is dropped.
pub fn start(
    mut cmd: CommandBuilder,
    cols: u16,
    rows: u16,
    mut on_output: impl FnMut(Vec<u8>) + Send + 'static,
) -> Result<(Pty, Box<dyn Child + Send + Sync>, Receiver<()>)> {
    let size = size(cols, rows);
    let pair = native_pty_system()
        .openpty(size)
        .context("opening a pseudo-terminal")?;
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let child = pair
        .slave
        .spawn_command(cmd)
        .context("starting the shell")?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let (typed, keys) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        while let Ok(data) = keys.recv()
            && writer.write_all(&data).is_ok()
            && writer.flush().is_ok()
        {}
    });
    // Reader: until the pty closes. ConPTY hands over output about a line at a time, so a
    // second thread gathers reads into fewer, larger events (see `gather`).
    let (chunks, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if chunks.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let (open, written) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        while let Some(data) = gather(&rx) {
            on_output(data);
        }
        drop(open);
    });
    let pty = Pty {
        master: pair.master,
        typed,
        size: (size.cols, size.rows),
    };
    Ok((pty, child, written))
}

struct Term {
    pty: Mutex<Pty>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    out: Arc<Mutex<Scroll>>,
    /// Closes once the shell has ended.
    #[cfg(unix)]
    ended: Mutex<Receiver<()>>,
    #[cfg(unix)]
    tree: crate::job::Tree,
}

#[cfg(unix)]
impl Term {
    /// Elsewhere than on Windows `killer` only hangs up, which a shell can ignore, and which bash
    /// misses while it makes its prompt.
    fn kill_if_it_stays(&self, until: Instant) {
        let left = until.saturating_duration_since(Instant::now());
        let left = lock(&self.ended).recv_timeout(left);
        if left == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            self.tree.kill();
        }
    }
}

#[derive(Clone)]
pub struct Terminals {
    store: Arc<Mutex<Store>>,
    map: Arc<Mutex<HashMap<ThreadId, Arc<Term>>>>,
    pub runs: Runs,
}

pub fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(1, 300),
        cols: cols.clamp(2, 500),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// The shell to run: `BUNSHN_SHELL`, else PowerShell (pwsh if installed) on Windows and
/// `$SHELL` (or `/bin/sh`) elsewhere.
pub fn shell() -> OsString {
    if let Some(s) = std::env::var_os("BUNSHN_SHELL") {
        return s;
    }
    if cfg!(windows) {
        let pwsh = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("pwsh.exe").is_file()));
        if pwsh { "pwsh.exe" } else { "powershell.exe" }.into()
    } else {
        std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into())
    }
}

impl Terminals {
    pub fn new(store: Arc<Mutex<Store>>) -> Self {
        Self {
            runs: Runs::new(store.clone()),
            store,
            map: Default::default(),
        }
    }

    /// Attach to the thread's terminal, starting it in `cwd` if none runs. Returns the
    /// scrollback, its end offset, and whether the terminal is new.
    #[allow(clippy::disallowed_methods)]
    pub fn open(
        &self,
        thread_id: &ThreadId,
        cwd: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(Vec<u8>, u64, bool)> {
        let mut map = lock(&self.map);
        if let Some(t) = map.get(thread_id) {
            let _ = lock(&t.pty).resize(size(cols, rows));
            let out = lock(&t.out);
            return Ok((out.bytes(), out.end, false));
        }
        let mut cmd = CommandBuilder::new(shell());
        if cfg!(windows) && std::env::var_os("BUNSHN_SHELL").is_none() {
            cmd.arg("-NoLogo");
        }
        cmd.cwd(cwd);
        let out = Arc::new(Mutex::new(Scroll::default()));
        let (store, scroll, id) = (self.store.clone(), out.clone(), thread_id.clone());
        let (pty, mut child, _) = start(cmd, cols, rows, move |data| {
            // Offsets and broadcast order stay in step under the lock.
            let mut scroll = lock(&scroll);
            let offset = scroll.push(&data);
            lock(&store).ephemeral(EphemeralEvent::TerminalOutput {
                thread_id: id.clone(),
                offset,
                data,
            });
        })?;
        #[cfg(unix)]
        let (runs, ended) = std::sync::mpsc::channel();
        let term = Arc::new(Term {
            pty: Mutex::new(pty),
            killer: Mutex::new(child.clone_killer()),
            out,
            #[cfg(unix)]
            ended: Mutex::new(ended),
            #[cfg(unix)]
            tree: crate::job::contain_pty(&*child),
        });
        map.insert(thread_id.clone(), term.clone());
        drop(map);

        // Waiter: when the shell ends, drop the terminal (closing the pty ends the reader;
        // ConPTY needs this) and say so.
        let (store, map, id) = (self.store.clone(), self.map.clone(), thread_id.clone());
        std::thread::spawn(move || {
            let code = child.wait().ok().map(|s| s.exit_code() as i32);
            #[cfg(unix)]
            drop::<Sender<()>>(runs);
            {
                let mut map = lock(&map);
                if map.get(&id).is_some_and(|t| Arc::ptr_eq(t, &term)) {
                    map.remove(&id);
                }
                // Under the lock, so that it comes before all of a newer shell; once there is
                // one, clients would take it for that one's end.
                if !map.contains_key(&id) {
                    lock(&store).ephemeral(EphemeralEvent::TerminalExited {
                        thread_id: id,
                        code,
                    });
                }
            }
            // After the event: older Windows waits here for the terminal's other programs.
            drop(term);
        });
        Ok((Vec::new(), 0, true))
    }

    /// How many shells are open.
    /// The threads that have a terminal open.
    pub fn open_threads(&self) -> Vec<ThreadId> {
        lock(&self.map).keys().cloned().collect()
    }

    fn get(&self, thread_id: &ThreadId) -> Result<Arc<Term>> {
        lock(&self.map)
            .get(thread_id)
            .cloned()
            .context("the thread has no terminal open")
    }

    /// The scrollback, its end offset, and the columns and rows it is written for. Nothing about
    /// the terminal changes.
    pub fn watch(&self, thread_id: &ThreadId) -> Result<(Vec<u8>, u64, (u16, u16))> {
        let t = self.get(thread_id)?;
        let size = lock(&t.pty).size;
        let out = lock(&t.out);
        Ok((out.bytes(), out.end, size))
    }

    /// Write input, once the programs have read what came before it.
    pub fn input(&self, thread_id: &ThreadId, data: Vec<u8>) -> Result<()> {
        let term = self.get(thread_id)?;
        let sent = lock(&term.pty).typed.send(data);
        sent.ok().context("the terminal has closed")
    }

    pub fn resize(&self, thread_id: &ThreadId, cols: u16, rows: u16) -> Result<()> {
        let t = self.get(thread_id)?;
        lock(&t.pty).resize(size(cols, rows))
    }

    /// End everything the thread has on terminals.
    pub fn close(&self, thread_id: &ThreadId) {
        self.close_shell(thread_id);
        self.runs.close(thread_id);
    }

    /// Kill the thread's shell, if any. `TerminalExited` follows, unless a new one is open by then.
    pub fn close_shell(&self, thread_id: &ThreadId) {
        // Out of the map at once, so an open right after starts a fresh shell.
        let t = lock(&self.map).remove(thread_id);
        if let Some(t) = t {
            let _ = lock(&t.killer).kill();
            #[cfg(unix)]
            std::thread::spawn(move || t.kill_if_it_stays(Instant::now() + HANGUP));
        }
    }

    /// End everything, before the server does. Shells have `HANGUP` for it, all together.
    pub fn close_all(&self) {
        self.runs.close_all();
        let all: Vec<_> = lock(&self.map).values().cloned().collect();
        for t in &all {
            let _ = lock(&t.killer).kill();
        }
        #[cfg(unix)]
        {
            let until = Instant::now() + HANGUP;
            all.iter().for_each(|t| t.kill_if_it_stays(until));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::mpsc::RecvTimeoutError;

    use tokio::sync::broadcast;

    use super::*;
    use crate::temp::temp_dir;

    const LONG: Duration = Duration::from_secs(30);

    struct Rig {
        terms: Terminals,
        dir: String,
        events: broadcast::Receiver<EphemeralEvent>,
    }

    impl Rig {
        fn new() -> Self {
            let store = Store::open(&temp_dir("shells").join("t.db")).unwrap();
            Self {
                events: store.attach(None).unwrap().ephemeral,
                terms: Terminals::new(Arc::new(Mutex::new(store))),
                dir: temp_dir("shells-work").to_string_lossy().into_owned(),
            }
        }

        fn open(&self, id: &ThreadId) -> Arc<Term> {
            assert!(self.terms.open(id, &self.dir, 80, 24).unwrap().2);
            self.terms.get(id).unwrap()
        }

        fn types(&self, id: &ThreadId, line: &str) {
            let line = format!("{line}\r").into_bytes();
            self.terms.input(id, line).unwrap();
        }
    }

    fn ended(t: &Term) -> bool {
        lock(&t.ended).recv_timeout(LONG) == Err(RecvTimeoutError::Disconnected)
    }

    /// "Restart" opens a new shell while the old one may still take its time.
    #[test]
    fn a_shell_that_ends_late_does_not_end_the_new_one() {
        let mut rig = Rig::new();
        let id = ThreadId("t".into());
        let old = rig.open(&id);
        lock(&rig.terms.map).remove(&id);
        rig.open(&id);
        old.tree.kill();
        assert!(ended(&old));
        rig.types(&id, "exit 7");
        let code = loop {
            if let EphemeralEvent::TerminalExited { code, .. } = rig.events.blocking_recv().unwrap()
            {
                break code;
            }
        };
        assert_eq!(code, Some(7), "of the new shell");
    }

    #[test]
    fn no_shell_outlives_the_server() {
        let mut rig = Rig::new();
        let ids = ["a", "b"].map(|id| ThreadId(id.into()));
        let all = ids.each_ref().map(|id| {
            let t = rig.open(id);
            rig.types(id, "trap '' HUP; echo deaf-$((6*7))");
            let mut said = Vec::new();
            while !String::from_utf8_lossy(&said).contains("deaf-42") {
                if let EphemeralEvent::TerminalOutput {
                    thread_id, data, ..
                } = rig.events.blocking_recv().unwrap()
                    && thread_id == *id
                {
                    said.extend(data);
                }
            }
            t
        });
        rig.terms.close_all();
        assert!(all.iter().all(|t| ended(t)));
    }
}
