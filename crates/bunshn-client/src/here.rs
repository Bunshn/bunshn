//! What is typed or attached and not yet with its server, on this device's own disk: typed without
//! a connection, or on a slow one. It outlives the app, and the next connect settles it with what
//! the server has (`unsent.rs`).

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

use bunshn_protocol::{MessageTo, Unsent};

/// The most bytes of attached files that are kept. More than that stays in memory only.
const MAX_FILES: u64 = 256 << 20;
/// The same for the texts; one of them has at most `MAX_UNSENT`.
const MAX_TEXTS: usize = 8 << 20;
const LIST: &str = "list.json";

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

/// `Here` as it is written.
type List = (
    Vec<(String, Unsent, Unsent)>,
    Vec<(String, MessageTo, String, String)>,
);

pub struct Store {
    dir: PathBuf,
    disk: Mutex<Disk>,
    failed: AtomicBool,
}

#[derive(Default)]
struct Disk {
    /// Of the list that is written.
    version: u64,
    /// The sizes of the files, by id.
    files: HashMap<String, u64>,
    ids: u64,
}

impl Store {
    /// What the last run left in the app's folder. Makes nothing there.
    pub fn open(data_dir: &Path) -> (Self, Here) {
        let dir = data_dir.join("unsent-here");
        let list = fs::read(dir.join(LIST)).unwrap_or_default();
        let (texts, files): List = serde_json::from_slice(&list).unwrap_or_default();
        let texts = texts.into_iter();
        let texts = texts
            .map(|(env, now, had)| Text { env, now, had })
            .collect();
        // What the list does not name was removed, or is half written.
        let mut disk = Disk::default();
        for f in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let id = f.file_name().to_string_lossy().into_owned();
            if files.iter().any(|(.., of)| *of == id) {
                disk.files.insert(id, f.metadata().map_or(0, |m| m.len()));
            } else if id != LIST {
                let _ = fs::remove_file(f.path());
            }
        }
        // Only names that are in the folder: the list says nothing about other places.
        let files = files.into_iter().filter_map(|(env, to, name, id)| {
            let size = *disk.files.get(&id)?;
            Some(File {
                env,
                to,
                name,
                size,
                id,
            })
        });
        let files = files.collect();
        let store = Self {
            dir,
            disk: Mutex::new(disk),
            failed: AtomicBool::new(false),
        };
        (store, Here { texts, files })
    }

    fn disk(&self) -> MutexGuard<'_, Disk> {
        self.disk.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Write the bytes of a file, for a list to name. `None` if there is no room.
    pub fn keep(&self, bytes: &[u8]) -> Option<String> {
        let id = {
            let mut disk = self.disk();
            let size = bytes.len() as u64;
            if disk.files.values().sum::<u64>() + size > MAX_FILES {
                return None;
            }
            // Not one that a list from before still names.
            let id = loop {
                disk.ids += 1;
                let id = disk.ids.to_string();
                if !disk.files.contains_key(&id) {
                    break id;
                }
            };
            disk.files.insert(id.clone(), size);
            id
        };
        let written = fs::create_dir_all(&self.dir).and_then(|()| self.put(&id, bytes));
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
        if version > disk.version {
            let written = self.write_list(here);
            self.failed.store(written.is_err(), Ordering::Relaxed);
            if written.is_ok() {
                disk.version = version;
            }
        }
        drop(disk);
        gone.iter().for_each(|id| self.remove(id));
    }

    /// The last list could not be written: try again.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    fn write_list(&self, here: &Here) -> io::Result<()> {
        if *here == Here::default() {
            return match fs::remove_file(self.dir.join(LIST)) {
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
        fs::create_dir_all(&self.dir)?;
        self.put(LIST, &serde_json::to_vec(&list)?)
    }

    /// Whole or not at all, and for this user only.
    fn put(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let tmp = self.dir.join(format!("{name}.tmp"));
        let _ = fs::remove_file(&tmp);
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        io::Write::write_all(&mut opts.open(&tmp)?, bytes)?;
        fs::rename(&tmp, self.dir.join(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::ThreadId;

    #[test]
    fn what_is_only_here_outlives_the_app_and_is_cleaned_up() {
        let data = std::env::temp_dir().join(format!("bunshn-here-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        let dir = data.join("unsent-here");
        let names = || {
            let all = fs::read_dir(&dir).into_iter().flatten().flatten();
            let mut all: Vec<_> = all.map(|f| f.file_name().into_string().unwrap()).collect();
            all.sort();
            all
        };
        let (store, here) = Store::open(&data);
        assert_eq!(here, Here::default());
        store.write(1, &here, &[]);
        assert!(!data.exists(), "nothing to keep makes no folder");

        let to = MessageTo::Thread(ThreadId("t".into()));
        let (one, two) = (store.keep(b"one").unwrap(), store.keep(b"two!").unwrap());
        let now = Unsent {
            text: "half".into(),
            ..Unsent::nothing(to.clone())
        };
        let file = |id: &str, size| File {
            env: "e".into(),
            to: to.clone(),
            name: "a.txt".into(),
            size,
            id: id.into(),
        };
        let mut here = Here {
            texts: vec![Text {
                env: "e".into(),
                now,
                had: Unsent::nothing(to.clone()),
            }],
            files: vec![file(&one, 3)],
        };
        store.write(3, &here, &[]);
        // One that was late does not undo it, and a name is no way out of the folder.
        store.write(2, &Here::default(), &[]);
        fs::write(data.join("secret"), "s").unwrap();
        let mut bad = here.clone();
        bad.files.push(file("../secret", 1));
        store.write(4, &bad, &[]);
        let (store, found) = Store::open(&data);
        assert_eq!(found, here);
        assert_eq!(store.read(&one).unwrap(), b"one");
        assert!(store.read("../secret").is_err());
        assert_eq!(names(), [one.as_str(), LIST], "{two} was in no list");
        // An id is not used again while its file is there.
        assert_ne!(store.keep(b"three").unwrap(), one);

        // Uploaded: its bytes go with the list that does not name it.
        here.files.clear();
        store.write(1, &here, &[one]);
        assert_eq!(names(), ["2", LIST]);
        store.write(2, &Here::default(), &["2".into()]);
        assert!(names().is_empty() && !store.failed());

        // No more than fits.
        store.disk().files.insert("big".into(), MAX_FILES - 2);
        assert!(store.keep(b"one").is_none() && store.keep(b"1").is_some());
        let _ = fs::remove_dir_all(&data);
    }
}
