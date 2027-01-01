//! What is typed or attached and not yet with its server, on this device's own disk: typed without
//! a connection, or on a slow one. It outlives the app, and the next connect settles it with what
//! the server has (`unsent.rs`).

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bunshn_protocol::{MessageTo, ThreadId, UNSENT_HERE, UNSENT_UNDONE, Unsent, unsent_aside};
use serde_json::Value;

use crate::{edit::Base, outbox::Waiting};

/// The most bytes of attached files that are kept. More than that stays in memory only.
const MAX_FILES: u64 = 256 << 20;
/// The same for the texts; one of them has at most `MAX_UNSENT`.
const MAX_TEXTS: usize = 8 << 20;
const LIST: &str = "list.json";
/// To the user, when there is no `Store`.
const NOT_KEPT: &str = "Until you start Bunshn again, drafts are not being kept on this device: \
                        what you type or attach without a connection is lost when you close it.";

#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    /// Whose server is to have it.
    pub env: String,
    pub now: Unsent,
    /// What that server had when this was typed.
    pub had: Unsent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub env: String,
    pub to: MessageTo,
    pub name: String,
    pub size: u64,
    /// Its bytes: [`Store::read`].
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Here {
    pub texts: Vec<Text>,
    pub files: Vec<File>,
}

/// A file that the user edited and that is not saved yet (`edit.rs`).
#[derive(Debug, Clone, PartialEq)]
pub struct Edited {
    pub env: String,
    pub thread: ThreadId,
    pub path: String,
    /// The folder that the thread worked in. The same path in another one is another file.
    pub folder: String,
    pub base: Base,
    pub text: String,
}

type EditedEntry = (
    String,
    ThreadId,
    String,
    String,
    (Option<String>, String),
    String,
);

/// `Here` as it is written.
type TextEntry = (String, Unsent, Unsent);
type FileEntry = (String, MessageTo, String, String);
type List = (Vec<TextEntry>, Vec<FileEntry>);

pub struct Store {
    dir: PathBuf,
    disk: Mutex<Disk>,
    /// The files that the list on the disk names.
    listed: Mutex<HashSet<String>>,
    failed: AtomicBool,
    /// Of the list of edited files that is written.
    edited: Mutex<u64>,
    /// Of the list of messages that wait to be sent.
    waiting: Mutex<u64>,
    /// That list could not be read, nor set aside: it is not to be written.
    sealed: AtomicBool,
    /// Held while the app runs.
    _lock: fs::File,
}

#[derive(Default)]
struct Disk {
    /// Of the list that is written.
    version: u64,
    /// The sizes of the files, by id.
    files: HashMap<String, u64>,
    /// To be deleted once a list without them is written.
    gone: Vec<String>,
}

/// What `Store::open` found.
#[derive(Default)]
pub struct Opened {
    /// `None`: another copy of the app has the folder, or it cannot be used. Nothing is kept then.
    pub store: Option<Store>,
    pub here: Here,
    /// For the user: something was set aside, and where it is, or nothing is kept.
    pub note: Option<String>,
}

/// The list and the sizes of the files it names. `whole`: every entry could be read.
struct Read {
    here: Here,
    sizes: HashMap<String, u64>,
    whole: bool,
}

fn read_list(dir: &Path) -> io::Result<Read> {
    let list = match fs::read(dir.join(LIST)) {
        Ok(list) => list,
        Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::to_vec(&List::default())?,
        Err(e) => return Err(e),
    };
    let (texts, files): (Vec<Value>, Vec<Value>) = serde_json::from_slice(&list)?;
    let entries = texts.len() + files.len();
    let texts = texts
        .into_iter()
        .filter_map(|t| serde_json::from_value(t).ok());
    let texts: Vec<_> = texts
        .map(|(env, now, had): TextEntry| Text { env, now, had })
        .collect();
    let files = files
        .into_iter()
        .filter_map(|f| serde_json::from_value(f).ok());
    let files: Vec<FileEntry> = files.collect();
    let whole = texts.len() + files.len() == entries;
    let mut sizes = HashMap::new();
    for f in fs::read_dir(dir)? {
        let f = f?;
        let id = f.file_name().to_string_lossy().into_owned();
        if files.iter().any(|(.., of)| *of == id) {
            sizes.insert(id, f.metadata()?.len());
        }
    }
    // Only names that are in the folder: the list says nothing about other places.
    let files = files.into_iter().filter_map(|(env, to, name, id)| {
        let size = *sizes.get(&id)?;
        Some(File {
            env,
            to,
            name,
            size,
            id,
        })
    });
    let files = files.collect();
    Ok(Read {
        here: Here { texts, files },
        sizes,
        whole,
    })
}

/// Only one copy of the app writes in the folder. Waits a moment for one that is ending.
fn lock(data_dir: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(data_dir)?;
    let file = fs::File::create(data_dir.join(format!("{UNSENT_HERE}.lock")))?;
    for _ in 0..10 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
            // A system without locks, such as an older Android, runs an app once.
            Err(fs::TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => {
                return Ok(file);
            }
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    Err(io::ErrorKind::WouldBlock.into())
}

/// What undoing an update set aside, to be told once.
fn undone(data_dir: &Path) -> Option<String> {
    let told = data_dir.join(UNSENT_UNDONE);
    let names = fs::read_to_string(&told).ok()?;
    let _ = fs::remove_file(told);
    let mut names: Vec<_> = names.lines().collect();
    names.dedup();
    names.retain(|n| !n.is_empty() && data_dir.join(n).is_dir());
    (!names.is_empty()).then(|| {
        format!(
            "An update was undone. What you had typed or attached with the new version and was \
             not sent is kept in Bunshn's data, in: {}.",
            names.join(", ")
        )
    })
}

/// Put the folder aside as it is, with what cannot be read, and go on with the rest of it.
fn set_aside(dir: &Path, here: &Here) -> io::Result<PathBuf> {
    let new = dir.with_extension("new");
    let _ = fs::remove_dir_all(&new);
    fs::create_dir_all(&new)?;
    for f in &here.files {
        fs::copy(dir.join(&f.id), new.join(&f.id))?;
    }
    write_list(&new, here)?;
    let aside = unsent_aside(dir.parent().ok_or(io::ErrorKind::NotFound)?);
    fs::rename(dir, &aside)?;
    fs::rename(new, dir)?;
    Ok(aside)
}

impl Store {
    /// What the last run left in the app's folder. Nothing that could not be read is deleted.
    pub fn open(data_dir: &Path) -> Opened {
        let lock = match lock(data_dir) {
            Ok(lock) => lock,
            Err(e) => {
                let why = match e.kind() {
                    io::ErrorKind::WouldBlock => {
                        "Another copy of Bunshn is open with the same data. What you typed or \
                         attached before without a connection shows only there."
                    }
                    _ => "Bunshn cannot write in its data folder.",
                };
                return Opened {
                    note: Some(format!("{why} {NOT_KEPT}")),
                    ..Opened::default()
                };
            }
        };
        let dir = data_dir.join(UNSENT_HERE);
        if !dir.exists() {
            // `set_aside` was cut off before its last step.
            let _ = fs::rename(dir.with_extension("new"), &dir);
        }
        let read = match dir.exists() {
            true => read_list(&dir),
            false => Ok(Read {
                here: Here::default(),
                sizes: HashMap::new(),
                whole: true,
            }),
        };
        let whole = read.as_ref().is_ok_and(|r| r.whole);
        let Read { here, sizes, .. } = read.unwrap_or_else(|_| Read {
            here: Here::default(),
            sizes: HashMap::new(),
            whole: false,
        });
        let mut note = undone(data_dir);
        if whole {
            // What the list does not name was removed, or is half written.
            for f in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let id = f.file_name().to_string_lossy().into_owned();
                if id != LIST && !sizes.contains_key(&id) {
                    let _ = fs::remove_file(f.path());
                }
            }
        } else {
            let what = "Bunshn could not read all of what you had typed or attached without a \
                        connection.";
            match set_aside(&dir, &here) {
                Ok(aside) => {
                    let aside = aside.file_name().unwrap_or_default().to_string_lossy();
                    let more = format!("It is kept in the folder {aside} of Bunshn's data.");
                    let before = note.map(|n| n + " ").unwrap_or_default();
                    note = Some(format!("{before}{what} {more}"));
                }
                // Left alone, for the next start to try again.
                Err(_) => {
                    let before = note.map(|n| n + " ").unwrap_or_default();
                    let again = "The next start tries again.";
                    return Opened {
                        note: Some(format!("{before}{what} {NOT_KEPT} {again}")),
                        ..Opened::default()
                    };
                }
            }
        }
        let listed = here.files.iter().map(|f| f.id.clone()).collect();
        let store = Self {
            dir,
            disk: Mutex::new(Disk {
                files: sizes,
                ..Disk::default()
            }),
            listed: Mutex::new(listed),
            failed: AtomicBool::new(false),
            edited: Mutex::new(0),
            waiting: Mutex::new(0),
            sealed: AtomicBool::new(false),
            _lock: lock,
        };
        Opened {
            store: Some(store),
            here,
            note,
        }
    }

    /// Whether the next start finds this file: a list that names it is on the disk, and the last
    /// one could be written.
    pub fn is_safe(&self, id: &str) -> bool {
        let listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        !self.failed() && listed.contains(id)
    }

    fn disk(&self) -> MutexGuard<'_, Disk> {
        self.disk.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Write the bytes of a file, for a list to name. `None` if there is no room.
    pub fn keep(&self, bytes: &[u8]) -> Option<String> {
        let id = crate::random_hex(16).ok()?;
        {
            let mut disk = self.disk();
            let size = bytes.len() as u64;
            if disk.files.values().sum::<u64>() + size > MAX_FILES {
                return None;
            }
            disk.files.insert(id.clone(), size);
        }
        let written = fs::create_dir_all(&self.dir).and_then(|()| put(&self.dir, &id, bytes));
        if written.is_err() {
            self.remove(&id);
            return None;
        }
        Some(id)
    }

    pub fn read(&self, id: &str) -> io::Result<Vec<u8>> {
        match self.disk().files.contains_key(id) {
            true => fs::read(self.dir.join(id)),
            false => Err(io::ErrorKind::NotFound.into()),
        }
    }

    fn remove(&self, id: &str) {
        if self.disk().files.remove(id).is_some() {
            let _ = fs::remove_file(self.dir.join(id));
        }
    }

    /// Write the list, unless a newer one is there already, then delete the files in `gone`.
    pub fn write(&self, version: u64, here: &Here, gone: &[String]) {
        let mut disk = self.disk();
        disk.gone.extend_from_slice(gone);
        if version > disk.version {
            let written = write_list(&self.dir, here);
            self.failed.store(written.is_err(), Ordering::Relaxed);
            if written.is_err() {
                // The list on the disk still names them.
                return;
            }
            disk.version = version;
            let listed = here.files.iter().map(|f| f.id.clone()).collect();
            *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = listed;
        }
        let gone = std::mem::take(&mut disk.gone);
        drop(disk);
        gone.iter().for_each(|id| self.remove(id));
    }

    /// Beside the folder, which has only what its own list names.
    fn edited_file(&self) -> Option<(&Path, String)> {
        Some((self.dir.parent()?, format!("{UNSENT_HERE}-files.json")))
    }

    /// The files that the last run left unsaved.
    pub fn read_edited(&self) -> Vec<Edited> {
        let file = self.edited_file().map(|(dir, name)| dir.join(name));
        let Some(Ok(list)) = file.map(fs::read) else {
            return Vec::new();
        };
        let list: Vec<Value> = serde_json::from_slice(&list).unwrap_or_default();
        let list = list.into_iter().filter_map(|e| {
            let e: EditedEntry = serde_json::from_value(e).ok()?;
            let (env, thread, path, folder, (version, base), text) = e;
            Some(Edited {
                env,
                thread,
                path,
                folder,
                base: Base {
                    version,
                    text: base,
                },
                text,
            })
        });
        list.collect()
    }

    /// Write that list, unless a newer one is there already. What is too much for it stays in
    /// memory only.
    pub fn write_edited(&self, version: u64, list: &[Edited]) -> io::Result<()> {
        let mut last = self.edited.lock().unwrap_or_else(|e| e.into_inner());
        let Some((dir, name)) = self.edited_file().filter(|_| version > *last) else {
            return Ok(());
        };
        let mut room = MAX_TEXTS;
        let fits = |e: &&Edited| {
            let size = e.text.len() + e.base.text.len();
            let fits = size <= room;
            room -= if fits { size } else { 0 };
            fits
        };
        let list: Vec<EditedEntry> = (list.iter().filter(fits).cloned())
            .map(|e| {
                let base = (e.base.version, e.base.text);
                (e.env, e.thread, e.path, e.folder, base, e.text)
            })
            .collect();
        if list.is_empty() {
            match fs::remove_file(dir.join(name)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        } else {
            put(dir, &name, &serde_json::to_vec(&list)?)?;
        }
        *last = version;
        Ok(())
    }

    /// The messages that wait to be sent, and the bytes of their files, are in a folder of their
    /// own beside the other: an older version of the app knows neither, and deletes what it does
    /// not know. Each file is called by its id; what the list does not name is deleted.
    pub fn waiting_dir(&self) -> PathBuf {
        self.dir.with_file_name(format!("{UNSENT_HERE}-waiting"))
    }

    /// The messages that the last run left. If one cannot be read, the whole folder is kept as it
    /// was under another name; the second says so to the user.
    pub fn read_waiting(&self) -> (Vec<Waiting>, Option<String>) {
        let dir = self.waiting_dir();
        let new = dir.with_extension("new");
        if !dir.exists() {
            // Setting it aside was cut off before its last step.
            let _ = fs::rename(&new, &dir);
        }
        let list = match fs::read(dir.join(LIST)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Vec::new(), None),
            list => list.ok(),
        };
        let all: Option<Vec<Value>> = list.and_then(|l| serde_json::from_slice(&l).ok());
        let whole = all.as_ref().map(Vec::len);
        let all = all.unwrap_or_default();
        let read: Vec<Waiting> = all.iter().filter_map(Waiting::from_json).collect();
        if whole == Some(read.len()) {
            return (read, None);
        }
        let names = (1..).map(|n| format!("{UNSENT_HERE}-waiting-unread-{n}"));
        let free = |n: &String| !dir.with_file_name(n).exists();
        let name = names.into_iter().find(free).unwrap_or_default();
        let aside = || -> io::Result<()> {
            let _ = fs::remove_dir_all(&new);
            fs::create_dir_all(&new)?;
            for f in read.iter().flat_map(|w| &w.files) {
                let from = dir.join(&f.id);
                if is_id(&f.id) && from.exists() {
                    link(&from, &new, &f.id)?;
                }
            }
            put_waiting(&new, &read)?;
            fs::rename(&dir, dir.with_file_name(&name))?;
            fs::rename(&new, &dir)
        };
        let what = "Bunshn could not read a message that waited to be sent.";
        let more = match aside() {
            Ok(()) => format!("It is kept in the folder {name} of Bunshn's data."),
            Err(_) => {
                // Left alone, for the next start to try again.
                self.sealed.store(true, Ordering::Relaxed);
                "Until you start Bunshn again, messages do not wait for a connection.".to_owned()
            }
        };
        (read, Some(format!("{what} {more}")))
    }

    /// Write that list, unless a newer one is there already. A file that it names is taken over
    /// from the message box it was in ([`Self::keep`]): call this before the [`Self::write`] that
    /// lets go of it.
    pub fn write_waiting(&self, version: u64, list: &[Waiting]) -> io::Result<()> {
        let mut last = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        if version <= *last {
            return Ok(());
        }
        if self.sealed.load(Ordering::Relaxed) {
            return Err(io::Error::other(
                "the messages from before could not be read",
            ));
        }
        let dir = self.waiting_dir();
        let files: HashSet<&str> = list
            .iter()
            .flat_map(|w| w.files.iter().map(|f| f.id.as_str()))
            .collect();
        if !list.is_empty() {
            fs::create_dir_all(&dir)?;
        }
        for id in &files {
            // Else the app brings it there itself, as the phone does.
            if !dir.join(id).exists() && self.disk().files.contains_key(*id) {
                link(&self.dir.join(id), &dir, id)?;
            }
        }
        if list.is_empty() {
            match fs::remove_file(dir.join(LIST)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        } else {
            put_waiting(&dir, list)?;
        }
        *last = version;
        let ours = |n: &str| is_id(n.strip_suffix(".tmp").unwrap_or(n));
        for f in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if ours(&name) && !files.contains(name.as_str()) {
                let _ = fs::remove_file(f.path());
            }
        }
        Ok(())
    }

    /// The bytes of a file of a message that waits.
    pub fn read_waiting_file(&self, id: &str) -> io::Result<Vec<u8>> {
        if !is_id(id) {
            return Err(io::ErrorKind::NotFound.into());
        }
        fs::read(self.waiting_dir().join(id)).or_else(|_| self.read(id))
    }

    /// Such a file goes back into a message box: what it is called there. That takes no more room
    /// on the disk, and is done also when that is full.
    pub fn take_back(&self, id: &str) -> Option<String> {
        let new = crate::random_hex(16).ok()?;
        let from = self.waiting_dir().join(id);
        let from = match is_id(id) && from.exists() {
            true => from,
            // It never got there.
            false if self.disk().files.contains_key(id) => self.dir.join(id),
            false => return None,
        };
        fs::create_dir_all(&self.dir).ok()?;
        let size = fs::metadata(&from).ok()?.len();
        link(&from, &self.dir, &new).ok()?;
        self.disk().files.insert(new.clone(), size);
        Some(new)
    }

    /// The last list could not be written: try again.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

fn write_list(dir: &Path, here: &Here) -> io::Result<()> {
    if *here == Here::default() {
        return match fs::remove_file(dir.join(LIST)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let mut room = MAX_TEXTS;
    let fits = |t: &&Text| {
        let size = t.now.text.len() + t.had.text.len();
        let fits = size <= room;
        room -= if fits { size } else { 0 };
        fits
    };
    let texts = here.texts.iter().filter(fits);
    let texts = texts.map(|t| (t.env.clone(), t.now.clone(), t.had.clone()));
    let files = here.files.iter();
    let files = files.map(|f| (f.env.clone(), f.to.clone(), f.name.clone(), f.id.clone()));
    let list: List = (texts.collect(), files.collect());
    fs::create_dir_all(dir)?;
    put(dir, LIST, &serde_json::to_vec(&list)?)
}

fn put_waiting(dir: &Path, list: &[Waiting]) -> io::Result<()> {
    let json: Vec<Value> = list.iter().map(Waiting::to_json).collect();
    put(dir, LIST, &serde_json::to_vec(&json)?)
}

/// What [`Store::keep`] calls a file.
fn is_id(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The same file also in `dir`, whole or not at all. A copy only where the disk knows no links: no
/// file is ever changed, only replaced.
fn link(from: &Path, dir: &Path, name: &str) -> io::Result<()> {
    let to = dir.join(name);
    fs::hard_link(from, &to).or_else(|_| {
        let tmp = dir.join(format!("{name}.tmp"));
        fs::copy(from, &tmp)?;
        fs::rename(tmp, to)
    })
}

/// Whole or not at all, and for this user only.
fn put(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    let _ = fs::remove_file(&tmp);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    io::Write::write_all(&mut opts.open(&tmp)?, bytes)?;
    fs::rename(&tmp, dir.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let data = std::env::temp_dir().join(format!("bunshn-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        data
    }

    fn open(data: &Path) -> (Store, Here) {
        let found = Store::open(data);
        assert_eq!(found.note, None);
        (found.store.expect("nobody else has it"), found.here)
    }

    fn names(dir: &Path) -> Vec<String> {
        let all = fs::read_dir(dir).into_iter().flatten().flatten();
        let mut all: Vec<_> = all.map(|f| f.file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }

    fn to() -> MessageTo {
        MessageTo::Thread(ThreadId("t".into()))
    }

    fn file(id: &str, size: u64) -> File {
        File {
            env: "e".into(),
            to: to(),
            name: "a.txt".into(),
            size,
            id: id.into(),
        }
    }

    fn typed() -> Text {
        Text {
            env: "e".into(),
            now: Unsent {
                text: "half".into(),
                ..Unsent::nothing(to())
            },
            had: Unsent::nothing(to()),
        }
    }

    #[test]
    fn edited_files_outlive_the_app() {
        let data = folder("edited");
        let (store, _) = open(&data);
        assert_eq!(store.read_edited(), []);
        store.write_edited(1, &[]).unwrap();
        let one = Edited {
            env: "e".into(),
            thread: ThreadId("t".into()),
            path: "src/a.rs".into(),
            folder: "/p".into(),
            base: Base {
                version: Some("v".into()),
                text: "a\n".into(),
            },
            text: "b\n".into(),
        };
        // What is too big stays out, and what comes after it does not.
        let big = Edited {
            text: "a".repeat(MAX_TEXTS + 1),
            ..one.clone()
        };
        store.write_edited(3, &[big, one.clone()]).unwrap();
        store.write_edited(2, &[]).unwrap();
        drop(store);
        let (store, here) = open(&data);
        assert_eq!(here, Here::default());
        assert_eq!(store.read_edited(), [one]);
        store.write_edited(1, &[]).unwrap();
        assert_eq!(store.read_edited(), []);
        drop(store);
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn waiting_messages_outlive_the_app_with_their_files() {
        let data = folder("waiting");
        let (store, _) = open(&data);
        assert_eq!(store.read_waiting(), (vec![], None));
        let id = store.keep(b"one").unwrap();
        let mut w = Waiting::new("e".into(), typed().now, 7).unwrap();
        w.files = vec![crate::outbox::HereFile {
            id: id.clone(),
            name: "a.txt".into(),
            size: 3,
            up: None,
        }];
        w.pasted = vec!["p".into()];
        store.write_waiting(2, std::slice::from_ref(&w)).unwrap();
        store.write_waiting(1, &[]).unwrap();
        // The box it was in lets go of it, and the next start cleans that up.
        store.write(1, &Here::default(), std::slice::from_ref(&id));
        assert!(store.read(&id).is_err());
        // Back in a box, it outlives the list that named it.
        let back = store.take_back(&id).unwrap();
        assert_eq!(store.read(&back).unwrap(), b"one");
        drop(store);
        let (store, _) = open(&data);
        assert_eq!(store.read_waiting(), (vec![w], None));
        assert_eq!(store.read_waiting_file(&id).unwrap(), b"one");
        assert!(store.read_waiting_file("../secret").is_err());
        // One from a newer version is not lost.
        let list = store.waiting_dir().join(LIST);
        let whole = fs::read_to_string(&list).unwrap();
        fs::write(&list, whole.replacen('[', r#"[{"env": "e"},"#, 1)).unwrap();
        let (read, note) = store.read_waiting();
        assert!(read.len() == 1 && note.unwrap().contains("unsent-here-waiting-unread-1"));
        assert_eq!(store.read_waiting_file(&id).unwrap(), b"one");
        store.write_waiting(1, &[]).unwrap();
        assert_eq!(names(&store.waiting_dir()), Vec::<String>::new());
        let aside = data.join("unsent-here-waiting-unread-1");
        assert_eq!(fs::read(aside.join(&id)).unwrap(), b"one");
        // A list that is there and cannot be read is not taken for none.
        fs::create_dir_all(&list).unwrap();
        assert!(store.read_waiting().1.is_some());
        drop(store);
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn what_is_only_here_outlives_the_app_and_is_cleaned_up() {
        let data = folder("here");
        let dir = data.join(UNSENT_HERE);
        let (store, here) = open(&data);
        assert_eq!(here, Here::default());
        store.write(1, &here, &[]);
        assert!(!dir.exists(), "nothing to keep makes no folder");

        let (one, two) = (store.keep(b"one").unwrap(), store.keep(b"two!").unwrap());
        assert!(!store.is_safe(&one), "no list names it yet");
        let mut here = Here {
            texts: vec![typed()],
            files: vec![file(&one, 3)],
        };
        store.write(3, &here, &[]);
        assert!(store.is_safe(&one) && !store.is_safe(&two));
        // One that was late does not undo it, and a name is no way out of the folder.
        store.write(2, &Here::default(), &[]);
        fs::write(data.join("secret"), "s").unwrap();
        let mut bad = here.clone();
        bad.files.push(file("../secret", 1));
        store.write(4, &bad, &[]);
        drop(store);
        let (store, found) = open(&data);
        assert_eq!(found, here);
        assert!(store.is_safe(&one));
        assert_eq!(store.read(&one).unwrap(), b"one");
        assert!(store.read("../secret").is_err());
        assert_eq!(names(&dir), [one.as_str(), LIST], "{two} was in no list");

        // Uploaded: its bytes go with the list that does not name it.
        here.files.clear();
        // Not while that cannot be written, as the old one would name nothing.
        fs::create_dir(dir.join("list.json.tmp")).unwrap();
        store.write(1, &here, std::slice::from_ref(&one));
        assert!(store.failed() && dir.join(&one).exists() && !store.is_safe(&one));
        fs::remove_dir(dir.join("list.json.tmp")).unwrap();
        store.write(1, &here, &[]);
        assert_eq!(names(&dir), [LIST]);
        store.write(2, &Here::default(), &[]);
        assert!(names(&dir).is_empty() && !store.failed());

        // No more than fits.
        store.disk().files.insert("big".into(), MAX_FILES - 2);
        assert!(store.keep(b"one").is_none() && store.keep(b"1").is_some());
        drop(store);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn what_cannot_be_read_is_set_aside_and_the_rest_goes_on() {
        let start = |name: &str, change: &dyn Fn(&str) -> String| {
            let data = folder(name);
            let (store, _) = open(&data);
            let id = store.keep(b"one").unwrap();
            let here = Here {
                texts: vec![typed()],
                files: vec![file(&id, 3)],
            };
            store.write(1, &here, &[]);
            drop(store);
            let list = data.join(UNSENT_HERE).join(LIST);
            let changed = change(&fs::read_to_string(&list).unwrap());
            fs::write(&list, &changed).unwrap();
            let found = Store::open(&data);
            assert!(found.note.unwrap().contains("unsent-here-unread-1"));
            let aside = data.join("unsent-here-unread-1");
            assert_eq!(fs::read_to_string(aside.join(LIST)).unwrap(), changed);
            assert_eq!(fs::read(aside.join(&id)).unwrap(), b"one");
            // The rest is there for the start after this one too, which has nothing to say.
            drop(found.store);
            let (store, again) = open(&data);
            assert_eq!(again, found.here);
            if !again.files.is_empty() {
                assert_eq!(store.read(&id).unwrap(), b"one");
            }
            drop(store);
            let _ = fs::remove_dir_all(&data);
            (again, here)
        };
        let (found, _) = start("cut-off", &|list| list[..list.len() / 2].to_owned());
        assert_eq!(found, Here::default());
        // One of a version that writes to something else, before one that this version knows.
        let (found, here) = start("later", &|list| {
            let (mut texts, mut files): (Vec<Value>, Vec<Value>) =
                serde_json::from_str(list).unwrap();
            texts.insert(0, serde_json::json!(["e", { "Later": 1 }, 2]));
            files.insert(0, serde_json::json!(["e", { "Later": 1 }, "b.txt", "x", 5]));
            serde_json::to_string(&(texts, files)).unwrap()
        });
        assert_eq!(found, here);
    }

    #[test]
    fn a_list_that_cannot_be_opened_loses_nothing() {
        let data = folder("no-read");
        let dir = data.join(UNSENT_HERE);
        // A folder in its place: reading it fails, also for an administrator.
        fs::create_dir_all(dir.join(LIST)).unwrap();
        fs::write(dir.join("1"), "one").unwrap();
        let found = Store::open(&data);
        assert!(found.note.is_some() && found.here == Here::default());
        assert_eq!(names(&data.join("unsent-here-unread-1")), ["1", LIST]);
        drop(found.store);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn a_folder_that_cannot_be_set_aside_stays_and_the_user_knows_nothing_is_kept() {
        let data = folder("no-room");
        let dir = data.join(UNSENT_HERE);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(LIST), "[").unwrap();
        // A file where the readable rest would go.
        fs::write(dir.with_extension("new"), "").unwrap();
        let found = Store::open(&data);
        assert!(found.store.is_none() && found.note.unwrap().contains(NOT_KEPT));
        assert_eq!(fs::read_to_string(dir.join(LIST)).unwrap(), "[");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn what_an_undone_update_set_aside_is_told_once() {
        let data = folder("undone");
        let aside = unsent_aside(&data);
        fs::create_dir_all(&aside).unwrap();
        fs::write(data.join(UNSENT_UNDONE), "unsent-here-unread-1\n").unwrap();
        let found = Store::open(&data);
        assert!(found.store.is_some() && found.note.unwrap().contains("unsent-here-unread-1"));
        drop(found.store);
        let (store, _) = open(&data);
        assert!(aside.is_dir());
        drop(store);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn a_second_copy_of_the_app_leaves_the_folder_alone() {
        let data = folder("twice");
        let (store, _) = open(&data);
        let one = store.keep(b"one").unwrap();
        let second = Store::open(&data);
        assert!(second.store.is_none() && second.here == Here::default());
        let note = second.note.unwrap();
        assert!(note.contains("Another copy") && note.contains(NOT_KEPT));
        assert_eq!(store.read(&one).unwrap(), b"one");
        drop(store);
        let (store, _) = open(&data);
        assert_ne!(store.keep(b"two").unwrap(), one, "not a name of before");
        drop(store);
        let _ = fs::remove_dir_all(&data);
    }
}
