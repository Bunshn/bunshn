//! The computers the phone is paired with, kept in `computers.json`. A computer is known by its
//! certificate, so pairing one again replaces its address and token.

use std::{collections::HashSet, fs, io, io::Write as _, path::Path};

use bunshn_protocol::{Pairing, ProjectId};
use serde::{Deserialize, Serialize};

const FILE: &str = "computers.json";
/// What the app had when it knew one computer.
const OLD: &str = "pairing.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Computer {
    pub name: String,
    #[serde(flatten)]
    pub pairing: Pairing,
    /// The projects whose requests show in no thread above the one that asks.
    #[serde(default)]
    pub quiet: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Computers {
    /// The id of the one in use.
    pub current: Option<String>,
    pub list: Vec<Computer>,
}

pub fn id(p: &Pairing) -> String {
    p.cert_sha256.to_ascii_lowercase()
}

/// An address without its port.
pub fn host(addr: &str) -> &str {
    addr.rsplit_once(':').map_or(addr, |(host, _)| host)
}

/// In one go: if the phone goes off half-way, what the file had is still there.
pub fn write_whole(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = file.with_extension("new");
    let mut f = fs::File::create(&new)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(new, file)
}

impl Computers {
    /// The saved ones. A single pairing of an older app becomes the first of them.
    pub fn load(dir: &Path) -> Self {
        match fs::read(dir.join(FILE)) {
            Ok(json) => serde_json::from_slice(&json).unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let old = fs::read_to_string(dir.join(OLD)).ok();
                let mut all = Self::default();
                if let Some(p) = old.and_then(|s| crate::parse_pairing(&s).ok()) {
                    all.current = Some(id(&p));
                    all.put(p);
                    // If this fails the old file stays, for the next start.
                    let _ = all.save(dir);
                }
                all
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let file = dir.join(FILE);
        // What cannot be read is kept aside, not lost.
        if let Ok(old) = fs::read(&file)
            && serde_json::from_slice::<Self>(&old).is_err()
        {
            fs::write(dir.join("computers.json.bad"), old)?;
        }
        let json = serde_json::to_vec(self).map_err(io::Error::other)?;
        write_whole(&file, &json)?;
        // It has a token in it, and is not needed any more.
        let _ = fs::remove_file(dir.join(OLD));
        Ok(())
    }

    pub fn get(&self, of: &str) -> Option<&Computer> {
        self.list.iter().find(|c| id(&c.pairing) == of)
    }

    fn get_mut(&mut self, of: &str) -> Option<&mut Computer> {
        self.list.iter_mut().find(|c| id(&c.pairing) == of)
    }

    pub fn current(&self) -> Option<&Computer> {
        let current = self.current.as_deref().and_then(|c| self.get(c));
        current.or_else(|| self.list.first())
    }

    /// Add a computer, or give the one with this certificate its new address and token.
    pub fn put(&mut self, pairing: Pairing) {
        match self.get_mut(&id(&pairing)) {
            Some(c) => c.pairing = pairing,
            None => {
                let name = host(&pairing.addr).to_owned();
                self.list.push(Computer {
                    name,
                    pairing,
                    quiet: Vec::new(),
                });
            }
        }
    }

    /// False if the computer is not in the list.
    pub fn set_token(&mut self, of: &str, token: String) -> bool {
        self.get_mut(of)
            .map(|c| c.pairing.token = token.into())
            .is_some()
    }

    /// An empty name is the address again.
    pub fn rename(&mut self, of: &str, name: &str) {
        if let Some(c) = self.get_mut(of) {
            let name = name.trim();
            c.name = if name.is_empty() {
                host(&c.pairing.addr).to_owned()
            } else {
                name.to_owned()
            };
        }
    }

    /// See `Computer::quiet`. False if the computer is not in the list.
    pub fn keep_quiet(&mut self, of: &str, project: &str, quiet: bool) -> bool {
        let Some(c) = self.get_mut(of) else {
            return false;
        };
        c.quiet.retain(|p| p != project);
        if quiet {
            c.quiet.push(project.to_owned());
        }
        true
    }

    pub fn quiet(&self, of: &str) -> HashSet<ProjectId> {
        let its = self.get(of).map_or(&[][..], |c| &c.quiet);
        its.iter().map(|p| ProjectId(p.clone())).collect()
    }

    pub fn remove(&mut self, of: &str) {
        self.list.retain(|c| id(&c.pairing) != of);
        if self.current.as_deref() == Some(of) {
            self.current = self.list.first().map(|c| id(&c.pairing));
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;

    use super::*;

    /// An empty folder for one test.
    pub fn folder() -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bunshn-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The pairing of the computer with the certificate `cert` twice over.
    pub fn pairing(cert: &str, token: &str) -> Pairing {
        Pairing {
            addr: format!("{cert}.local:1"),
            cert_sha256: cert.repeat(32),
            token: token.into(),
        }
    }

    fn names(all: &Computers) -> Vec<&str> {
        all.list.iter().map(|c| &*c.name).collect()
    }

    #[test]
    fn the_single_pairing_of_an_older_app_is_kept() {
        let dir = folder();
        let old = serde_json::to_string(&pairing("ab", "t")).unwrap();
        fs::write(dir.join(OLD), &old).unwrap();
        let all = Computers::load(&dir);
        assert_eq!(all.current().unwrap().pairing, pairing("ab", "t"));
        assert_eq!(names(&all), ["ab.local"]);
        assert!(!dir.join(OLD).exists());
        assert_eq!(Computers::load(&dir).list, all.list);

        // Once all are gone, an old file does not bring one back.
        let mut all = Computers::load(&dir);
        all.remove(&"ab".repeat(32));
        all.save(&dir).unwrap();
        fs::write(dir.join(OLD), old).unwrap();
        assert!(Computers::load(&dir).list.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_old_pairing_stays_while_the_new_file_cannot_be_written() {
        let dir = folder();
        let old = serde_json::to_string(&pairing("ab", "t")).unwrap();
        fs::write(dir.join(OLD), old).unwrap();
        fs::create_dir(dir.join("computers.new")).unwrap();
        assert_eq!(names(&Computers::load(&dir)), ["ab.local"]);
        assert!(dir.join(OLD).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_stays_until_the_next_one_is_saved() {
        let dir = folder();
        let mut all = Computers::default();
        all.put(pairing("ab", "one"));
        all.save(&dir).unwrap();
        all.set_token(&"ab".repeat(32), "two".into());
        all.save(&dir).unwrap();
        let saved = || Computers::load(&dir).list[0].pairing.token.clone();
        assert_eq!(saved(), "two".into());
        // The next one cannot be written.
        fs::create_dir(dir.join("computers.new")).unwrap();
        all.set_token(&"ab".repeat(32), "three".into());
        all.save(&dir).unwrap_err();
        assert_eq!(saved(), "two".into());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_broken_file_is_kept_aside() {
        let dir = folder();
        fs::write(dir.join(FILE), "{half").unwrap();
        let mut all = Computers::load(&dir);
        assert!(all.list.is_empty());
        all.put(pairing("ab", "t"));
        all.save(&dir).unwrap();
        let aside = fs::read_to_string(dir.join("computers.json.bad")).unwrap();
        assert_eq!(aside, "{half");
        assert_eq!(names(&Computers::load(&dir)), ["ab.local"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn several_computers_have_names_and_one_is_current() {
        let dir = folder();
        let [a, b, c] = ["aa", "bb", "cc"].map(|x| x.repeat(32));
        let mut all = Computers::default();
        for x in ["aa", "bb", "cc"] {
            all.put(pairing(x, "t"));
        }
        all.rename(&b, "  Desk ");
        all.current = Some(b.clone());
        all.save(&dir).unwrap();
        let mut all = Computers::load(&dir);
        assert_eq!(names(&all), ["aa.local", "Desk", "cc.local"]);
        assert_eq!(all.current().unwrap().name, "Desk");

        // Paired again, whatever the case of its certificate: one entry, its name.
        let mut again = pairing("bb", "new");
        again.cert_sha256 = again.cert_sha256.to_uppercase();
        again.addr = "10.0.0.2:5".into();
        all.put(again.clone());
        assert_eq!(names(&all), ["aa.local", "Desk", "cc.local"]);
        assert_eq!(all.get(&b).unwrap().pairing, again);
        all.rename(&b, " ");
        assert_eq!(all.get(&b).unwrap().name, "10.0.0.2");

        all.remove(&c);
        assert_eq!(all.current, Some(b.clone()));
        all.remove(&b);
        assert_eq!(all.current, Some(a.clone()));
        all.remove(&a);
        assert_eq!((all.current.clone(), all.current()), (None, None));
        fs::remove_dir_all(dir).unwrap();
    }
}
