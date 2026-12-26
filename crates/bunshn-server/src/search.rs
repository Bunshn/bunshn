//! Full-text search over the messages of every thread, with SQLite's own index (FTS5).
//!
//! The index holds no text of its own: it points into `messages`, and triggers keep it in step,
//! so no code that writes messages has to know of it. A database from before the search is
//! indexed in the background, newest message first. `search_from` in `config` says how far that
//! has come: the messages from that id on are in the index, the older ones are not yet.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, Weak};
use std::time::Duration;

use bunshn_client::find::{self, Term};
use bunshn_protocol::{
    AboutHit, FoundMessage, MessageHit, ORCHESTRATOR_PROJECT, Role, SearchResults, ThreadHits,
    ThreadId, ThreadPart,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Result, params};

use crate::store::{Store, lock};

/// Words are split at everything but letters and digits, and keep their accents, as in
/// `bunshn_client::find`. The index of two and three letters is for searching while typing.
/// System notes are left out: most repeat what another thread says.
const SCHEMA: &str = "
CREATE VIRTUAL TABLE messages_fts USING fts5(
    text, content='messages', content_rowid='id', columnsize=0, prefix='2 3',
    tokenize='unicode61 remove_diacritics 0');
CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages
WHEN new.role != 2
    AND new.id >= (SELECT CAST(value AS INTEGER) FROM config WHERE key = 'search_from')
BEGIN
    INSERT INTO messages_fts(rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages
WHEN old.role != 2
    AND old.id >= (SELECT CAST(value AS INTEGER) FROM config WHERE key = 'search_from')
BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, text) VALUES ('delete', old.id, old.text);
    INSERT OR REPLACE INTO config(key, value) VALUES ('search_clean', 'new');
END;
INSERT OR REPLACE INTO config(key, value)
    SELECT 'search_from', COALESCE(MAX(id) + 1, 0) FROM messages;
";

/// How much is indexed in one go, while nobody else gets to the store.
const BATCH: usize = 200;
const BATCH_TEXT: i64 = 128 * 1024;

/// Pages of the index merged in one go.
const MERGE: i64 = 100;

const MAX_THREADS: usize = 50;
/// Threads listed for what they are called.
const MAX_ABOUT: usize = 20;
const PER_THREAD: usize = 3;
/// Messages looked at for one search, newest first.
const MAX_SCAN: usize = 20_000;

/// Make the index, once. Whatever is in the database already waits for [`index_more`].
pub fn set_up(db: &Connection) -> Result<()> {
    let has = db
        .prepare("SELECT 1 FROM sqlite_master WHERE name = 'messages_fts'")?
        .exists([])?;
    if has {
        return Ok(());
    }
    db.execute_batch(&format!("BEGIN; {SCHEMA} COMMIT;"))
}

/// The oldest message in the index; 0 when all are.
fn indexed_from(db: &Connection) -> Result<i64> {
    db.query_row(
        "SELECT CAST(value AS INTEGER) FROM config WHERE key = 'search_from'",
        [],
        |r| r.get(0),
    )
}

/// Index the newest messages that are not yet. `false` when there are none left.
pub fn index_more(db: &Connection) -> Result<bool> {
    let from = indexed_from(db)?;
    if from == 0 {
        return Ok(false);
    }
    let mut next = 0;
    let mut size = 0_i64;
    let mut stmt = db.prepare_cached(
        "SELECT id, length(text) FROM messages WHERE id < ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![from, BATCH as i64])?;
    let mut n = 0;
    while let Some(r) = rows.next()? {
        (n, size) = (n + 1, size + r.get::<_, i64>(1)?);
        if n == BATCH || size >= BATCH_TEXT {
            next = r.get(0)?;
            break;
        }
    }
    db.prepare_cached(
        "INSERT INTO messages_fts(rowid, text)
         SELECT id, text FROM messages WHERE id >= ?1 AND id < ?2 AND role != 2 ORDER BY id",
    )?
    .execute([next, from])?;
    db.execute(
        "UPDATE config SET value = ?1 WHERE key = 'search_from'",
        [next.to_string()],
    )?;
    Ok(next > 0)
}

/// The words of a deleted message must leave the file, as its text does (`Store::open`), but the
/// index only marks them as deleted until it is merged. FTS5 can also take them out at once
/// (`secure-delete`): for a thread of 5,000 messages that took half a minute. So merge it all, a
/// step at a time. `false` when nothing deleted is left.
pub fn clean_more(db: &Connection) -> Result<bool> {
    let state: Option<String> = db
        .query_row(
            "SELECT value FROM config WHERE key = 'search_clean'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(state) = state else {
        return Ok(false);
    };
    // Below zero, it begins to merge everything into one; above, it goes on with that.
    let pages = if state == "new" { -MERGE } else { MERGE };
    let before = db.total_changes();
    db.execute(
        "INSERT INTO messages_fts(messages_fts, rank) VALUES ('merge', ?1)",
        [pages],
    )?;
    // How FTS5 says that it had nothing left to do.
    let done = state != "new" && db.total_changes() - before < 2;
    db.execute_batch(if done {
        "DELETE FROM config WHERE key = 'search_clean'"
    } else {
        "UPDATE config SET value = 'on' WHERE key = 'search_clean'"
    })?;
    Ok(!done)
}

/// Bring the index up to date a little at a time: with what a database from before the search
/// holds, and without what was deleted. Ends with the store.
pub fn tend(store: Weak<Mutex<Store>>) {
    std::thread::spawn(move || {
        while let Some(store) = store.upgrade() {
            match lock(&store).tend_index() {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => return eprintln!("search: the index is behind: {}", e.message),
            }
            drop(store);
            // Others get their turn.
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

/// A connection to search with, beside the store's own.
pub fn open(file: &Path) -> Result<Connection> {
    Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

/// The threads that `query` finds.
pub fn threads(db: &Connection, query: &str) -> Result<SearchResults> {
    threads_in(db, query, &|_| true, &|_| i64::MAX, &|_| ())
}

/// Of the threads that `may` be found, those that `query` finds in messages before `before`.
/// Every text goes through `clean` first: a key that an excerpt cuts would not be found in it.
pub fn threads_in(
    db: &Connection,
    query: &str,
    may: &dyn Fn(&ThreadId) -> bool,
    before: &dyn Fn(&ThreadId) -> i64,
    clean: &dyn Fn(&mut String),
) -> Result<SearchResults> {
    let terms = find::terms(query);
    let mut out = SearchResults {
        indexing: indexed_from(db)? > 0,
        ..Default::default()
    };
    if terms.is_empty() {
        return Ok(out);
    }
    about(db, &terms, may, clean, &mut out)?;
    // The index knows words. What is between them is compared below.
    let words: Vec<String> = terms
        .iter()
        .map(|t| (t.text(), if t.ends_word() { "" } else { "*" }))
        .filter(|(text, _)| text.contains(char::is_alphanumeric))
        .map(|(text, more)| format!("\"{text}\"{more}"))
        .collect();
    if words.is_empty() {
        return Ok(out);
    }
    let mut at: HashMap<String, usize> = (out.threads.iter().enumerate())
        .map(|(i, t)| (t.thread_id.0.clone(), i))
        .collect();
    let mut hits = db.prepare(
        "SELECT m.id, m.thread_id FROM messages_fts f CROSS JOIN messages m ON m.id = f.rowid
         WHERE f.messages_fts MATCH ?1 ORDER BY f.rowid DESC",
    )?;
    let mut message = db.prepare("SELECT role, created_at, text FROM messages WHERE id = ?1")?;
    let mut rows = hits.query([words.join(" AND ")])?;
    let mut scanned = 0;
    while let Some(r) = rows.next()? {
        let (id, thread): (i64, String) = (r.get(0)?, r.get(1)?);
        let thread = ThreadId(thread);
        // First, so that what may not be found does not count.
        if id >= before(&thread) || !may(&thread) {
            continue;
        }
        scanned += 1;
        if scanned > MAX_SCAN {
            out.more = true;
            break;
        }
        let known = at.get(&thread.0).copied();
        if known.is_some_and(|i| out.threads[i].messages.len() == PER_THREAD) {
            continue;
        }
        let found = message
            .query_row([id], |r| {
                let role = role(r.get(0)?);
                let mut message: String = r.get(2)?;
                clean(&mut message);
                let text = find::shown(role, &message);
                Ok(terms.iter().all(|t| t.is_in(&text)).then(|| MessageHit {
                    id,
                    role,
                    created_at: r.get(1).unwrap_or_default(),
                    snippet: find::message_snippet(role, &message, &terms),
                }))
            })
            .optional()?
            .flatten();
        let Some(found) = found else { continue };
        let i = match known {
            Some(i) => i,
            None if out.threads.len() == MAX_THREADS => {
                out.more = true;
                break;
            }
            None => {
                at.insert(thread.0.clone(), out.threads.len());
                out.threads.push(ThreadHits {
                    thread_id: thread,
                    about: None,
                    messages: Vec::new(),
                });
                out.threads.len() - 1
            }
        };
        out.threads[i].messages.push(found);
    }
    Ok(out)
}

/// Of a message in the index: notes of the app are not there.
fn role(stored: i64) -> Role {
    if stored == 0 {
        Role::User
    } else {
        Role::Assistant
    }
}

/// The threads whose title, pull request, branch and project have every term, the best part first
/// and then the latest used.
fn about(
    db: &Connection,
    terms: &[Term],
    may: &dyn Fn(&ThreadId) -> bool,
    clean: &dyn Fn(&mut String),
    out: &mut SearchResults,
) -> Result<()> {
    let terms: Vec<Term> = terms.iter().map(Term::anywhere).collect();
    // The projects that stand for none have no name to find.
    let mut stmt = db.prepare(
        "SELECT t.id, t.title, t.pr_number, t.pr_title, COALESCE(t.branch, t.workspace_branch, ''),
                CASE WHEN p.default_thread_id = '' OR p.id = ?1 THEN '' ELSE p.name END
         FROM threads t JOIN projects p ON p.id = t.project_id ORDER BY t.updated_at DESC",
    )?;
    let mut rows = stmt.query([ORCHESTRATOR_PROJECT])?;
    let mut found = Vec::new();
    while let Some(r) = rows.next()? {
        if !may(&ThreadId(r.get(0)?)) {
            continue;
        }
        let number: Option<i64> = r.get(2)?;
        let pr: String = r.get(3)?;
        let pr = number.map_or(pr.clone(), |n| format!("#{n} {pr}"));
        let mut parts = [
            (ThreadPart::Title, r.get(1)?),
            (ThreadPart::PullRequest, pr),
            (ThreadPart::Branch, r.get(4)?),
            (ThreadPart::Project, r.get(5)?),
        ];
        parts.iter_mut().for_each(|(_, text)| clean(text));
        if !terms
            .iter()
            .all(|t| parts.iter().any(|(_, text)| t.is_in_name(text)))
        {
            continue;
        }
        let best = parts.iter().min_by_key(|(part, text)| {
            let missing = terms.iter().filter(|t| !t.is_in_name(text)).count();
            (missing, *part)
        });
        let Some((part, text)) = best else { continue };
        found.push(ThreadHits {
            thread_id: ThreadId(r.get(0)?),
            about: Some(AboutHit {
                part: *part,
                snippet: find::snippet(text.trim(), &terms),
            }),
            messages: Vec::new(),
        });
    }
    found.sort_by_key(|t| t.about.as_ref().map(|a| a.part));
    out.more = found.len() > MAX_ABOUT;
    found.truncate(MAX_ABOUT);
    out.threads = found;
    Ok(())
}

/// The messages of a thread, older than `before`, that have `text` in them.
pub fn in_thread(
    db: &Connection,
    thread: &ThreadId,
    text: &str,
    before: Option<i64>,
) -> Result<Vec<FoundMessage>> {
    let Some(term) = find::literal(text) else {
        return Ok(Vec::new());
    };
    let mut stmt = db.prepare(
        "SELECT id, role, text FROM messages WHERE thread_id = ?1 AND id < ?2 AND role != 2 ORDER BY id",
    )?;
    let mut rows = stmt.query(params![thread.0, before.unwrap_or(i64::MAX)])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let text = find::shown(role(r.get(1)?), r.get_ref(2)?.as_str()?);
        let count = term.find_in(&text).len() as u32;
        if count > 0 {
            let id = r.get(0)?;
            out.push(FoundMessage { id, count });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::{
        Event, PermissionMode, ProjectId, Provider, Request, Response, Timeline,
    };

    struct Rig {
        store: Store,
        dir: std::path::PathBuf,
        project: ProjectId,
    }

    impl Rig {
        fn new() -> Self {
            let dir = crate::temp::temp_dir("search");
            let mut store = Store::open(&dir.join("t.db")).unwrap();
            let path = dir.to_string_lossy().into_owned();
            let Response::Project(p) = store.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            Self {
                store,
                dir,
                project: p.id,
            }
        }

        fn thread(&mut self, title: &str) -> ThreadId {
            let new = Request::CreateThread {
                project_id: self.project.clone(),
                title: title.into(),
                provider: Provider::ClaudeCode,
                model: None,
                permission_mode: PermissionMode::Default,
            };
            match self.store.handle(new).unwrap() {
                Response::Thread(t) => t.id,
                r => panic!("{r:?}"),
            }
        }

        fn say(&mut self, t: &ThreadId, role: Role, text: &str) {
            let said = Event::MessageAppended {
                thread_id: t.clone(),
                role,
                text: text.into(),
                message_id: None,
            };
            self.store.emit(t, None, vec![said]).unwrap();
        }

        /// The threads found, each with the text of its marks.
        fn find(&self, query: &str) -> Vec<(ThreadId, Vec<String>)> {
            let marked = |s: &bunshn_protocol::Snippet| {
                let marks = s.marks.iter();
                let marks = marks.map(|&(a, b)| s.text[a as usize..b as usize].to_owned());
                marks.collect::<Vec<_>>().join("|")
            };
            let found = threads(self.store.db(), query).unwrap().threads;
            let found = found.into_iter().map(|t| {
                let about = t.about.iter().map(|a| marked(&a.snippet));
                let said = t.messages.iter().map(|m| marked(&m.snippet));
                (t.thread_id, about.chain(said).collect())
            });
            found.collect()
        }

        fn reopen(self) -> Self {
            let Self {
                store,
                dir,
                project,
            } = self;
            drop(store);
            let store = Store::open(&dir.join("t.db")).unwrap();
            Self {
                store,
                dir,
                project,
            }
        }

        /// Whether the index holds exactly what the messages say.
        fn check(&self) {
            let check = "INSERT INTO messages_fts(messages_fts) VALUES ('integrity-check')";
            self.store.db().execute(check, []).unwrap();
        }
    }

    fn hit(t: &ThreadId, marks: &[&str]) -> (ThreadId, Vec<String>) {
        (t.clone(), marks.iter().map(|m| m.to_string()).collect())
    }

    #[test]
    fn finds_messages_by_word_and_exact_phrase() {
        let mut r = Rig::new();
        let (a, b) = (r.thread("One"), r.thread("Two"));
        r.say(&a, Role::User, "Why does the reconnect loop spin?");
        r.say(&a, Role::Assistant, "The loop: reconnect() never backs off");
        r.say(&b, Role::Assistant, "Reconnecting is a loop, see `net.rs`");
        r.say(&b, Role::System, "A note about the reconnect loop");
        r.check();

        // Newest first; every word must be there, in any order.
        assert_eq!(
            r.find("loop recon"),
            [
                hit(&b, &["Recon|loop"]),
                hit(&a, &["loop|recon", "recon|loop"])
            ]
        );
        assert_eq!(r.find("\"reconnect loop\""), [hit(&a, &["reconnect loop"])]);
        // The index alone would take these for the same words.
        assert_eq!(r.find("\"loop reconnect\""), []);
        assert_eq!(
            r.find("\"loop: reconnect\""),
            [hit(&a, &["loop: reconnect"])]
        );
        assert_eq!(r.find("net.rs"), [hit(&b, &["net.rs"])]);
        assert_eq!(r.find("loop missing"), []);
        for odd in ["", "\"", "-> ()", "a\" OR \"b", "NEAR(", "*", "text:loop"] {
            assert_eq!(r.find(odd), [], "{odd}");
        }
    }

    /// An agent that searches learns nothing of threads it may not read, also not that there is
    /// more, and they do not use up its search.
    #[test]
    fn messages_that_may_not_be_found_do_not_count() {
        let mut r = Rig::new();
        let (mine, hidden) = (r.thread("Mine"), r.thread("Hidden"));
        r.say(&mine, Role::User, "the needle");
        let many = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i <= ?2)
                    INSERT INTO messages (thread_id, role, text, created_at)
                    SELECT ?1, 0, 'needle', 0 FROM n";
        let db = r.store.db();
        db.execute(many, params![hidden.0, MAX_SCAN as i64])
            .unwrap();
        let find = |may: &dyn Fn(&ThreadId) -> bool| {
            let found = threads_in(db, "needle", may, &|_| i64::MAX, &|_| ()).unwrap();
            let ids: Vec<_> = found.threads.into_iter().map(|t| t.thread_id).collect();
            (ids, found.more)
        };
        assert_eq!(find(&|t| *t == mine), (vec![mine.clone()], false));
        assert_eq!(find(&|_| true), (vec![hidden.clone()], true));
    }

    #[test]
    fn finds_threads_by_what_they_are_called() {
        let mut r = Rig::new();
        let (a, b) = (r.thread("Fix the parser"), r.thread("Other"));
        r.store.set_branch(&b, Some("bunshn/parser-speed")).unwrap();
        r.store
            .set_pr(&a, "https://example.com/12", Some(12), "Faster lexer")
            .unwrap();
        r.say(&b, Role::User, "the parser is slow");
        let parts = |query: &str| -> Vec<_> {
            let found = threads(r.store.db(), query).unwrap().threads;
            let about = |t: ThreadHits| (t.thread_id, t.about.unwrap().part, t.messages.len());
            found.into_iter().map(about).collect()
        };
        assert_eq!(
            parts("parser"),
            [
                (a.clone(), ThreadPart::Title, 0),
                (b.clone(), ThreadPart::Branch, 1)
            ]
        );
        assert_eq!(parts("#12"), [(a.clone(), ThreadPart::PullRequest, 0)]);
        assert_eq!(parts("lexer"), [(a.clone(), ThreadPart::PullRequest, 0)]);
        // Words may come from different parts. Archived threads are found too.
        let archive = Request::ArchiveThread {
            thread_id: a.clone(),
            archived: true,
        };
        r.store.handle(archive).unwrap();
        let name = r.dir.file_name().unwrap().to_string_lossy().into_owned();
        let found = threads(r.store.db(), &format!("lexer {name}")).unwrap();
        assert_eq!(found.threads[0].thread_id, a);
        // A polled title replaces the old one.
        r.store
            .set_pr_state(&a, bunshn_protocol::PrState::Open, "Tokens", None)
            .unwrap();
        assert_eq!(r.find("lexer"), []);
        assert_eq!(r.find("tokens"), [hit(&a, &["Tokens"])]);
    }

    #[test]
    fn a_title_is_found_by_its_words_in_any_order() {
        let mut r = Rig::new();
        let t = r.thread("Explain the entry point");
        r.thread("Explain the exit");
        for query in [
            "entry point",
            "point entry",
            "entr poi",
            "entry-point",
            "Entry, point",
        ] {
            let found = threads(r.store.db(), query).unwrap().threads;
            let found: Vec<_> = found.iter().map(|f| &f.thread_id).collect();
            assert_eq!(found, [&t], "{query}");
        }
        assert_eq!(r.find("\"point entry\""), []);
    }

    #[test]
    fn an_older_store_is_indexed_bit_by_bit() {
        let mut r = Rig::new();
        let (a, b) = (r.thread("Old"), r.thread("Gone"));
        for i in 0..300 {
            r.say(&a, Role::User, &format!("apple number{i}"));
        }
        for i in 0..300 {
            r.say(&b, Role::User, &format!("pear number{i}"));
        }
        // As it was before the search.
        r.store
            .db()
            .execute_batch(
                "DROP TRIGGER messages_fts_insert; DROP TRIGGER messages_fts_delete;
                 DROP TABLE messages_fts; DELETE FROM config WHERE key = 'search_from';
                 ALTER TABLE threads DROP COLUMN pr_title;",
            )
            .unwrap();
        let mut r = r.reopen();
        assert!(threads(r.store.db(), "apple").unwrap().indexing);
        assert_eq!(r.find("apple"), []);

        // What is said meanwhile is found at once, and the newest of the old messages first.
        r.say(&a, Role::User, "a plum");
        assert_eq!(r.find("plum"), [hit(&a, &["plum"])]);
        assert!(r.store.tend_index().unwrap());
        assert_eq!(r.find("number299"), [hit(&b, &["number299"])]);
        assert_eq!(r.find("number0"), []);

        // A thread that is half indexed goes, and its ids are used again below the mark.
        let doomed = r.store.doom_thread(&b).unwrap();
        r.store.delete_rows(&doomed).unwrap();
        assert_eq!(r.find("pear"), []);
        let mut r = r.reopen();
        r.say(&a, Role::User, "a fig");
        while r.store.tend_index().unwrap() {}
        assert!(!r.store.tend_index().unwrap());
        assert!(!threads(r.store.db(), "apple").unwrap().indexing);
        assert_eq!(r.find("number0"), [hit(&a, &["number0"])]);
        assert_eq!(r.find("plum fig"), []);
        assert_eq!(r.find("fig"), [hit(&a, &["fig"])]);
        r.check();
        assert!(!r.reopen().store.tend_index().unwrap());
    }

    #[test]
    fn a_hit_far_back_is_paged_to() {
        let mut r = Rig::new();
        let t = r.thread("Long");
        r.say(&t, Role::User, "the Needle and the needle");
        for i in 0..450 {
            r.say(&t, Role::Assistant, &format!("hay {i}"));
        }
        r.say(&t, Role::System, "a needle in a note");
        r.say(&t, Role::User, "needles");
        let newest = threads(r.store.db(), "needle").unwrap().threads;
        let ids: Vec<i64> = newest[0].messages.iter().map(|m| m.id).collect();
        assert_eq!(ids.len(), 2);

        // What a client does: look for older ones than it has, then load until they are there.
        let mut page = |before| {
            let get = Request::GetTimelinePage {
                thread_id: t.clone(),
                before,
                limit: 200,
            };
            match r.store.handle(get).unwrap() {
                Response::TimelinePage { timeline, .. } => timeline,
                r => panic!("{r:?}"),
            }
        };
        let first = |t: &Timeline| t.messages[0].id;
        let mut shown = page(None);
        let db = open(&r.dir.join("t.db")).unwrap();
        let older = in_thread(&db, &t, "NEEDLE", Some(first(&shown))).unwrap();
        assert_eq!(
            older,
            [FoundMessage {
                id: ids[1],
                count: 2
            }]
        );
        assert_eq!(in_thread(&db, &t, "needle", None).unwrap().len(), 2);
        let mut pages = 1;
        while first(&shown) > older[0].id {
            shown = page(Some(first(&shown)));
            pages += 1;
        }
        assert_eq!(pages, 3);
        let at = shown.messages.iter().find(|m| m.id == older[0].id);
        assert_eq!(at.unwrap().text, "the Needle and the needle");
    }

    /// `cargo test --release -p bunshn-server --lib search::tests::speed -- --ignored --nocapture`
    #[test]
    #[ignore = "measures; makes a store of 100,000 messages"]
    fn speed() {
        let mut r = Rig::new();
        let vocabulary: Vec<String> = (0..20_000).map(|i| format!("w{:x}", i * 7919)).collect();
        let mut seed = 1_u64;
        let mut word = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            // Few words are common, as in real text.
            let x = (seed >> 33) as f64 / (1_u64 << 31) as f64;
            vocabulary[(x * x * x * 20_000.) as usize].as_str()
        };
        let ids: Vec<ThreadId> = (0..4000)
            .map(|i| r.thread(&format!("Thread {i}")))
            .collect();
        let db = r.store.db();
        db.execute_batch("BEGIN; DROP TRIGGER messages_fts_insert")
            .unwrap();
        let mut add = db
            .prepare(
                "INSERT INTO messages(thread_id, role, text, created_at) VALUES (?1, 1, ?2, 0)",
            )
            .unwrap();
        for i in 0..100_000 {
            // One thread is long.
            let t = if i % 20 == 0 { 0 } else { i % 4000 };
            let text: Vec<&str> = (0..100).map(|_| word()).collect();
            add.execute(params![ids[t].0, text.join(" ")]).unwrap();
        }
        drop(add);
        db.execute_batch(
            "COMMIT; DROP TRIGGER messages_fts_delete; DROP TABLE messages_fts;
             DELETE FROM config WHERE key = 'search_from'",
        )
        .unwrap();
        let size = |r: &Rig| std::fs::metadata(r.dir.join("t.db")).unwrap().len() >> 20;
        let time = |what: &str, f: &mut dyn FnMut()| {
            let start = std::time::Instant::now();
            f();
            eprintln!("{what}: {:?}", start.elapsed());
        };
        let before = size(&r);
        let mut r = Some(r);
        time("open after the upgrade", &mut || {
            r = r.take().map(Rig::reopen)
        });
        let mut r = r.unwrap();
        let mut worst = Duration::ZERO;
        time("index all", &mut || {
            loop {
                let start = std::time::Instant::now();
                let more = r.store.tend_index().unwrap();
                worst = worst.max(start.elapsed());
                if !more {
                    break;
                }
            }
        });
        eprintln!("longest hold of the store: {worst:?}");
        let mut r = r.reopen();
        eprintln!("file: {before} MB before, {} MB after", size(&r));
        for q in [
            "w",
            "w0",
            "wab",
            "w0 w1eef",
            "\"w0 w0\"",
            "w9a1b3c",
            "thread 39",
        ] {
            let found = threads(r.store.db(), q).unwrap();
            let n = found.threads.len();
            time(&format!("{q}: {n} threads"), &mut || {
                threads(r.store.db(), q).unwrap();
            });
        }
        time("find in the long thread", &mut || {
            in_thread(r.store.db(), &ids[0], "w1e", None).unwrap();
        });
        time("add a message", &mut || {
            r.say(&ids[1], Role::User, "one more")
        });
        for (what, id) in [
            ("delete a thread", &ids[1]),
            ("delete the long thread", &ids[0]),
        ] {
            let doomed = r.store.doom_thread(id).unwrap();
            time(what, &mut || r.store.delete_rows(&doomed).unwrap());
            let mut worst = Duration::ZERO;
            time("  clean the index", &mut || {
                loop {
                    let start = std::time::Instant::now();
                    let more = r.store.tend_index().unwrap();
                    worst = worst.max(start.elapsed());
                    if !more {
                        break;
                    }
                }
            });
            eprintln!("  longest hold of the store: {worst:?}");
        }
    }
}
