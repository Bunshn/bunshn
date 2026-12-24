//! The secrets in Bunshn's own files (`tools.json`, `forges.json`) are encrypted, and the key to
//! them is in the keychain of the system: Credential Manager, macOS Keychain or Secret Service.
//! The secrets themselves are not in there, as Windows takes no more than 2560 bytes.
//!
//! Where there is no keychain, such as on a Linux server, they stay plain in the owner-only file.
//! A secret that cannot be opened stays as it is in the file, for when the keychain is back.

use std::{
    sync::{
        Once, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use anyhow::{Result, anyhow};
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey},
    rand::{SecureRandom as _, SystemRandom},
};

/// What an encrypted secret begins with; nonce and text follow in hex.
const SEALED: &str = "bunshn-sealed-1:";
/// The system may ask the user first. When they answer later than this, the key still arrives.
const WAIT: Duration = Duration::from_secs(5);

static ALLOWED: AtomicBool = AtomicBool::new(false);
static KEY: OnceLock<LessSafeKey> = OnceLock::new();

/// Let this process use the keychain. Tests never do. `BUNSHN_KEYCHAIN=off` forbids it.
pub fn use_keychain() {
    let off = std::env::var("BUNSHN_KEYCHAIN").is_ok_and(|v| v == "off");
    ALLOWED.store(!off, Ordering::SeqCst);
}

/// The key, asked for when the first secret needs it.
fn key() -> Option<&'static LessSafeKey> {
    static ASK: Once = Once::new();
    if KEY.get().is_none() && ALLOWED.load(Ordering::SeqCst) {
        ASK.call_once(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                match from_keychain("Bunshn") {
                    Ok(key) => drop(KEY.set(key)),
                    Err(e) => eprintln!("keychain: {e:#}"),
                }
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(WAIT);
        });
    }
    KEY.get()
}

/// shortcut: two servers that both make the first key at the same moment may keep different ones,
/// and one then asks for its secrets again; take a lock file if that ever happens.
fn from_keychain(service: &str) -> Result<LessSafeKey> {
    if let Err(e) = keyring::Entry::store_status() {
        return Err(anyhow!("{e}"));
    }
    let entry = keyring::Entry::new(service, "secrets")?;
    let bytes = match entry.get_secret() {
        // Only then: any other error may pass, and a new key would lose all secrets.
        Err(keyring::Error::NoEntry) => {
            let mut new = [0; 32];
            let random = SystemRandom::new().fill(&mut new);
            random.map_err(|_| anyhow!("no random numbers"))?;
            entry.set_secret(&new)?;
            entry.get_secret()?
        }
        found => found?,
    };
    from_bytes(&bytes)
}

fn from_bytes(bytes: &[u8]) -> Result<LessSafeKey> {
    let key = UnboundKey::new(&CHACHA20_POLY1305, bytes);
    let key = key.map_err(|_| anyhow!("Bunshn's entry is not a key"))?;
    Ok(LessSafeKey::new(key))
}

/// Whether secrets are encrypted here.
pub fn on() -> bool {
    key().is_some()
}

pub fn is_sealed(s: &str) -> bool {
    s.starts_with(SEALED)
}

/// Encrypt `s` for the file, if there is a keychain.
pub fn seal(s: &mut String) -> Result<()> {
    match key() {
        Some(key) if !is_sealed(s) => *s = seal_with(key, s)?,
        _ => {}
    }
    Ok(())
}

/// Decrypt `s`, if it is encrypted and this is the key.
pub fn open(s: &mut String) {
    if is_sealed(s)
        && let Some(plain) = key().and_then(|k| open_with(k, s))
    {
        *s = plain;
    }
}

fn seal_with(key: &LessSafeKey, s: &str) -> Result<String> {
    let failed = |_| anyhow!("a secret could not be encrypted");
    let mut nonce = [0; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).map_err(failed)?;
    let mut text = s.as_bytes().to_vec();
    let once = Nonce::assume_unique_for_key(nonce);
    key.seal_in_place_append_tag(once, Aad::empty(), &mut text)
        .map_err(failed)?;
    let hex = nonce.iter().chain(&text).map(|b| format!("{b:02x}"));
    Ok(SEALED.to_owned() + &hex.collect::<String>())
}

fn open_with(key: &LessSafeKey, s: &str) -> Option<String> {
    let hex = s.strip_prefix(SEALED)?.as_bytes().chunks(2);
    let byte = |c: &[u8]| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok();
    let bytes = hex.map(byte).collect::<Option<Vec<u8>>>()?;
    let (nonce, text) = bytes.split_at_checked(NONCE_LEN)?;
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut text = text.to_vec();
    let plain = key.open_in_place(nonce, Aad::empty(), &mut text).ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

/// Encrypt in this test process, without the keychain.
#[cfg(test)]
pub fn test_key() {
    let _ = KEY.set(from_bytes(&[7; 32]).unwrap());
}

/// What a computer with another key wrote.
#[cfg(test)]
pub fn sealed_elsewhere(s: &str) -> String {
    seal_with(&from_bytes(&[8; 32]).unwrap(), s).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_key_opens_a_secret() {
        test_key();
        // A sign-in is longer than what Windows would take.
        let plain = "å token".repeat(1000);
        let (mut a, mut b) = (plain.clone(), plain.clone());
        seal(&mut a).unwrap();
        seal(&mut b).unwrap();
        assert!(is_sealed(&a) && a != b && !a.contains("token"));
        let once = a.clone();
        seal(&mut a).unwrap();
        assert_eq!(a, once, "not encrypted twice");
        open(&mut a);
        assert_eq!(a, plain);
        open(&mut a);
        assert_eq!(a, plain, "plain text stays");

        let mut changed = b.clone();
        let last = if changed.pop() == Some('0') { '1' } else { '0' };
        changed.push(last);
        for bad in [sealed_elsewhere("x"), changed, format!("{SEALED}zz")] {
            let mut s = bad.clone();
            open(&mut s);
            assert_eq!(s, bad, "kept as it is");
        }
    }

    /// Makes an entry of its own in this computer's keychain, and removes it.
    #[test]
    #[ignore]
    fn real_keychain_keeps_the_key() {
        const NAME: &str = "Bunshn test";
        let sealed = seal_with(&from_keychain(NAME).unwrap(), "secret").unwrap();
        let again = from_keychain(NAME).unwrap();
        let entry = keyring::Entry::new(NAME, "secrets").unwrap();
        entry.delete_credential().unwrap();
        assert_eq!(open_with(&again, &sealed).as_deref(), Some("secret"));
        assert!(matches!(entry.get_secret(), Err(keyring::Error::NoEntry)));
    }
}
