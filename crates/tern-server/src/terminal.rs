//! One terminal per thread: a shell on a pseudo-terminal in the thread's workspace.
//!
//! Output is broadcast as `TerminalOutput` (live only) and the last `SCROLLBACK` bytes are
//! kept, so a client that (re)attaches replays them first. Every output chunk carries its
//! byte offset, so replay and live output join without gaps or repeats.

use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tern_protocol::{EphemeralEvent, ThreadId};

use crate::store::Store;

/// Output kept for re-attaching clients.
const SCROLLBACK: usize = 256 * 1024;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Scroll {
    buf: VecDeque<u8>,
    /// Bytes printed since the start.
    end: u64,
}

struct Term {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    out: Mutex<Scroll>,
}

#[derive(Clone)]
pub struct Terminals {
    store: Arc<Mutex<Store>>,
    map: Arc<Mutex<HashMap<ThreadId, Arc<Term>>>>,
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(1, 300),
        cols: cols.clamp(2, 500),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// The shell to run: `TERN_SHELL`, else PowerShell (pwsh if installed) on Windows and
/// `$SHELL` (or `/bin/sh`) elsewhere.
fn shell() -> CommandBuilder {
    if let Some(s) = std::env::var_os("TERN_SHELL") {
        return CommandBuilder::new(s);
    }
    if cfg!(windows) {
        let pwsh = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("pwsh.exe").is_file()));
        let mut c = CommandBuilder::new(if pwsh { "pwsh.exe" } else { "powershell.exe" });
        c.arg("-NoLogo");
        c
    } else {
        CommandBuilder::new(std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into()))
    }
}

impl Terminals {
    pub fn new(store: Arc<Mutex<Store>>) -> Self {
        Self {
            store,
            map: Default::default(),
        }
    }

    /// Attach to the thread's terminal, starting it in `cwd` if none runs. Returns the
    /// scrollback, its end offset, and whether the terminal is new.
    pub fn open(
        &self,
        thread_id: &ThreadId,
        cwd: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(Vec<u8>, u64, bool)> {
        let mut map = lock(&self.map);
        if let Some(t) = map.get(thread_id) {
            let _ = lock(&t.master).resize(size(cols, rows));
            let out = lock(&t.out);
            return Ok((out.buf.iter().copied().collect(), out.end, false));
        }
        let pair = native_pty_system()
            .openpty(size(cols, rows))
            .context("opening a pseudo-terminal")?;
        let mut cmd = shell();
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .context("starting the shell")?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let term = Arc::new(Term {
            writer: Mutex::new(pair.master.take_writer()?),
            master: Mutex::new(pair.master),
            killer: Mutex::new(child.clone_killer()),
            out: Mutex::new(Scroll {
                buf: VecDeque::new(),
                end: 0,
            }),
        });
        map.insert(thread_id.clone(), term.clone());
        drop(map);

        // Reader: until the pty closes.
        let (store, t, id) = (self.store.clone(), term.clone(), thread_id.clone());
        std::thread::spawn(move || {
            // 16 KiB chunks: the live-event channel holds up to 1024 of them for slow clients.
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let data = buf[..n].to_vec();
                // Offsets and broadcast order stay in step under the lock.
                let mut out = lock(&t.out);
                let offset = out.end;
                out.end += n as u64;
                out.buf.extend(&data);
                let extra = out.buf.len().saturating_sub(SCROLLBACK);
                out.buf.drain(..extra);
                lock(&store).ephemeral(EphemeralEvent::TerminalOutput {
                    thread_id: id.clone(),
                    offset,
                    data,
                });
            }
        });

        // Waiter: when the shell ends, drop the terminal (closing the pty ends the reader;
        // ConPTY needs this) and say so.
        let (store, map, id) = (self.store.clone(), self.map.clone(), thread_id.clone());
        std::thread::spawn(move || {
            let code = child.wait().ok().map(|s| s.exit_code() as i32);
            {
                let mut map = lock(&map);
                if map.get(&id).is_some_and(|t| Arc::ptr_eq(t, &term)) {
                    map.remove(&id);
                }
            }
            drop(term);
            lock(&store).ephemeral(EphemeralEvent::TerminalExited {
                thread_id: id,
                code,
            });
        });
        Ok((Vec::new(), 0, true))
    }

    fn get(&self, thread_id: &ThreadId) -> Result<Arc<Term>> {
        lock(&self.map)
            .get(thread_id)
            .cloned()
            .context("the thread has no terminal open")
    }

    /// Write input; blocks while the shell is not reading, so call it off the runtime.
    pub fn input(&self, thread_id: &ThreadId, data: &[u8]) -> Result<()> {
        let t = self.get(thread_id)?;
        let mut w = lock(&t.writer);
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    pub fn resize(&self, thread_id: &ThreadId, cols: u16, rows: u16) -> Result<()> {
        let t = self.get(thread_id)?;
        lock(&t.master).resize(size(cols, rows))?;
        Ok(())
    }

    /// Kill the thread's shell, if any. `TerminalExited` follows.
    pub fn close(&self, thread_id: &ThreadId) {
        if let Some(t) = lock(&self.map).get(thread_id).cloned() {
            let _ = lock(&t.killer).kill();
        }
    }

    pub fn close_all(&self) {
        let all: Vec<_> = lock(&self.map).values().cloned().collect();
        for t in all {
            let _ = lock(&t.killer).kill();
        }
    }
}
