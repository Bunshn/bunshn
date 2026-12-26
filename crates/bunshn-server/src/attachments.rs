//! Files the user attaches to a prompt. An upload waits in `<data>/attachments/.staged/<id>/` until
//! a message names it, and then lives in `<data>/attachments/<thread>/<id>/` until the thread is
//! deleted.

use std::{
    collections::{HashSet, VecDeque},
    path::{Component, Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::Duration,
};

use bunshn_protocol::{MAX_ATTACHMENT, MAX_ATTACHMENTS, ThreadId, split_attachments};

const STAGED: &str = ".staged";
/// Where it is noted since when a folder's thread is unknown: an empty file of the thread's name.
const UNKNOWN: &str = ".unknown";
/// A folder of an unknown thread is deleted this long after it was first missed, so that a database
/// which was lost or put back from an older copy can still be restored.
const UNKNOWN_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// An upload that no message named is gone after this.
const STAGED_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// The most uploads, and the most bytes of them, that may wait for their message.
const STAGED_FILES: usize = 50;
const STAGED_BYTES: u64 = 100 * 1024 * 1024;
/// How many names of deleted uploads are kept, to say which file a message misses.
const GONE_NAMES: usize = 1000;
/// The largest image sent to a model with the prompt: Claude takes 5 MB of base64. A larger one
/// goes as its path alone, and the agent's file reader scales it down.
const INLINE_MAX: u64 = 3_700_000;

fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("attachments")
}

/// The folder of a thread's attachments, which its agent may read.
pub fn thread_dir(data_dir: &Path, thread: &ThreadId) -> PathBuf {
    root(data_dir).join(&thread.0)
}

/// A file name that is safe on every system, from whatever a client calls its file: the last part
/// of it, without characters that mean something to a file system, not a device's name, and at
/// most about 100 bytes, with its extension kept.
fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .map(|c| match c {
            c if c.is_control() || r#"<>:"|?*[]"#.contains(c) => '_',
            // Line separators and the characters that change the direction of text.
            '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '_',
            c => c,
        })
        .collect();
    let clean = clean.trim_matches(['.', ' ']);
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((stem, ext)) if ext.len() <= 16 => (stem, Some(ext)),
        _ => (clean, None),
    };
    let mut end = stem.len().min(80);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let mut stem = stem[..end].trim_end_matches(['.', ' ']).to_owned();
    let first = stem.split('.').next().unwrap_or_default().trim_end();
    let first = first.to_ascii_uppercase();
    let numbered = |p: &str| {
        first
            .strip_prefix(p)
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    };
    let device = matches!(
        first.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    );
    if device || numbered("COM") || numbered("LPT") {
        stem.insert(0, '_');
    }
    if stem.is_empty() {
        stem = "file".into();
    }
    match ext {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem,
    }
}

/// What the server remembers of uploads; its lock is held while any is counted or deleted.
#[derive(Default)]
struct Uploads {
    /// The ids that requests being handled now name, once for each of them.
    held: Vec<String>,
    /// The ids and file names of the deleted ones, the latest [`GONE_NAMES`], oldest first.
    gone: VecDeque<(String, String)>,
}

impl Uploads {
    fn remember(&mut self, id: String, name: String) {
        if self.gone.len() == GONE_NAMES {
            self.gone.pop_front();
        }
        self.gone.push_back((id, name));
    }

    fn holds(&self, dir: &Path) -> bool {
        let id = dir.file_name().and_then(|n| n.to_str());
        id.is_some_and(|id| self.held.iter().any(|h| h == id))
    }
}

static UPLOADS: LazyLock<Mutex<Uploads>> = LazyLock::new(Default::default);

/// Uploads that are not deleted to make room while this lives.
pub struct Held(Vec<String>);

/// More than a message takes are refused here: a request can name millions, and letting go of
/// them would keep every other upload waiting.
pub fn hold(ids: &[String]) -> Result<Held, String> {
    if ids.len() > MAX_ATTACHMENTS {
        return Err(format!("a prompt takes at most {MAX_ATTACHMENTS} files"));
    }
    crate::store::lock(&UPLOADS).held.extend_from_slice(ids);
    Ok(Held(ids.to_vec()))
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut uploads = crate::store::lock(&UPLOADS);
        for id in &self.0 {
            if let Some(at) = uploads.held.iter().position(|h| h == id) {
                uploads.held.swap_remove(at);
            }
        }
    }
}

/// Keep an upload until a message names it. Returns its id.
pub fn stage(data_dir: &Path, name: &str, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_ATTACHMENT {
        return Err(format!(
            "{} is larger than {} MiB",
            safe_name(name),
            MAX_ATTACHMENT >> 20
        ));
    }
    // Connections upload beside each other: counted and written one at a time.
    let mut uploads = crate::store::lock(&UPLOADS);
    prune_in(data_dir, STAGED_FOR, &mut uploads);
    make_room(data_dir, bytes.len() as u64, &mut uploads)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let dir = root(data_dir).join(STAGED).join(&id);
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(dir.join(safe_name(name)), bytes))
        .map_err(|e| format!("keeping the file: {e}"))?;
    Ok(id)
}

/// Delete the oldest waiting uploads until one of `more` bytes fits. A removed chip and a closed
/// app leave theirs behind, so refusing would lock everyone out until they are old.
fn make_room(data_dir: &Path, more: u64, uploads: &mut Uploads) -> Result<(), String> {
    let mut waiting: Vec<_> = std::fs::read_dir(root(data_dir).join(STAGED))
        .into_iter()
        .flatten()
        .flatten()
        .map(|dir| {
            let size: u64 = std::fs::read_dir(dir.path())
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|f| f.metadata().ok())
                .map(|m| m.len())
                .sum();
            let since = dir.metadata().and_then(|m| m.modified()).ok();
            (since, dir.path(), size)
        })
        .collect();
    waiting.sort();
    let mut files = waiting.len();
    let mut size: u64 = waiting.iter().map(|w| w.2).sum();
    let full = |files, size| files >= STAGED_FILES || size + more > STAGED_BYTES;
    for (_, dir, its) in waiting {
        if !full(files, size) {
            break;
        }
        if !uploads.holds(&dir) && forget(&dir, uploads) {
            files -= 1;
            size -= its;
        }
    }
    if full(files, size) {
        return Err("the files being sent fill the space for attached files: try again".into());
    }
    Ok(())
}

/// Delete an upload that no message took, keeping its file's name to say which one it was.
fn forget(dir: &Path, uploads: &mut Uploads) -> bool {
    let name = std::fs::read_dir(dir)
        .ok()
        .and_then(|mut d| d.next())
        .and_then(Result::ok)
        .map(|f| f.file_name().to_string_lossy().into_owned());
    let gone = std::fs::remove_dir_all(dir).is_ok();
    if let (true, Some(id), Some(name)) = (gone, dir.file_name(), name) {
        uploads.remember(id.to_string_lossy().into_owned(), name);
    }
    gone
}

/// Drop the uploads older than `age` that no message named.
pub fn prune(data_dir: &Path, age: Duration) {
    prune_in(data_dir, age, &mut crate::store::lock(&UPLOADS));
}

fn prune_in(data_dir: &Path, age: Duration, uploads: &mut Uploads) {
    let Ok(staged) = std::fs::read_dir(root(data_dir).join(STAGED)) else {
        return;
    };
    for entry in staged.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|e| e >= age));
        if old && !uploads.holds(&entry.path()) {
            forget(&entry.path(), uploads);
        }
    }
}

/// At the server's start: drop old uploads, and the folders of threads that are gone and whose
/// delete failed. Only a folder that is certainly such a one: named like a thread that `known`
/// does not have, holding nothing but what [`adopt`] makes, and missed for [`UNKNOWN_FOR`].
pub fn sweep(data_dir: &Path, known: &HashSet<String>) {
    prune(data_dir, STAGED_FOR);
    let Ok(dirs) = std::fs::read_dir(root(data_dir)) else {
        return;
    };
    // Not through a link, which `file_type` does not follow.
    let is_dir = |e: &std::fs::DirEntry| e.file_type().is_ok_and(|t| t.is_dir());
    let ours = |e: std::io::Result<std::fs::DirEntry>| {
        e.is_ok_and(|e| is_dir(&e) && e.file_name().to_str().is_some_and(is_id))
    };
    let notes = root(data_dir).join(UNKNOWN);
    for entry in dirs.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if uuid::Uuid::try_parse(name).is_err() {
            continue;
        }
        let note = notes.join(name);
        if known.contains(name) {
            let _ = std::fs::remove_file(note);
        } else if is_dir(&entry) && std::fs::read_dir(entry.path()).is_ok_and(|mut d| d.all(ours)) {
            match note.metadata().and_then(|m| m.modified()) {
                Ok(since) if since.elapsed().is_ok_and(|e| e >= UNKNOWN_FOR) => {
                    if std::fs::remove_dir_all(entry.path()).is_ok() {
                        let _ = std::fs::remove_file(note);
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    let _ = std::fs::create_dir_all(&notes).and_then(|()| std::fs::write(note, ""));
                }
            }
        }
    }
}

/// An id as [`stage`] makes them, so that a client's cannot lead anywhere else.
fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The uploads of a message as its thread's files.
#[derive(Default)]
pub struct Adopted {
    pub paths: Vec<String>,
    /// The ids that were not with the thread before: what [`give_back`] may take away again.
    pub made: Vec<String>,
}

/// Put the uploads `ids` with `thread`'s files. All of them or none; they stay staged (see
/// [`discard`]) until the message is taken.
pub fn adopt(data_dir: &Path, thread: &ThreadId, ids: &[String]) -> Result<Adopted, String> {
    if ids.len() > MAX_ATTACHMENTS {
        return Err(format!("a prompt takes at most {MAX_ATTACHMENTS} files"));
    }
    let gone = |id: &str| {
        let uploads = crate::store::lock(&UPLOADS);
        let name = uploads.gone.iter().find(|g| g.0 == id).map(|g| g.1.clone());
        let what = name.unwrap_or_else(|| "an attached file".into());
        format!("{what} is gone from the server: remove it and attach it again")
    };
    let mut made = Vec::new();
    let paths = ids
        .iter()
        .map(|id| {
            if !is_id(id) {
                return Err(gone(id));
            }
            let staged = root(data_dir).join(STAGED).join(id);
            let file = std::fs::read_dir(staged)
                .ok()
                .and_then(|mut d| d.next())
                .and_then(Result::ok)
                .ok_or_else(|| gone(id))?;
            let dir = thread_dir(data_dir, thread).join(id);
            let to = dir.join(file.file_name());
            if !dir.exists() {
                made.push(id.clone());
            }
            std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::copy(file.path(), &to))
                .map_err(|e| format!("keeping the file: {e}"))?;
            Ok(to.to_string_lossy().into_owned())
        })
        .collect::<Result<_, String>>();
    match paths {
        Ok(paths) => Ok(Adopted { paths, made }),
        Err(e) => {
            give_back(data_dir, thread, &made);
            Err(e)
        }
    }
}

/// The paths a message names already (one that is edited and sent again), as `thread`'s: a fork
/// gets its own copy of its parent's files, which its agent may not read.
pub fn bring(data_dir: &Path, thread: &ThreadId, paths: &[&str]) -> Result<Vec<String>, String> {
    let (all, own) = (root(data_dir), thread_dir(data_dir, thread));
    paths
        .iter()
        .map(|&path| {
            let p = Path::new(path);
            let up = p.components().any(|c| c == Component::ParentDir);
            let other = !up && p.starts_with(&all) && !p.starts_with(&own);
            let (Some(id), Some(name)) = (p.parent().and_then(Path::file_name), p.file_name())
            else {
                return Ok(path.to_owned());
            };
            if !other || !p.is_file() {
                return Ok(path.to_owned());
            }
            let dir = own.join(id);
            std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::copy(p, dir.join(name)))
                .map_err(|e| format!("keeping the file: {e}"))?;
            Ok(dir.join(name).to_string_lossy().into_owned())
        })
        .collect()
}

/// The message was taken: its uploads are no longer needed.
pub fn discard(data_dir: &Path, ids: &[String]) {
    for id in ids.iter().filter(|id| is_id(id)) {
        let _ = std::fs::remove_dir_all(root(data_dir).join(STAGED).join(id));
    }
}

/// The message was refused: take back what [`adopt`] put with the thread.
pub fn give_back(data_dir: &Path, thread: &ThreadId, ids: &[String]) {
    for id in ids.iter().filter(|id| is_id(id)) {
        let _ = std::fs::remove_dir_all(thread_dir(data_dir, thread).join(id));
    }
}

/// An image a prompt names, as harnesses that take images want it.
pub struct Image {
    pub path: String,
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// The images among the files `text` names, to send along with it: only those in `dir` (the
/// thread's own), so that text which merely looks like a list cannot make the server send other
/// files.
pub fn images(dir: &str, text: &str) -> Vec<Image> {
    let (paths, _) = split_attachments(text);
    // Any text can name files, an agent's too: each goes once, and no more than a prompt takes,
    // or a short message could hold a gigabyte.
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|path| seen.insert(*path))
        .take(MAX_ATTACHMENTS)
        .filter_map(|path| {
            let p = Path::new(path);
            let up = p.components().any(|c| c == Component::ParentDir);
            if up || !p.starts_with(dir) || std::fs::metadata(p).ok()?.len() > INLINE_MAX {
                return None;
            }
            let bytes = std::fs::read(p).ok()?;
            let mime = match bytes.as_slice() {
                [0x89, b'P', b'N', b'G', ..] => "image/png",
                [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
                [b'G', b'I', b'F', b'8', ..] => "image/gif",
                [
                    b'R',
                    b'I',
                    b'F',
                    b'F',
                    _,
                    _,
                    _,
                    _,
                    b'W',
                    b'E',
                    b'B',
                    b'P',
                    ..,
                ] => "image/webp",
                _ => return None,
            };
            Some(Image {
                path: path.to_owned(),
                name: p.file_name()?.to_string_lossy().into_owned(),
                mime,
                bytes,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::with_attachments;

    #[test]
    fn a_client_name_cannot_leave_its_folder_or_be_a_device() {
        for (from, to) in [
            (r"..\..\evil.exe", "evil.exe"),
            ("../../etc/passwd", "passwd"),
            (r"C:\Windows\x.dll", "x.dll"),
            ("C:x.txt", "C_x.txt"),
            (r"\\host\share\a.png", "a.png"),
            ("..", "file"),
            ("", "file"),
            ("a/", "file"),
            ("CON", "_CON"),
            ("nul.txt", "_nul.txt"),
            ("com1.tar.gz", "_com1.tar.gz"),
            ("LPT¹", "_LPT¹"),
            ("a\nb]<>.md", "a_b___.md"),
            // What would end the block that names the files, or show a name as another.
            ("[a]\u{2028}\u{2029}.txt", "_a___.txt"),
            ("a\u{202e}gpj\u{2066}\u{200f}\u{61c}.exe", "a_gpj___.exe"),
            ("trailing. . ", "trailing"),
            ("stream.txt:hidden", "stream.txt_hidden"),
            (".env", "env"),
        ] {
            assert_eq!(safe_name(from), to, "{from:?}");
        }
        let long = safe_name(&format!("{}.png", "é".repeat(500)));
        assert!(long.len() <= 100 && long.ends_with(".png"), "{long}");
        assert!(safe_name(&"a".repeat(500)).len() <= 100);
    }

    #[test]
    fn limits_and_foreign_ids_are_refused() {
        let d = crate::temp::temp_dir("attach");
        let t = ThreadId("t".into());
        assert!(stage(&d, "big", &vec![0; MAX_ATTACHMENT + 1]).is_err());
        let id = stage(&d, "a.txt", &vec![0; MAX_ATTACHMENT]).unwrap();
        assert!(adopt(&d, &t, &vec![id.clone(); MAX_ATTACHMENTS + 1]).is_err());
        for bad in ["..", "../../x", "", "zz"] {
            assert!(adopt(&d, &t, &[bad.into()]).is_err(), "{bad}");
        }
        assert_eq!(
            adopt(&d, &t, std::slice::from_ref(&id))
                .unwrap()
                .paths
                .len(),
            1
        );
        // What no message named goes once it is old.
        prune(&d, STAGED_FOR);
        assert!(adopt(&d, &t, std::slice::from_ref(&id)).is_ok());
        prune(&d, Duration::ZERO);
        assert!(adopt(&d, &t, &[id]).is_err());
    }

    #[test]
    fn a_refused_adoption_leaves_no_copies() {
        let d = crate::temp::temp_dir("attach");
        let t = ThreadId("t".into());
        let [first, second] = [(); 2].map(|()| stage(&d, "a", b"x").unwrap());
        let (kept, gone) = (thread_dir(&d, &t).join(&first), "0".repeat(32));
        assert!(adopt(&d, &t, &[first.clone(), gone.clone()]).is_err());
        assert!(!kept.exists());
        // What an earlier message put there stays.
        adopt(&d, &t, std::slice::from_ref(&first)).unwrap();
        assert!(adopt(&d, &t, &[first, second.clone(), gone]).is_err());
        assert!(kept.exists() && !thread_dir(&d, &t).join(second).exists());
    }

    #[test]
    fn only_folders_of_gone_threads_are_swept() {
        let d = crate::temp::temp_dir("attach");
        let ids = [1, 2, 3, 4].map(|n| format!("01a2ad6f-a1fc-71d4-9a86-00000000000{n}"));
        let [known, gone, odd, file] = ids.each_ref().map(|id| root(&d).join(id));
        let upload = "0".repeat(32);
        for dir in [&known, &gone] {
            std::fs::create_dir_all(dir.join(&upload)).unwrap();
        }
        std::fs::create_dir_all(odd.join("notes")).unwrap();
        std::fs::create_dir_all(&file).unwrap();
        std::fs::write(file.join(&upload), "mine").unwrap();
        let other = root(&d).join("backup").join(&upload);
        std::fs::create_dir_all(&other).unwrap();
        let notes = root(&d).join(UNKNOWN);
        let known_ids = HashSet::from([ids[0].clone()]);
        sweep(&d, &known_ids);
        assert!(gone.exists() && notes.join(&ids[1]).is_file());
        // Known again, as with a database that was put back: the count starts over.
        sweep(&d, &HashSet::from([ids[0].clone(), ids[1].clone()]));
        assert!(!notes.join(&ids[1]).exists());
        sweep(&d, &known_ids);
        let then = std::time::SystemTime::now() - UNKNOWN_FOR;
        let note = std::fs::File::options()
            .write(true)
            .open(notes.join(&ids[1]));
        note.unwrap().set_modified(then).unwrap();
        sweep(&d, &known_ids);
        assert!(!gone.exists() && !notes.join(&ids[1]).exists());
        assert!([known, odd, file, other].iter().all(|p| p.exists()));
    }

    #[test]
    fn only_the_threads_own_images_go_to_the_model() {
        let d = crate::temp::temp_dir("attach");
        let t = ThreadId("t".into());
        let png = [0x89, b'P', b'N', b'G', 1];
        let ids = [
            stage(&d, "a.png", &png).unwrap(),
            stage(&d, "fake.png", b"text").unwrap(),
        ];
        let mut paths = adopt(&d, &t, &ids).unwrap().paths;
        let outside = d.join("outside.png");
        std::fs::write(&outside, png).unwrap();
        paths.push(outside.to_string_lossy().into_owned());
        let dir = thread_dir(&d, &t).to_string_lossy().into_owned();
        let found = images(&dir, &with_attachments(&paths, "look"));
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].name.as_str(), found[0].mime),
            ("a.png", "image/png")
        );
    }

    #[test]
    fn the_names_of_dropped_uploads_are_limited() {
        let mut uploads = Uploads::default();
        for n in 0..=GONE_NAMES {
            uploads.remember(n.to_string(), "a".into());
        }
        assert_eq!(uploads.gone.len(), GONE_NAMES);
        assert_eq!(uploads.gone.front().unwrap().0, "1");
    }

    #[test]
    fn the_oldest_waiting_uploads_make_room() {
        let d = crate::temp::temp_dir("attach");
        let t = ThreadId("t".into());
        let one = |name: &str| {
            let id = stage(&d, name, b"x").unwrap();
            std::thread::sleep(Duration::from_millis(30));
            id
        };
        let (used, oldest) = (one("used.txt"), one("oldest.txt"));
        for _ in 2..STAGED_FILES {
            stage(&d, "a", b"x").unwrap();
        }
        // The oldest of all is being sent: the next one goes in its place.
        let held = hold(std::slice::from_ref(&used)).unwrap();
        stage(&d, "a", b"x").unwrap();
        assert!(adopt(&d, &t, std::slice::from_ref(&used)).is_ok());
        let err = adopt(&d, &t, &[oldest]).err().unwrap();
        assert!(err.contains("oldest.txt is gone"), "{err}");
        drop(held);
        stage(&d, "a", b"x").unwrap();
        assert!(adopt(&d, &t, &[used]).is_err());

        // By size too.
        let d = crate::temp::temp_dir("attach");
        let big = vec![0; MAX_ATTACHMENT];
        for _ in 0..=STAGED_BYTES / MAX_ATTACHMENT as u64 {
            stage(&d, "big", &big).unwrap();
        }
        let waiting = std::fs::read_dir(root(&d).join(STAGED)).unwrap().count();
        assert_eq!(waiting as u64, STAGED_BYTES / MAX_ATTACHMENT as u64);
    }

    #[test]
    fn a_message_cannot_name_one_image_many_times() {
        let d = crate::temp::temp_dir("attach");
        let t = ThreadId("t".into());
        let png = [0x89, b'P', b'N', b'G', 1];
        let ids: Vec<_> = (0..MAX_ATTACHMENTS)
            .map(|n| stage(&d, &format!("{n}.png"), &png).unwrap())
            .collect();
        let paths = adopt(&d, &t, &ids).unwrap().paths;
        let dir = thread_dir(&d, &t).to_string_lossy().into_owned();
        let one = vec![paths[0].clone(); 200];
        assert_eq!(images(&dir, &with_attachments(&one, "")).len(), 1);
        // Ten different ones at most.
        let mut many = paths.clone();
        for n in 0..5 {
            let extra = format!("{}.more{n}.png", paths[0]);
            std::fs::write(&extra, png).unwrap();
            many.push(extra);
        }
        assert_eq!(
            images(&dir, &with_attachments(&many, "")).len(),
            MAX_ATTACHMENTS
        );
    }

    #[test]
    fn the_list_comes_before_the_text_but_after_a_command() {
        let paths = ["/x/a.png".to_owned(), "/x/b.txt".to_owned()];
        for text in ["look at this\n\nplease", "/review now", ""] {
            let full = with_attachments(&paths, text);
            assert_eq!(full.starts_with('/'), text.starts_with('/'), "{full}");
            let (found, rest) = split_attachments(&full);
            assert_eq!(found, ["/x/a.png", "/x/b.txt"]);
            assert_eq!(rest, text);
        }
        // With the steering in front of it, as the agent gets it.
        let full = format!("[Bunshn: steering]\n\n{}", with_attachments(&paths, "go"));
        assert_eq!(split_attachments(&full).1, "[Bunshn: steering]\n\ngo");
        assert_eq!(split_attachments("plain").0, Vec::<&str>::new());
    }
}
