//! Device tokens: what a paired phone or remote desktop presents at its hello. Each device
//! has its own, stored as a SHA-256. A token lasts `TOKEN_TTL` from its issue; a device that
//! connects after `ROTATE_AFTER` is handed a fresh one (`Request::PairToken`), so a device in
//! regular use stays paired while an old copy of its token dies. The token it replaces works
//! for `GRACE` more, in case the device loses the answer; a device that comes back with it
//! is sent a fresh token again.

use anyhow::Result;
use bunshn_protocol::ClientInfo;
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
pub fn new_token() -> Result<String> {
    bunshn_client::random_hex(32)
}

/// Forget devices whose token has run out. Only on paths a client has authenticated for, so
/// a flood of bad hellos cannot make every hello pay for it.
fn prune(db: &Connection, now: i64) -> Result<()> {
    db.execute("DELETE FROM devices WHERE expires <= ?1", [now])?;
    Ok(())
}

/// Pair a new device. It asks for its token next (`renew`); one that never does is forgotten
/// after `GRACE`. Ids are random, so none comes back after its device was removed.
pub fn pair(db: &Connection, now: i64) -> Result<Device> {
    prune(db, now)?;
    db.execute(
        "INSERT INTO devices(id, hash, issued, expires) VALUES (random(), '', ?1, ?2)",
        params![now, now + GRACE],
    )?;
    Ok(Device {
        id: db.last_insert_rowid(),
        stale: true,
    })
}

/// Unpair a device: its tokens stop working.
pub fn remove(db: &Connection, id: i64) -> Result<()> {
    db.execute("DELETE FROM devices WHERE id = ?1", [id])?;
    Ok(())
}

/// Keep where a device was last connected from, and when.
pub fn seen(db: &Connection, id: i64, addr: &str, now: i64) -> Result<()> {
    db.execute(
        "UPDATE devices SET addr = ?2, seen = ?3 WHERE id = ?1",
        params![id, addr, now],
    )?;
    Ok(())
}

/// Every paired device as it was last seen, the latest first.
pub fn list(db: &Connection, now: i64) -> Result<Vec<ClientInfo>> {
    let mut q =
        db.prepare("SELECT id, addr, seen FROM devices WHERE expires > ?1 ORDER BY seen DESC")?;
    let rows = q.query_map([now], |r| {
        Ok(ClientInfo {
            addr: r.get(1)?,
            local: false,
            since: r.get(2)?,
            device: Some(r.get(0)?),
            connected: false,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A device that presented a valid token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Device {
    pub id: i64,
    /// It never got its current token: it came with the one it was told to replace, or it has
    /// only just been paired.
    pub stale: bool,
}

/// The device `token` belongs to, while the token is valid.
pub fn check(db: &Connection, token: &str, now: i64) -> Result<Option<Device>> {
    Ok(db
        .query_row(
            "SELECT id, hash = ?1 FROM devices
             WHERE (hash = ?1 AND expires > ?2) OR (prev_hash = ?1 AND prev_expires > ?2)",
            params![hash(token), now],
            |r| {
                Ok(Device {
                    id: r.get(0)?,
                    stale: !r.get::<_, bool>(1)?,
                })
            },
        )
        .optional()?)
}

/// A fresh token for `device` once its current one is older than `ROTATE_AFTER`, or at once
/// if it is `stale`; `None` means it keeps the one it has. A stale device that lost the answer
/// with its new token gets another in that one's place, and the token it holds keeps only the
/// grace it was already given.
pub fn renew(db: &Connection, device: Device, now: i64) -> Result<Option<String>> {
    prune(db, now)?;
    let token = new_token()?;
    let changed = if device.stale {
        db.execute(
            "UPDATE devices SET hash = ?2, issued = ?3, expires = ?4 WHERE id = ?1",
            params![device.id, hash(&token), now, now + TOKEN_TTL],
        )?
    } else {
        db.execute(
            "UPDATE devices SET prev_hash = hash, prev_expires = ?2, hash = ?3, issued = ?4,
                 expires = ?5
             WHERE id = ?1 AND issued <= ?6",
            params![
                device.id,
                now + GRACE,
                hash(&token),
                now,
                now + TOKEN_TTL,
                now - ROTATE_AFTER
            ],
        )?
    };
    Ok((changed == 1).then_some(token))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db
    }

    /// A new device's id and token.
    fn issue(db: &Connection, now: i64) -> Result<(i64, String)> {
        let device = pair(db, now)?;
        Ok((device.id, renew(db, device, now)?.expect("a first token")))
    }

    #[test]
    fn a_device_that_never_asks_for_its_token_is_forgotten() {
        let db = db();
        pair(&db, 1_000).unwrap();
        assert_eq!(check(&db, "", 1_001).unwrap(), None);
        renew(&db, pair(&db, 1_000 + GRACE).unwrap(), 1_000 + GRACE).unwrap();
        let rows: i64 = db
            .query_row("SELECT count(*) FROM devices", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn tokens_expire_and_rotate() {
        let db = db();
        let (id, first) = issue(&db, 1_000).unwrap();
        let fresh = Device { id, stale: false };
        assert_eq!(check(&db, &first, 1_001).unwrap(), Some(fresh));
        assert_eq!(check(&db, "wrong", 1_001).unwrap(), None);
        // Too new to rotate.
        assert_eq!(renew(&db, fresh, 1_000 + ROTATE_AFTER - 1).unwrap(), None);

        let at = 1_000 + ROTATE_AFTER;
        let second = renew(&db, fresh, at).unwrap().expect("a day old: rotated");
        assert_eq!(check(&db, &second, at).unwrap(), Some(fresh));
        let stale = Device { id, stale: true };
        assert_eq!(check(&db, &first, at + GRACE - 1).unwrap(), Some(stale));
        assert_eq!(check(&db, &first, at + GRACE).unwrap(), None, "grace over");

        // Unused for the whole lifetime: refused, and the row goes at the next pairing.
        assert_eq!(check(&db, &second, at + TOKEN_TTL).unwrap(), None);
        issue(&db, at + TOKEN_TTL).unwrap();
        let rows: i64 = db
            .query_row("SELECT count(*) FROM devices", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "only the new device");
    }

    #[test]
    fn a_lost_rotation_is_sent_again() {
        let db = db();
        let (id, first) = issue(&db, 1_000).unwrap();
        let at = 1_000 + ROTATE_AFTER;
        let lost = renew(&db, Device { id, stale: false }, at)
            .unwrap()
            .unwrap();

        // The answer never arrived: the device comes back with its old token and gets a new
        // one, though the current token is not a day old.
        let stale = check(&db, &first, at + 60).unwrap().unwrap();
        assert!(stale.stale);
        let third = renew(&db, stale, at + 60).unwrap().expect("sent again");
        assert_eq!(check(&db, &lost, at + 60).unwrap(), None, "never delivered");
        let fresh = Some(Device { id, stale: false });
        assert_eq!(check(&db, &third, at + 60).unwrap(), fresh);
        // The old token keeps only the grace it had.
        assert!(check(&db, &first, at + GRACE - 1).unwrap().is_some());
        assert_eq!(check(&db, &first, at + GRACE).unwrap(), None);
        assert_eq!(check(&db, &third, at + GRACE).unwrap(), fresh);
    }
}
