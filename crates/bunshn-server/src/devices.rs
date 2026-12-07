//! Device tokens: what a paired phone or remote desktop presents at its hello. Each device
//! has its own, stored as a SHA-256. A token lasts `TOKEN_TTL` from its issue; a device that
//! connects after `ROTATE_AFTER` is handed a fresh one (`Request::PairToken`), so a device in
//! regular use stays paired while an old copy of its token dies. The token it replaces works
//! for `GRACE` more, in case the device loses the answer.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension as _, params};

const DAY: i64 = 24 * 60 * 60;
pub const TOKEN_TTL: i64 = 30 * DAY;
const ROTATE_AFTER: i64 = DAY;
const GRACE: i64 = 10 * 60;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS devices(
    id INTEGER PRIMARY KEY, hash TEXT NOT NULL, issued INTEGER NOT NULL,
    expires INTEGER NOT NULL, prev_hash TEXT, prev_expires INTEGER);
";

/// Unix seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn hash(token: &str) -> String {
    bunshn_client::fingerprint(token.as_bytes())
}

/// 256 random bits as hex.
pub fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Pair a new device: its id and token.
pub fn issue(db: &Connection, now: i64) -> Result<(i64, String)> {
    let token = new_token();
    db.execute(
        "INSERT INTO devices(hash, issued, expires) VALUES (?1, ?2, ?3)",
        params![hash(&token), now, now + TOKEN_TTL],
    )?;
    Ok((db.last_insert_rowid(), token))
}

/// The device `token` belongs to, while the token is valid. Expired devices are forgotten.
pub fn check(db: &Connection, token: &str, now: i64) -> Result<Option<i64>> {
    db.execute("DELETE FROM devices WHERE expires <= ?1", [now])?;
    let h = hash(token);
    Ok(db
        .query_row(
            "SELECT id FROM devices
             WHERE hash = ?1 OR (prev_hash = ?1 AND prev_expires > ?2)",
            params![h, now],
            |r| r.get(0),
        )
        .optional()?)
}

/// A fresh token for device `id` once its current one is older than `ROTATE_AFTER`; `None`
/// means it keeps the one it has.
pub fn renew(db: &Connection, id: i64, now: i64) -> Result<Option<String>> {
    let token = new_token();
    let changed = db.execute(
        "UPDATE devices SET prev_hash = hash, prev_expires = ?2, hash = ?3, issued = ?4,
             expires = ?5
         WHERE id = ?1 AND issued <= ?6",
        params![
            id,
            now + GRACE,
            hash(&token),
            now,
            now + TOKEN_TTL,
            now - ROTATE_AFTER
        ],
    )?;
    Ok((changed == 1).then_some(token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_expire_and_rotate() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        let (id, first) = issue(&db, 1_000).unwrap();
        assert_eq!(check(&db, &first, 1_001).unwrap(), Some(id));
        assert_eq!(check(&db, "wrong", 1_001).unwrap(), None);
        // Too new to rotate.
        assert_eq!(renew(&db, id, 1_000 + ROTATE_AFTER - 1).unwrap(), None);

        let at = 1_000 + ROTATE_AFTER;
        let second = renew(&db, id, at).unwrap().expect("a day old: rotated");
        assert_eq!(check(&db, &second, at).unwrap(), Some(id));
        assert_eq!(check(&db, &first, at + GRACE - 1).unwrap(), Some(id));
        assert_eq!(check(&db, &first, at + GRACE).unwrap(), None, "grace over");

        // Unused for the whole lifetime: gone, row and all.
        assert_eq!(check(&db, &second, at + TOKEN_TTL).unwrap(), None);
        let rows: i64 = db
            .query_row("SELECT count(*) FROM devices", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }
}
