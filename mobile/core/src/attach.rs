//! Files picked on this phone for a message. They wait in the app's own folder until the computer
//! has them, so being offline, or Android ending the app while the camera is open, loses none.
//! From then on they are part of the box's unsent message, as those attached on the computer.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use bunshn_protocol::{
    FileAt, MAX_ATTACHMENT, MAX_ATTACHMENTS, MessageTo, Unsent, UnsentFile, split_attachments,
};
use serde::{Deserialize, Serialize};

use crate::Link;
use crate::model::State;

/// The largest picture that the server hands the agent as one it sees at once.
const SEEN: u64 = 3_700_000;
const META: &str = "meta.json";
const ORIGINAL: &str = "original";
const SMALLER: &str = "smaller.jpg";
/// The texts that the computer does not have yet.
const TEXTS: &str = "texts.json";

/// A file picked or shared, copied to the app's own cache.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Picked {
    pub name: String,
    /// "" when it was too big to copy.
    pub path: String,
    /// Of the file as it was picked, 0 if not known.
    pub size: u64,
    /// Of a photo: the same in JPEG at about 2048 pixels. "" for another file.
    pub smaller: String,
    /// A photo that has no location as it was picked. Android takes it out of what its
    /// photo picker hands over.
    pub no_location: bool,
}

/// A file that goes with the next message. `Core::detach` takes it out.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Attached {
    pub id: String,
    pub name: String,
    /// `Core::attachment` has it as a picture.
    pub picture: bool,
    /// How far it is on its way to the computer, "" once it is there.
    pub line: String,
    /// The same, from 0 to 1.
    pub part: f32,
    /// It did not get there: `Core::attach_again`.
    pub failed: bool,
    /// Of a photo picked here.
    pub photo: Option<PhotoSize>,
}

/// A photo goes smaller, unless the user picks the original.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct PhotoSize {
    pub original: bool,
    /// What each is like. "" for an original that is too big to go.
    pub smaller_is: String,
    pub original_is: String,
}

/// Where a staged file is.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum At {
    #[default]
    Waiting,
    /// On its way, with so many bytes gone.
    #[serde(skip)]
    Going(u64),
    /// The computer has it, as this upload.
    There(String),
    #[serde(skip)]
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Staged {
    /// Its folder; goes up, so that it also says what came first.
    pub id: u64,
    pub to: MessageTo,
    name: String,
    size: u64,
    /// The size of the smaller one, of a photo.
    smaller: Option<u64>,
    no_location: bool,
    pub original: bool,
    /// It came from another app: no message that was under way before takes it along.
    pub shared: bool,
    pub at: At,
    /// The upload that this one replaces once it is there.
    pub old: Option<String>,
}

impl Staged {
    /// The name and size of what goes.
    pub fn goes(&self) -> (String, u64) {
        match self.smaller.filter(|_| !self.original) {
            Some(size) => {
                let stem = self.name.rsplit_once('.').map_or(&*self.name, |(s, _)| s);
                (format!("{stem}.jpg"), size)
            }
            None => (self.name.clone(), self.size),
        }
    }

    /// This upload is it, or what it replaces.
    fn is(&self, at: &FileAt) -> bool {
        let FileAt::Upload(id) = at else { return false };
        self.old.as_ref() == Some(id) || matches!(&self.at, At::There(its) if its == id)
    }

    fn coming(&self) -> bool {
        !matches!(self.at, At::There(_))
    }

    fn dir(&self, store: &Path) -> PathBuf {
        store.join(self.id.to_string())
    }

    pub fn file(&self, store: &Path) -> PathBuf {
        let small = self.smaller.is_some() && !self.original;
        self.dir(store).join(if small { SMALLER } else { ORIGINAL })
    }

    fn save(&self, store: &Path) -> io::Result<()> {
        let json = serde_json::to_vec(self).map_err(io::Error::other)?;
        crate::computers::write_whole(&self.dir(store).join(META), &json)
    }

    fn shown(&self, online: bool) -> Attached {
        let (name, size) = self.goes();
        let heic = [".heic", ".heif"].iter();
        let heic = heic.clone().any(|e| self.name.to_lowercase().ends_with(e));
        let hint = if self.size > SEEN || heic {
            ". The agent gets it as a file"
        } else {
            ""
        };
        Attached {
            id: self.key(),
            picture: self.smaller.is_some() || is_picture(&name),
            line: match &self.at {
                At::Waiting if !online => "Waits for computer".to_owned(),
                At::Waiting => "Waiting".to_owned(),
                At::Going(sent) => format!("Sending {:.1} of {}", mega(*sent), mb(size)),
                At::There(_) => String::new(),
                At::Failed(why) => why.clone(),
            },
            part: match &self.at {
                At::Going(sent) => *sent as f32 / size.max(1) as f32,
                At::There(_) => 1.,
                _ => 0.,
            },
            failed: matches!(self.at, At::Failed(_)),
            photo: self.smaller.map(|smaller| PhotoSize {
                original: self.original,
                smaller_is: format!("{} · without its location", mb(smaller)),
                original_is: match self.size <= MAX_ATTACHMENT as u64 {
                    true => {
                        let its = match self.no_location {
                            true => "has no location",
                            false => "keeps its location",
                        };
                        format!("{} · {its}{hint}", mb(self.size))
                    }
                    false => String::new(),
                },
            }),
            name,
        }
    }

    fn key(&self) -> String {
        format!("staged {}", self.id)
    }
}

/// A message that goes once its files are there.
#[derive(Debug, Clone, PartialEq)]
pub struct Wait {
    /// If the box has another text by then, it stays there.
    text: String,
    /// What was shared after this one is for the next message.
    pub cut: u64,
}

fn mega(bytes: u64) -> f64 {
    bytes as f64 / 1e6
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", mega(bytes).max(0.1))
}

pub fn is_picture(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    let known = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "heic", "heif"];
    ext.is_some_and(|e| known.contains(&&*e))
}

/// The files that a message names, and its words.
pub fn sent_files(text: &str) -> (Vec<Attached>, String) {
    let (paths, words) = split_attachments(text);
    let file = |path: &&str| UnsentFile {
        at: FileAt::Message((*path).to_owned()),
        name: path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned(),
        size: 0,
    };
    (
        paths.iter().map(file).map(there).collect(),
        words.into_owned(),
    )
}

/// A file that the computer has.
pub fn there(f: UnsentFile) -> Attached {
    Attached {
        id: serde_json::to_string(&f.at).unwrap_or_default(),
        picture: is_picture(&f.name),
        name: f.name,
        line: String::new(),
        part: 1.,
        failed: false,
        photo: None,
    }
}

/// Where the files for a computer wait. Its id is not trusted to be a safe name.
pub fn store(dir: &Path, computer: &str) -> PathBuf {
    let safe = computer.chars().filter(char::is_ascii_alphanumeric);
    dir.join("staged").join(safe.collect::<String>())
}

/// The files that wait for a computer, the oldest first.
pub fn load(store: &Path) -> Vec<Staged> {
    let mut all: Vec<Staged> = Vec::new();
    for dir in fs::read_dir(store).into_iter().flatten().flatten() {
        let path = dir.path();
        if !path.is_dir() {
            continue;
        }
        let meta = fs::read(path.join(META)).ok();
        match meta.and_then(|json| serde_json::from_slice::<Staged>(&json).ok()) {
            Some(s) if dir.file_name().to_str() == Some(&s.id.to_string()) => all.push(s),
            // Cut short while it was being staged.
            _ => {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
    all.sort_by_key(|s| s.id);
    all
}

/// Whether something waits there that no computer has.
pub fn holds(store: &Path) -> bool {
    store.join(TEXTS).exists() || load(store).iter().any(Staged::coming)
}

/// Goes up with each call, also over restarts.
pub fn tick() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::now_ms().max(0) as u64;
    let next = |last: u64| now.max(last + 1);
    next(LAST.update(Ordering::Relaxed, Ordering::Relaxed, next))
}

/// Take a picked file over into `store`. The error says why it cannot go.
pub fn stage(store: &Path, to: &MessageTo, p: &Picked, shared: bool) -> Result<Staged, String> {
    let name: String = p
        .name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect();
    let name = if name.trim().is_empty() {
        "file".to_owned()
    } else {
        name
    };
    let size = fs::metadata(&p.path).map_or(p.size, |m| m.len());
    let too_big = || match size > MAX_ATTACHMENT as u64 {
        true => format!("“{name}” is {}. A file can be at most 10 MB.", mb(size)),
        false => format!("“{name}” is too big. A file can be at most 10 MB."),
    };
    let photo = !p.smaller.is_empty();
    if p.path.is_empty() || (!photo && size > MAX_ATTACHMENT as u64) {
        return Err(too_big());
    }
    let failed = |e: io::Error| format!("“{name}” could not be kept: {e}");
    let smaller = match photo {
        true => Some(
            plain_jpeg(&fs::read(&p.smaller).map_err(failed)?)
                .ok_or_else(|| format!("“{name}” could not be made smaller."))?,
        ),
        false => None,
    };
    if smaller.as_ref().is_some_and(|s| s.len() > MAX_ATTACHMENT) {
        return Err(too_big());
    }
    let staged = Staged {
        id: tick(),
        to: to.clone(),
        size,
        smaller: smaller.as_ref().map(|s| s.len() as u64),
        no_location: p.no_location,
        original: false,
        shared,
        at: At::Waiting,
        old: None,
        name: name.clone(),
    };
    let dir = staged.dir(store);
    let keep = || -> io::Result<()> {
        fs::create_dir_all(&dir)?;
        if let Some(small) = &smaller {
            fs::write(dir.join(SMALLER), small)?;
        }
        let original = dir.join(ORIGINAL);
        if fs::rename(&p.path, &original).is_err() {
            fs::copy(&p.path, &original)?;
        }
        staged.save(store)
    };
    if let Err(e) = keep() {
        let _ = fs::remove_dir_all(&dir);
        return Err(failed(e));
    }
    Ok(staged)
}

/// A JPEG without anything but its picture: no location, camera or preview. `None` if it is not
/// one.
fn plain_jpeg(jpeg: &[u8]) -> Option<Vec<u8>> {
    let mut rest = jpeg.strip_prefix(b"\xff\xd8")?;
    let mut out = b"\xff\xd8".to_vec();
    loop {
        let [0xff, kind, high, low, ..] = *rest else {
            return None;
        };
        let end = 2 + usize::from(u16::from_be_bytes([high, low]));
        let part = rest.get(..end)?;
        // APP0 is the density, APP2 may be the colours; the other APPs and comments go.
        let colours = kind == 0xe2
            && part
                .get(4..)
                .is_some_and(|p| p.starts_with(b"ICC_PROFILE\0"));
        if !matches!(kind, 0xe1..=0xef | 0xfe) || colours {
            out.extend_from_slice(part);
        }
        rest = &rest[end..];
        // The picture itself, up to its end: more may stand behind that.
        if kind == 0xda {
            let end = rest.windows(2).position(|w| w == b"\xff\xd9")?;
            out.extend_from_slice(&rest[..end + 2]);
            return Some(out);
        }
    }
}

impl State {
    fn online(&self) -> bool {
        self.conn == Link::Online
    }

    /// The files of a message box: those the computer has, then those on their way.
    pub fn attached(&self, to: &MessageTo) -> Vec<Attached> {
        let files = self.typed(to).files;
        let of = |f: &UnsentFile| self.staged.iter().find(|s| s.is(&f.at));
        let coming = |s: &&Staged| s.to == *to && s.coming() && !files.iter().any(|f| s.is(&f.at));
        let coming: Vec<_> = self.staged.iter().filter(coming).collect();
        let shown = |s: &Staged| s.shown(self.online());
        let there = files
            .iter()
            .map(|f| of(f).map_or_else(|| there(f.clone()), shown));
        there.chain(coming.into_iter().map(shown)).collect()
    }

    /// Whether one more file fits into a message box.
    pub fn has_room(&self, to: &MessageTo) -> bool {
        self.attached(to).len() < MAX_ATTACHMENTS
    }

    pub fn staged_by(&self, key: &str) -> Option<&Staged> {
        self.staged.iter().find(|s| s.key() == key)
    }

    /// Change a staged file, here and on disk.
    pub fn restage(&mut self, id: u64, change: impl FnOnce(&mut Staged)) {
        if let Some(s) = self.staged.iter_mut().find(|s| s.id == id) {
            change(s);
            // It is only for the next start.
            let _ = s.save(&self.store);
        }
    }

    /// Take a file out of its message box for good.
    pub fn unstage(&mut self, id: u64) {
        let Some(at) = self.staged.iter().position(|s| s.id == id) else {
            return;
        };
        let s = self.staged.remove(at);
        let _ = fs::remove_dir_all(s.dir(&self.store));
        if let Some(u) = self.unsent.get_mut(&s.to) {
            u.files.retain(|f| !s.is(&f.at));
        }
    }

    /// The computer has a staged file, or one size of it, as `upload`: it is in the box now.
    pub fn uploaded(&mut self, id: u64, original: bool, upload: String) {
        let Some(s) = self.staged.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        // Another size was picked meanwhile.
        if s.original != original {
            return self.restage(id, |s| s.at = At::Waiting);
        }
        let (name, size) = s.goes();
        let at = FileAt::Upload(upload.clone());
        let file = UnsentFile { at, name, size };
        let mut u = self.typed(&s.to);
        match (u.files.iter_mut().find(|f| s.is(&f.at)), &s.old) {
            (Some(old), _) => *old = file,
            // The one it replaces was taken out on the computer.
            (None, Some(_)) => return self.unstage(id),
            (None, None) => u.files.push(file),
        }
        u.setup = self.setup(&s.to);
        self.unsent.insert(s.to.clone(), u);
        self.restage(id, |s| {
            s.at = At::There(upload);
            s.old = None;
        });
    }

    /// Send another size of a photo.
    pub fn pick_size(&mut self, id: u64, original: bool) {
        self.restage(id, |s| {
            let fits = !original || s.size <= MAX_ATTACHMENT as u64;
            if s.original == original || s.smaller.is_none() || !fits {
                return;
            }
            s.original = original;
            // What is on its way is let go of once it is there.
            match std::mem::take(&mut s.at) {
                At::There(upload) => s.old = Some(upload),
                At::Going(sent) => s.at = At::Going(sent),
                _ => {}
            }
        });
    }

    /// The next file to send, unless one is on its way.
    pub fn next_upload(&self) -> Option<&Staged> {
        let going = |s: &Staged| matches!(s.at, At::Going(_));
        if !self.online() || self.staged.iter().any(going) {
            return None;
        }
        let mut waiting = self.staged.iter().filter(|s| s.at == At::Waiting);
        waiting.find(|s| self.project_of(&s.to).is_some())
    }

    /// What belongs to a message that goes now: `Err` while some of it is on its way, with why
    /// that failed if it did.
    pub fn ready(&self, to: &MessageTo, cut: u64) -> Result<(), Option<String>> {
        let its = |s: &&Staged| s.to == *to && s.coming() && !(s.shared && s.id > cut);
        let mut coming = self.staged.iter().filter(its).peekable();
        if coming.peek().is_none() {
            return Ok(());
        }
        Err(coming.find_map(|s| match &s.at {
            At::Failed(why) => Some(format!("“{}” did not get to your computer: {why}", s.name)),
            _ => None,
        }))
    }

    /// Split off the files that were shared after `cut`: they are for the next message.
    pub fn split(&self, u: &mut Unsent, cut: u64) -> Vec<UnsentFile> {
        let later = |f: &UnsentFile| {
            let its = |s: &Staged| s.shared && s.id > cut && s.is(&f.at);
            self.staged.iter().any(its)
        };
        let (left, goes) = std::mem::take(&mut u.files).into_iter().partition(later);
        u.files = goes;
        left
    }

    /// The message in a box is to go once its files are there.
    pub fn wait(&mut self, to: &MessageTo, cut: u64) {
        let text = self.typed(to).text;
        self.waits.insert(to.clone(), Wait { text, cut });
    }

    /// The box still has the text that is to go.
    pub fn still_waits(&self, to: &MessageTo) -> Option<&Wait> {
        let wait = self.waits.get(to)?;
        (self.typed(to).text == wait.text).then_some(wait)
    }

    /// What was written in a new thread's box is for the thread it became.
    pub fn restage_to(&mut self, from: &MessageTo, to: &MessageTo) {
        let its = self.staged.iter().filter(|s| s.to == *from);
        for id in its.map(|s| s.id).collect::<Vec<_>>() {
            self.restage(id, |s| s.to = to.clone());
        }
    }

    /// Let go of the files that are in no message box any more. `held`: those of messages on
    /// their way, which may come back.
    pub fn tidy(&mut self, held: &[UnsentFile]) {
        // Before the computer has said what is in the boxes, nobody knows.
        if !self.online() || !self.listed {
            return;
        }
        let gone = |s: &&Staged| {
            let boxes = self.unsent.values().flat_map(|u| &u.files);
            let kept = || boxes.chain(held).any(|f| s.is(&f.at));
            let sent = !s.coming() || s.old.is_some();
            self.project_of(&s.to).is_none() || (sent && !kept())
        };
        let gone: Vec<_> = self.staged.iter().filter(gone).map(|s| s.id).collect();
        gone.into_iter().for_each(|id| self.unstage(id));
        self.waits.retain(|to, _| self.unsent.contains_key(to));
    }

    /// Keep the texts that the computer does not have yet, also if the app is ended.
    pub fn keep_texts(&mut self) {
        let only = self.texts_only_here();
        let file = self.store.join(TEXTS);
        // With a connection the computer has them in a moment.
        let soon = self.online() && !only.is_empty();
        if self.store.as_os_str().is_empty() || self.kept_texts == only || soon {
            return;
        }
        let write = || {
            fs::create_dir_all(&self.store)?;
            crate::computers::write_whole(&file, &serde_json::to_vec(&only)?)
        };
        let done = match only.is_empty() {
            true => fs::remove_file(&file),
            false => write(),
        };
        // Tried again with the next change if it did not work.
        if done.is_ok() {
            self.kept_texts = only;
        }
    }

    /// What an earlier run of the app left for this computer.
    pub fn open_store(&mut self, store: PathBuf) {
        self.staged = load(&store);
        let texts = fs::read(store.join(TEXTS)).ok();
        let texts: Option<Vec<Unsent>> = texts.and_then(|t| serde_json::from_slice(&t).ok());
        self.kept_texts = texts.unwrap_or_default();
        for u in self.kept_texts.clone() {
            self.unsent.insert(u.to.clone(), u);
        }
        for s in &self.staged {
            let nothing = Unsent::nothing(s.to.clone());
            self.unsent.entry(s.to.clone()).or_insert(nothing);
        }
        self.store = store;
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A JPEG of `size` bytes of picture, with a location, a comment and a preview behind it.
    pub fn located(size: usize) -> Vec<u8> {
        let mut out = b"\xff\xd8\xff\xe0\x00\x04JF".to_vec();
        out.extend(b"\xff\xe1\x00\x0cExif\0\0GPS!");
        out.extend(b"\xff\xfe\x00\x06home");
        out.extend(b"\xff\xdb\x00\x03q\xff\xda\x00\x03s");
        out.extend(vec![7; size]);
        out.extend(b"\xff\xd9\xff\xd8\xff\xe1GPS!\xff\xd9");
        out
    }

    #[test]
    fn a_smaller_photo_has_no_location() {
        let plain = plain_jpeg(&located(5)).unwrap();
        let kept = b"\xff\xd8\xff\xe0\x00\x04JF\xff\xdb\x00\x03q\xff\xda\x00\x03s\x07\x07\x07\x07\x07\xff\xd9";
        assert_eq!(plain, kept);
        let colours = b"\xff\xd8\xff\xe2\x00\x10ICC_PROFILE\0mp\xff\xda\x00\x02\xff\xd9";
        assert_eq!(plain_jpeg(colours).unwrap(), colours);
        // Whatever it is, it never gets past what is there.
        for cut in 0..located(5).len() - 12 {
            let _ = plain_jpeg(&located(5)[..cut]);
        }
        assert_eq!(plain_jpeg(b"\x89PNG"), None);
        assert_eq!(plain_jpeg(b"\xff\xd8\xff\xe1\x00\x00\xff\xd9"), None);
    }

    #[test]
    fn ticks_go_up() {
        let (a, b) = (tick(), tick());
        assert!(a < b);
    }
}
