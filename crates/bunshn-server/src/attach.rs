//! Pictures and files that go with messages. A client uploads each once; the bytes are kept in
//! `<data>/attachments/<id>` for as long as a message, a queued prompt or an unsent text names
//! them. An agent gets a copy of its own in `<data>/files/<thread>`, which it may read and change,
//! and pictures also the way its harness takes them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use bunshn_protocol::{
    Attachment, MAX_ATTACHMENT, MAX_ATTACHMENTS, ProtoError, Response, ThreadId,
};
use rusqlite::{OptionalExtension as _, params};
use serde_json::{Value, json};

use crate::store::{Store, bad, internal, not_found, now_ms};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS attachments(
    id TEXT PRIMARY KEY, name TEXT NOT NULL, media_type TEXT NOT NULL, size INTEGER NOT NULL,
    named_at INTEGER NOT NULL);
";

/// How long the bytes stay once nothing names them: a client may be about to.
const KEEP_MS: i64 = 24 * 60 * 60 * 1000;
const SWEEP_MS: i64 = 60 * 60 * 1000;

/// A picture for a harness to show its model.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub path: String,
    pub media_type: String,
}

impl Picture {
    pub fn base64(&self) -> std::io::Result<String> {
        std::fs::read(&self.path).map(|b| crate::http::base64(&b))
    }
}

/// The pictures as Claude's content blocks. One that cannot be read is left out: its path is in
/// the prompt.
pub fn claude_blocks(pictures: &[Picture]) -> Vec<Value> {
    let block = |p: &Picture| {
        let data = p.base64().ok()?;
        Some(json!({"type": "image",
            "source": {"type": "base64", "media_type": p.media_type, "data": data}}))
    };
    pictures.iter().filter_map(block).collect()
}

/// What the bytes are, going by the bytes alone.
fn media_type(data: &[u8]) -> &'static str {
    match data {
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
        [b'%', b'P', b'D', b'F', ..] => "application/pdf",
        _ if !data.contains(&0) && std::str::from_utf8(data).is_ok() => "text/plain",
        _ => "application/octet-stream",
    }
}

/// `name` as a file name that every system takes, with its extension.
fn clean_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let ok = |c: char| !c.is_control() && !r#"<>:"|?*`"#.contains(c);
    let name: String = last.chars().filter(|c| ok(*c)).collect();
    let name = name.trim_matches(['.', ' ']);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if e.chars().count() <= 12 => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let mut stem: String = stem.chars().take(80).collect();
    // Windows opens a device for these, whatever the extension.
    let device = stem.split('.').next().unwrap_or_default().trim_end();
    let device = device.to_ascii_uppercase();
    let numbered = |d: &str| {
        let n = device.strip_prefix(d).unwrap_or_default();
        n.chars().count() == 1 && n != "0"
    };
    if ["", "CON", "PRN", "AUX", "NUL"].contains(&device.as_str())
        || numbered("COM")
        || numbered("LPT")
    {
        stem = format!("file{stem}");
    }
    stem + &ext
}

/// The copies that a thread's agent gets.
pub fn thread_files(data_dir: &Path, thread: &ThreadId) -> PathBuf {
    let data = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    data.join("files").join(&thread.0)
}

/// Where in `files` the copy of `a` is.
fn copy_path(files: &Path, a: &Attachment) -> PathBuf {
    let tail = a.id.len().saturating_sub(8);
    files.join(&a.id[tail..]).join(&a.name)
}

/// Give a thread's agent its copy of each attachment it does not have yet. One it has stays as it
/// is: the agent may have changed it.
pub fn place(data_dir: &Path, files: &Path, list: &[Attachment]) -> Result<(), ProtoError> {
    for a in list {
        let to = copy_path(files, a);
        if to.is_file() {
            continue;
        }
        let copy = || {
            std::fs::create_dir_all(to.parent().expect("has a parent"))?;
            std::fs::copy(data_dir.join("attachments").join(&a.id), &to)
        };
        if let Err(e) = copy() {
            // Half a file would pass for the whole one next time.
            let _ = std::fs::remove_file(&to);
            return Err(internal(format!("{} could not be attached: {e}", a.name)));
        }
    }
    Ok(())
}

pub fn pictures(files: &Path, list: &[Attachment]) -> Vec<Picture> {
    let picture = |a: &Attachment| Picture {
        path: copy_path(files, a).to_string_lossy().into_owned(),
        media_type: a.media_type.clone(),
    };
    list.iter().filter(|a| a.is_image()).map(picture).collect()
}

/// What tells the agent of the attachments, after the user's words.
pub fn note(files: &Path, list: &[Attachment]) -> String {
    let paths: Vec<String> = list
        .iter()
        .map(|a| format!("\n- {}", copy_path(files, a).display()))
        .collect();
    format!("[Bunshn: The user attached:{}]", paths.concat())
}

pub fn names(list: &[Attachment]) -> String {
    let names: Vec<&str> = list.iter().map(|a| a.name.as_str()).collect();
    names.join(", ")
}

pub fn to_json(list: &[Attachment]) -> Option<String> {
    (!list.is_empty()).then(|| json!(list).to_string())
}

pub fn from_json(json: Option<String>) -> Vec<Attachment> {
    json.and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default()
}

impl Store {
    fn attachment_file(&self, id: &str) -> PathBuf {
        self.data_dir().join("attachments").join(id)
    }

    pub fn upload(&self, name: &str, data: &[u8]) -> Result<Response, ProtoError> {
        if data.is_empty() {
            return Err(bad(format!("{name} is empty")));
        }
        if data.len() > MAX_ATTACHMENT {
            let mb = MAX_ATTACHMENT >> 20;
            return Err(bad(format!(
                "{name} is over {mb} MB, the most for one file"
            )));
        }
        let a = Attachment {
            id: uuid::Uuid::now_v7().to_string(),
            name: clean_name(name),
            media_type: media_type(data).to_owned(),
            size: data.len() as u64,
        };
        let file = self.attachment_file(&a.id);
        std::fs::create_dir_all(file.parent().expect("has a parent"))
            .and_then(|()| std::fs::write(&file, data))
            .map_err(internal)?;
        self.db()
            .execute(
                "INSERT INTO attachments(id, name, media_type, size, named_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![a.id, a.name, a.media_type, a.size as i64, now_ms()],
            )
            .map_err(internal)?;
        Ok(Response::Attachment(a))
    }

    fn attachment(&self, id: &str) -> Result<Attachment, ProtoError> {
        self.db()
            .query_row(
                "SELECT id, name, media_type, size FROM attachments WHERE id = ?1",
                [id],
                |r| {
                    Ok(Attachment {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        media_type: r.get(2)?,
                        size: r.get::<_, i64>(3)? as u64,
                    })
                },
            )
            .optional()
            .map_err(internal)?
            .ok_or_else(|| not_found("attachment"))
    }

    /// The file with an attachment's bytes. Only for an id that was given out, so never a path.
    pub fn attachment_path(&self, id: &str) -> Result<PathBuf, ProtoError> {
        self.attachment(id).map(|a| self.attachment_file(&a.id))
    }

    /// What a client names with a message, as the server knows it.
    pub fn attached(&self, list: &[Attachment]) -> Result<Vec<Attachment>, ProtoError> {
        if list.len() > MAX_ATTACHMENTS {
            return Err(bad(format!(
                "a message takes at most {MAX_ATTACHMENTS} attachments"
            )));
        }
        list.iter().map(|a| self.attachment(&a.id)).collect()
    }

    /// The attachments that messages, queued prompts and unsent texts name: everywhere, or only
    /// those of some threads.
    pub fn named(&self, of: Option<&[ThreadId]>) -> Result<HashSet<String>, ProtoError> {
        let of = of.map(|ids| json!(ids).to_string());
        let mut stmt = self
            .db()
            .prepare(
                "WITH named(thread, list) AS (
                     SELECT thread_id, attachments FROM messages WHERE attachments IS NOT NULL
                     UNION ALL SELECT thread_id, attachments FROM prompt_queue
                         WHERE attachments IS NOT NULL
                     UNION ALL SELECT thread_id, json_extract(json, '$.attachments') FROM unsent)
                 SELECT json_extract(a.value, '$.id') FROM named, json_each(named.list) a
                 WHERE ?1 IS NULL OR thread IN (SELECT value FROM json_each(?1))",
            )
            .map_err(internal)?;
        stmt.query_map([of], |r| r.get(0))
            .and_then(Iterator::collect)
            .map_err(internal)
    }

    /// Delete those of `ids` that nothing names any more.
    pub fn drop_attachments(
        &self,
        ids: impl IntoIterator<Item = String>,
    ) -> Result<(), ProtoError> {
        let mut ids = ids.into_iter().peekable();
        if ids.peek().is_none() {
            return Ok(());
        }
        let named = self.named(None)?;
        for id in ids.filter(|id| !named.contains(id)) {
            match std::fs::remove_file(self.attachment_file(&id)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    // Its row stays, so the next sweep tries again.
                    eprintln!("attachments: deleting one: {e}");
                    continue;
                }
                _ => {}
            }
            self.db()
                .execute("DELETE FROM attachments WHERE id = ?1", [id])
                .map_err(internal)?;
        }
        Ok(())
    }

    /// Once an hour: delete what nothing has named for a day. A prompt on its way from the queue
    /// to its turn is named by neither for a moment, hence the time.
    pub fn sweep_attachments(&mut self, now: i64) -> Result<(), ProtoError> {
        if now - self.swept < SWEEP_MS {
            return Ok(());
        }
        self.swept = now;
        let named = json!(self.named(None)?).to_string();
        self.db()
            .execute(
                "UPDATE attachments SET named_at = ?1 WHERE id IN (SELECT value FROM json_each(?2))",
                params![now, named],
            )
            .map_err(internal)?;
        let old: Vec<String> = self
            .db()
            .prepare("SELECT id FROM attachments WHERE named_at < ?1")
            .and_then(|mut s| s.query_map([now - KEEP_MS], |r| r.get(0))?.collect())
            .map_err(internal)?;
        self.drop_attachments(old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_file_names() {
        for (given, name) in [
            ("shot.png", "shot.png"),
            ("..\\..\\a/b/../evil.sh", "evil.sh"),
            ("../..", "file"),
            ("", "file"),
            ("nul.txt", "filenul.txt"),
            ("COM1", "fileCOM1"),
            ("a:b?.txt", "ab.txt"),
            ("two\nlines.md", "twolines.md"),
            ("Übersicht 1.pdf", "Übersicht 1.pdf"),
        ] {
            assert_eq!(clean_name(given), name, "{given:?}");
        }
        let long = clean_name(&format!("{}.png", "x".repeat(300)));
        assert!(long.len() < 100 && long.ends_with(".png"));
    }

    #[test]
    fn bytes_say_what_a_file_is() {
        assert_eq!(media_type(b"\x89PNG\r\n"), "image/png");
        assert_eq!(media_type(b"RIFF\0\0\0\0WEBPVP8 "), "image/webp");
        assert_eq!(media_type("héllo".as_bytes()), "text/plain");
        assert_eq!(media_type(b"PK\x03\x04\0\0"), "application/octet-stream");
    }
}
