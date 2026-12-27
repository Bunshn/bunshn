//! `Speak`: text to speech for clients that read replies aloud. The Kokoro model loads on the
//! first request and unloads after 5 minutes idle. Its files (model, voice, dictionaries) are
//! fetched only on `DownloadVoice`, for which the user was asked, and checked by
//! `bunshn_dictate::download`, like the dictation weights.

use std::{
    path::{Path, PathBuf},
    process::Child,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use bunshn_dictate::{Error, download};
use bunshn_protocol::{MAX_SPEAK_CHARS, ProtoError, Response, VoiceState};
use bunshn_speak::{Fetch, RATE, Speaker};

use crate::store::{bad, downloading};

const IDLE: Duration = Duration::from_secs(300);
/// How often a download is looked at, and told of.
const TICK: Duration = Duration::from_millis(500);

/// The loaded model and when it was last used.
type Loaded = Arc<Mutex<Option<(Arc<Speaker>, Instant)>>>;

pub struct Voices {
    dir: PathBuf,
    /// Where `dir` is not Bunshn's own folder: the list of the files that it fetched into it, one
    /// path a line. No others are deleted.
    fetched: Option<PathBuf>,
    /// The files a voice needs; not the real ones in tests.
    files: fn(&str) -> Vec<Fetch>,
    loaded: Loaded,
    /// Held while text is spoken: requests run one at a time, so several cannot multiply the
    /// model's memory and CPU use.
    busy: Mutex<()>,
    job: Mutex<Job>,
    ended: Condvar,
}

#[derive(Default)]
struct Job {
    running: Option<Running>,
    /// How the last download failed.
    why: Option<&'static str>,
}

struct Running {
    cancel: Arc<AtomicBool>,
    got: u64,
    bytes: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Before a name becomes part of a path and an address.
pub fn check(voice: &str) -> Result<(), ProtoError> {
    match bunshn_speak::valid_voice(voice) {
        true => Ok(()),
        false => Err(bad("unknown voice")),
    }
}

impl Voices {
    /// The voices in `BUNSHN_SPEAK_DIR`, else in `<data>/models/kokoro`.
    pub fn new(data: &Path) -> Self {
        let own = std::env::var_os("BUNSHN_SPEAK_DIR").map(PathBuf::from);
        let shared = own.is_some();
        let dir = own.unwrap_or_else(|| data.join("models").join("kokoro"));
        let list = shared.then(|| data.join("fetched-voices.txt"));
        let new = Self::with(dir, list, bunshn_speak::files);
        // What a server that was killed had fetched. Another one may use a shared folder now.
        if !shared {
            for path in new.all() {
                let _ = std::fs::remove_file(download::part_path(&path));
            }
        }
        new
    }

    fn with(dir: PathBuf, fetched: Option<PathBuf>, files: fn(&str) -> Vec<Fetch>) -> Self {
        Self {
            dir,
            fetched,
            files,
            loaded: Default::default(),
            busy: Default::default(),
            job: Default::default(),
            ended: Default::default(),
        }
    }

    /// Every file of every voice.
    fn all(&self) -> Vec<PathBuf> {
        let files = bunshn_speak::voices().flat_map(self.files);
        let mut all: Vec<_> = files.map(|f| self.dir.join(f.file)).collect();
        all.sort();
        all.dedup();
        all
    }

    /// Those of them that are Bunshn's to delete.
    fn ours(&self) -> Vec<PathBuf> {
        let mut all = self.all();
        if let Some(list) = &self.fetched {
            let list = std::fs::read_to_string(list).unwrap_or_default();
            all.retain(|p| list.lines().any(|l| Path::new(l) == p));
        }
        all
    }

    /// Bunshn fetched these.
    fn note(&self, files: &[(PathBuf, Fetch)]) -> std::io::Result<()> {
        let Some(list) = &self.fetched else {
            return Ok(());
        };
        let mut all = std::fs::read_to_string(list).unwrap_or_default();
        for (path, _) in files {
            all += &format!("{}\n", path.display());
        }
        std::fs::write(list, all)
    }

    fn missing(&self, voice: &str) -> Vec<(PathBuf, Fetch)> {
        let files = (self.files)(voice).into_iter();
        let mut missing: Vec<_> = files
            .map(|f| (self.dir.join(&f.file), f))
            .filter(|(path, _)| !path.exists())
            .collect();
        // The model last: a server that is killed meanwhile leaves only small files.
        missing.sort_by_key(|(_, f)| f.bytes);
        missing
    }

    pub fn state(&self, voice: &str) -> VoiceState {
        self.state_of(&lock(&self.job), voice)
    }

    fn state_of(&self, job: &Job, voice: &str) -> VoiceState {
        if let Some(r) = &job.running {
            let (got, bytes) = (r.got, r.bytes);
            return VoiceState::Downloading { got, bytes };
        }
        match self.missing(voice).iter().map(|(_, f)| f.bytes).sum() {
            0 => VoiceState::Ready,
            bytes => VoiceState::Missing {
                bytes,
                why: job.why.map(str::to_owned),
            },
        }
    }

    pub fn speak(&self, text: &str, voice: &str) -> Result<Response, ProtoError> {
        if text.chars().count() > MAX_SPEAK_CHARS {
            return Err(bad(format!(
                "the text is longer than {MAX_SPEAK_CHARS} characters"
            )));
        }
        check(voice)?;
        let _busy = lock(&self.busy);
        match self.state(voice) {
            VoiceState::Ready => {}
            VoiceState::Downloading { bytes, .. } => return Err(downloading("the voice", bytes)),
            VoiceState::Missing { .. } => {
                return Err(bad(
                    "The voice is not installed. Bunshn on the computer can download it: Settings, \
                     Voice.",
                ));
            }
        }
        let speaker = self.speaker()?;
        let pcm = speaker.speak(text, voice).map_err(|e| {
            eprintln!("speak: {e}");
            bad("The voice could not read this.")
        });
        drop(speaker);
        // Idle time counts from the end of a request.
        if let Some((_, used)) = lock(&self.loaded).as_mut() {
            *used = Instant::now();
        }
        Ok(Response::Audio {
            rate: RATE,
            pcm: pcm?,
        })
    }

    /// The loaded model, loading it first if needed. The first load starts a sweeper that drops
    /// the model once it has been idle for `IDLE`.
    fn speaker(&self) -> Result<Arc<Speaker>, ProtoError> {
        let mut g = lock(&self.loaded);
        if let Some((s, used)) = g.as_mut() {
            *used = Instant::now();
            return Ok(s.clone());
        }
        let s = Arc::new(Speaker::load(&self.dir).map_err(|e| {
            eprintln!("speak: {e}");
            bad("The voice could not be loaded. Remove it in the settings and download it again.")
        })?);
        *g = Some((s.clone(), Instant::now()));
        let loaded = self.loaded.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(30));
                let mut g = lock(&loaded);
                // A request holding a clone is still running: keep it.
                if g.as_ref()
                    .is_none_or(|(s, used)| Arc::strong_count(s) == 1 && used.elapsed() >= IDLE)
                {
                    *g = None;
                    return;
                }
            }
        });
        Ok(s)
    }

    /// Start to fetch what `voice` needs, if that does not go on already. `tell` hears how it
    /// goes on and how it ends, unless it is cancelled.
    pub fn download(
        self: &Arc<Self>,
        voice: &str,
        tell: impl Fn(VoiceState) + Send + 'static,
    ) -> VoiceState {
        let mut job = lock(&self.job);
        let files = self.missing(voice);
        if job.running.is_some() || files.is_empty() {
            return self.state_of(&job, voice);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *job = Job {
            running: Some(Running {
                cancel: cancel.clone(),
                got: 0,
                bytes: files.iter().map(|(_, f)| f.bytes).sum(),
            }),
            why: None,
        };
        let (me, voice) = (self.clone(), voice.to_owned());
        std::thread::spawn(move || {
            let tell_of = |got| {
                let mut job = lock(&me.job);
                let Some(r) = job.running.as_mut().filter(|r| r.got != got) else {
                    return;
                };
                r.got = got;
                let state = me.state_of(&job, &voice);
                drop(job);
                tell(state);
            };
            let why = me.fetch(&files, &cancel, tell_of);
            if why.is_ok()
                && let Err(e) = me.note(&files)
            {
                eprintln!("speak: {e}");
            }
            if why.is_err() {
                for (path, _) in &files {
                    let _ = std::fs::remove_file(download::part_path(path));
                    let _ = std::fs::remove_file(path);
                }
            }
            let state = {
                let mut job = lock(&me.job);
                *job = Job {
                    running: None,
                    why: why.err().flatten(),
                };
                me.state_of(&job, &voice)
            };
            me.ended.notify_all();
            if !cancel.load(Ordering::SeqCst) {
                tell(state);
            }
        });
        self.state_of(&job, "")
    }

    /// Fetch `files` one after another. The error is why it failed, or none if it was cancelled.
    fn fetch(
        &self,
        files: &[(PathBuf, Fetch)],
        cancel: &AtomicBool,
        got: impl Fn(u64),
    ) -> Result<(), Option<&'static str>> {
        let mut before = 0;
        for (path, f) in files {
            let part = download::part_path(path);
            let _ = std::fs::remove_file(&part);
            let failed = |e: Error| {
                eprintln!("speak: {}: {e}", f.file);
                Some(match e {
                    Error::Curl(_) => "This computer has no curl to download it with.",
                    Error::Corrupt(..) => "It arrived damaged.",
                    Error::Incomplete(..) => "The download broke off.",
                    _ => FULL,
                })
            };
            let mut child = download::start_url(&f.url, path, f.bytes).map_err(failed)?;
            let ended = self.watch(&mut child, cancel, || {
                got(before + std::fs::metadata(&part).map_or(0, |m| m.len()).min(f.bytes));
            });
            let code = ended.ok_or(None)?;
            if code != Some(0) {
                eprintln!("speak: {}: curl ended with {code:?}", f.file);
                return Err(Some(reason(code)));
            }
            download::finish_file(true, path, f.bytes, f.sha256).map_err(failed)?;
            before += f.bytes;
        }
        match cancel.load(Ordering::SeqCst) {
            true => Err(None),
            false => Ok(()),
        }
    }

    /// Wait for `child`; its exit code, or none when it was cancelled and ended here.
    fn watch(
        &self,
        child: &mut Child,
        cancel: &AtomicBool,
        tick: impl Fn(),
    ) -> Option<Option<i32>> {
        // It ends with this server, also when that is killed.
        #[cfg(windows)]
        let _tree = crate::job::contain_std(child, false);
        loop {
            let slice = TICK / 10;
            for _ in 0..10 {
                if cancel.load(Ordering::SeqCst) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                match child.try_wait() {
                    Ok(None) => std::thread::sleep(slice),
                    Ok(Some(status)) => return Some(status.code()),
                    Err(_) => return Some(None),
                }
            }
            tick();
        }
    }

    /// End the download, if one runs, and wait until what had arrived is deleted.
    pub fn cancel(&self) -> VoiceState {
        let mut job = lock(&self.job);
        if let Some(r) = &job.running {
            r.cancel.store(true, Ordering::SeqCst);
        }
        let running = |job: &mut Job| job.running.is_some();
        let waited = self.ended.wait_while(job, running);
        job = waited.unwrap_or_else(|e| e.into_inner());
        job.why = None;
        self.state_of(&job, bunshn_client::aloud::VOICE)
    }

    /// Delete every voice and the model, once what is being spoken is done. In a folder that is
    /// not Bunshn's own, only what it fetched.
    pub fn remove(&self) -> VoiceState {
        self.cancel();
        let _busy = lock(&self.busy);
        *lock(&self.loaded) = None;
        for path in self.ours() {
            if let Err(e) = std::fs::remove_file(&path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("speak: {e}");
            }
        }
        match &self.fetched {
            Some(list) => drop(std::fs::remove_file(list)),
            None => {
                // Only if nothing else is in them.
                let _ = std::fs::remove_dir(self.dir.join("voices"));
                let _ = std::fs::remove_dir(&self.dir);
            }
        }
        self.state(bunshn_client::aloud::VOICE)
    }
}

const FULL: &str = "The files could not be written. The disk may be full.";

/// What curl's exit code means to the user.
fn reason(code: Option<i32>) -> &'static str {
    match code {
        Some(5..=7 | 16 | 18 | 28 | 35 | 52 | 55 | 56 | 92) => "There is no connection.",
        Some(22) => "The files are not available now.",
        Some(23) => FULL,
        _ => "The download failed.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    const MODEL: &[u8] = b"abc";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    /// A server on this computer that sends `abc` for `/ok`, and half of it for `/slow`.
    fn address() -> &'static str {
        static AT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        AT.get_or_init(|| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let at = format!("http://{}", l.local_addr().unwrap());
            std::thread::spawn(move || {
                for mut s in l.incoming().flatten() {
                    std::thread::spawn(move || {
                        let mut head = [0; 2048];
                        let n = s.read(&mut head).unwrap_or(0);
                        let slow = head[..n].starts_with(b"GET /slow");
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n");
                        let _ = s.write_all(if slow { b"a" } else { MODEL });
                        if slow {
                            std::thread::sleep(Duration::from_secs(60));
                        }
                    });
                }
            });
            at
        })
    }

    fn fetches(second: &str, sha256: &'static str) -> Vec<Fetch> {
        let of = |file: &str, path: &str, sha256| Fetch {
            file: file.into(),
            url: format!("{}/{path}", address()),
            bytes: 3,
            sha256,
        };
        vec![of("voices/v.pt", "ok", ABC), of("model", second, sha256)]
    }

    fn voices(name: &str, files: fn(&str) -> Vec<Fetch>) -> Arc<Voices> {
        let dir = std::env::temp_dir().join(format!("bunshn-voice-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Arc::new(Voices::with(dir, None, files))
    }

    /// Start the download; the last state it tells.
    fn fetched(v: &Arc<Voices>) -> VoiceState {
        let (tx, rx) = std::sync::mpsc::channel();
        let now = v.download("bf_emma", move |s| tx.send(s).unwrap());
        assert_eq!(now, VoiceState::Downloading { got: 0, bytes: 6 });
        rx.iter().last().unwrap()
    }

    #[test]
    fn bad_requests_are_refused_before_any_work() {
        let v = voices("bad", |_| fetches("ok", ABC));
        let long = "a".repeat(MAX_SPEAK_CHARS + 1);
        let err = v.speak(&long, "bf_emma").unwrap_err();
        assert!(err.message.contains("longer"), "{}", err.message);
        let err = v.speak("hi", "../../etc/passwd").unwrap_err();
        assert!(err.message.contains("unknown voice"), "{}", err.message);
    }

    #[test]
    fn clients_know_the_voices() {
        use bunshn_client::aloud::{SIZE, VOICE, VOICES};
        let sorted = |mut all: Vec<&'static str>| {
            all.sort();
            all
        };
        assert_eq!(
            sorted(VOICES.into()),
            sorted(bunshn_speak::voices().collect())
        );
        assert_eq!(
            bunshn_speak::files(VOICE)
                .iter()
                .map(|f| f.bytes)
                .sum::<u64>(),
            SIZE
        );
    }

    #[test]
    fn nothing_is_fetched_without_a_yes() {
        let v = voices("yes", |_| fetches("ok", ABC));
        let err = v.speak("hi", "bf_emma").unwrap_err();
        assert!(err.message.contains("not installed"), "{}", err.message);
        let missing = VoiceState::Missing {
            bytes: 6,
            why: None,
        };
        assert_eq!(v.state("bf_emma"), missing);
        assert!(!v.dir.exists() && lock(&v.job).running.is_none());

        assert_eq!(fetched(&v), VoiceState::Ready);
        assert!(v.dir.join("model").exists());
        assert_eq!(v.remove(), missing);
        assert!(!v.dir.exists());
    }

    /// `BUNSHN_SPEAK_DIR`: what somebody else put there stays.
    #[test]
    fn remove_deletes_only_what_was_fetched() {
        let own = voices("shared", |_| fetches("ok", ABC));
        let dir = own.dir.clone();
        std::fs::create_dir_all(dir.join("voices")).unwrap();
        std::fs::write(dir.join("model"), "abc").unwrap();
        let list = dir.join("list.txt");
        let shared = || Arc::new(Voices::with(dir.clone(), Some(list.clone()), own.files));
        shared().remove();
        assert!(dir.join("model").exists(), "nothing was fetched");

        let (tx, rx) = std::sync::mpsc::channel();
        shared().download("bf_emma", move |s| tx.send(s).unwrap());
        assert_eq!(rx.iter().last(), Some(VoiceState::Ready));
        // Also after a restart.
        shared().remove();
        assert!(dir.join("model").exists() && !dir.join("voices/v.pt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cancel_leaves_no_file() {
        let v = voices("cancel", |_| fetches("slow", ABC));
        let (tx, rx) = std::sync::mpsc::channel();
        v.download("bf_emma", move |s| tx.send(s).unwrap());
        // The voice is there, and the model on its way.
        assert_eq!(
            rx.recv().unwrap(),
            VoiceState::Downloading { got: 3, bytes: 6 }
        );
        let err = v.speak("hi", "bf_emma").unwrap_err();
        assert_eq!(err.code, bunshn_protocol::ErrorCode::Downloading);
        let missing = VoiceState::Missing {
            bytes: 6,
            why: None,
        };
        assert_eq!(v.cancel(), missing);
        assert!(v.all().iter().all(|p| !p.exists()));
        assert!(!v.dir.join("model.part").exists());
        assert!(rx.recv().is_err(), "a cancelled download says no more");
    }

    #[test]
    fn a_failed_download_says_why_and_leaves_no_file() {
        let v = voices("damaged", |_| fetches("ok", "0"));
        let failed = |why: &str| VoiceState::Missing {
            bytes: 6,
            why: Some(why.into()),
        };
        assert_eq!(fetched(&v), failed("It arrived damaged."));
        assert!(v.all().iter().all(|p| !p.exists()));
        assert_eq!(v.state("bf_emma"), failed("It arrived damaged."));

        let v = voices("offline", |_| {
            let mut files = fetches("ok", ABC);
            // Nobody listens there.
            files[0].url = "http://127.0.0.1:9/voice".into();
            files
        });
        assert_eq!(fetched(&v), failed("There is no connection."));
        assert!(v.all().iter().all(|p| !p.exists()));
    }
}
