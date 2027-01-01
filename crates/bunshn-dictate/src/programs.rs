//! Sound on Linux, through the programs a system has for it: PipeWire's, else PulseAudio's, else
//! ALSA's. Linking their libraries would bring in the LGPL. They get and give plain 16-bit
//! samples through a pipe. What they print is not shown: it can be anything.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use crate::Error;
use crate::play::{Control, Stretch};

/// A program and its arguments, in which `RATE` stands for the samples a second.
type Program = (&'static str, &'static [&'static str]);

const PW: &[&str] = &[
    "--raw",
    "--format=s16",
    "--channels=1",
    "--rate=RATE",
    "--latency=50ms",
    "-",
];
const ALSA: &[&str] = &[
    "-q",
    "-t",
    "raw",
    "-f",
    "S16_LE",
    "-c",
    "1",
    "-r",
    "RATE",
    "--buffer-time=200000",
    "--period-time=50000",
];

/// The first one that works is used. PipeWire before 1.4 has no `--raw`: a pipe is always raw.
const RECORDERS: [Program; 4] = [
    ("pw-record", PW),
    ("pw-record", PW.split_at(1).1),
    ("parec", PULSE.split_at(1).1),
    ("arecord", ALSA),
];
const PLAYERS: [Program; 4] = [
    ("pw-play", PW),
    ("pw-play", PW.split_at(1).1),
    ("paplay", PULSE),
    ("aplay", ALSA),
];
const PULSE: &[&str] = &[
    "--raw",
    "--format=s16le",
    "--channels=1",
    "--rate=RATE",
    "--latency-msec=50",
];

/// A program that neither takes nor gives samples for this long hangs.
const HANGS: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 3 });
/// A program that fails sooner never worked: the next one is tried.
const WORKS: Duration = Duration::from_secs(1);
/// How far ahead of the ear the player is fed: what a pause has to say again.
const AHEAD: Duration = Duration::from_millis(300);
const LOOK: Duration = Duration::from_millis(20);

/// The programs of `list` that are in `path`.
fn found(path: &OsStr, list: &[Program]) -> Vec<(PathBuf, &'static [&'static str])> {
    let dirs: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .collect();
    let file = |name| dirs.iter().map(|d| d.join(name)).find(|p| p.is_file());
    list.iter()
        .filter_map(|(name, args)| Some((file(name)?, *args)))
        .collect()
}

fn path() -> OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

pub(crate) fn no_recorder() -> bool {
    found(&path(), &RECORDERS).is_empty()
}

pub(crate) fn no_player() -> bool {
    found(&path(), &PLAYERS).is_empty()
}

/// A running program. It ends with this.
struct Running(Child);

impl Running {
    #[allow(clippy::disallowed_methods)]
    fn start(program: &(PathBuf, &[&str]), rate: u32, input: bool) -> Option<Self> {
        let pipe = |on| if on { Stdio::piped() } else { Stdio::null() };
        let rate = rate.to_string();
        let child = Command::new(&program.0)
            .args(program.1.iter().map(|a| a.replace("RATE", &rate)))
            .stdin(pipe(input))
            .stdout(pipe(!input))
            .stderr(Stdio::null())
            .spawn();
        child.ok().map(Self)
    }

    fn ended(&mut self) -> Option<ExitStatus> {
        self.0.try_wait().ok().flatten()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Record until `stop`, or the longest recording. Whether it works is only known later:
/// `failed` then says why there is no more.
pub(crate) fn record(
    stop: &AtomicBool,
    level: &AtomicU32,
    ready: Sender<Result<(), Error>>,
    failed: impl FnOnce(&'static str),
) -> Vec<f32> {
    record_with(&path(), stop, level, ready, failed)
}

fn record_with(
    path: &OsStr,
    stop: &AtomicBool,
    level: &AtomicU32,
    ready: Sender<Result<(), Error>>,
    failed: impl FnOnce(&'static str),
) -> Vec<f32> {
    let programs = found(path, &RECORDERS);
    if programs.is_empty() {
        let _ = ready.send(Err(Error::NoRecorder));
        return Vec::new();
    }
    let _ = ready.send(Ok(()));
    let mut out = Vec::new();
    for program in &programs {
        if listen(program, stop, level, &mut out) {
            return out;
        }
        if out.len() >= crate::SAMPLE_RATE {
            failed("the microphone stopped");
            return out;
        }
        out.clear();
    }
    failed("could not record from a microphone");
    out
}

/// True when it recorded to the end.
fn listen(
    program: &(PathBuf, &[&str]),
    stop: &AtomicBool,
    level: &AtomicU32,
    out: &mut Vec<f32>,
) -> bool {
    const RATE: usize = crate::SAMPLE_RATE;
    let max = crate::mic::MAX_SECONDS * RATE;
    let Some(mut run) = Running::start(program, RATE as u32, false) else {
        return false;
    };
    let Some(mut pipe) = run.0.stdout.take() else {
        return false;
    };
    // A read cannot be given up, so it has its own thread, which ends with the program.
    let (tx, rx) = sync_channel::<Vec<u8>>(4);
    std::thread::spawn(move || {
        let mut buf = [0; 3200];
        while let Ok(n @ 1..) = pipe.read(&mut buf) {
            if tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let (began, mut last) = (Instant::now(), Instant::now());
    let mut half: Option<u8> = None;
    let mut stopped: Option<Instant> = None;
    while out.len() < max {
        if stopped.is_none() && stop.load(Ordering::Relaxed) {
            stopped = Some(Instant::now());
        }
        // The end of the last word is still on its way.
        if stopped.is_some_and(|t| t.elapsed() > Duration::from_millis(150)) {
            break;
        }
        let bytes = match rx.recv_timeout(LOOK) {
            Ok(bytes) => bytes,
            Err(RecvTimeoutError::Timeout) if last.elapsed() < HANGS => continue,
            Err(_) => return stopped.is_some(),
        };
        last = Instant::now();
        let mut peak = 0f32;
        for b in bytes {
            let Some(low) = half.take() else {
                half = Some(b);
                continue;
            };
            let v = f32::from(i16::from_le_bytes([low, b])) / 32768.;
            peak = peak.max(v.abs());
            out.push(v);
        }
        level.store(peak.to_bits(), Ordering::Relaxed);
        // Nobody speaks faster than time: this is no recording.
        if out.len() > (began.elapsed().as_secs() as usize + 5) * RATE {
            out.clear();
            return false;
        }
    }
    out.truncate(max);
    true
}

enum End {
    Heard,
    Stopped,
    Paused,
    /// Whether it had worked before.
    Failed(bool),
}

pub(crate) fn play(rate: u32, pcm: &mut Stretch, c: &Control) -> Result<(), Error> {
    play_with(&path(), rate, pcm, c)
}

fn play_with(path: &OsStr, rate: u32, pcm: &mut Stretch, c: &Control) -> Result<(), Error> {
    let programs = found(path, &PLAYERS);
    if programs.is_empty() {
        return Err(Error::NoPlayer);
    }
    let mut programs = programs.iter().peekable();
    while let Some(program) = programs.peek() {
        let from = pcm.place();
        match feed(program, rate, pcm, c) {
            End::Heard | End::Stopped => return Ok(()),
            // No program runs meanwhile.
            End::Paused => {
                c.wait();
                if c.stopped() {
                    return Ok(());
                }
            }
            End::Failed(true) => return Err(Error::Speaker("the speaker stopped".into())),
            End::Failed(false) => {
                pcm.go(from);
                programs.next();
            }
        }
    }
    Err(Error::Speaker("could not play on a speaker".into()))
}

/// Play from where `pcm` is.
fn feed(program: &(PathBuf, &[&str]), rate: u32, pcm: &mut Stretch, c: &Control) -> End {
    let bytes = |s: Vec<i16>| s.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>();
    let mut next = bytes(pcm.fill(c));
    if next.is_empty() {
        return End::Heard;
    }
    let Some(mut run) = Running::start(program, rate, true) else {
        return End::Failed(false);
    };
    let Some(mut pipe) = run.0.stdin.take() else {
        return End::Failed(false);
    };
    // Like the read above. The pipe is closed when the sender is gone.
    let (tx, rx): (_, Receiver<Vec<u8>>) = sync_channel(1);
    std::thread::spawn(move || while rx.recv().is_ok_and(|b| pipe.write_all(&b).is_ok()) {});
    let mut tx = Some(tx);
    let (began, mut last) = (Instant::now(), Instant::now());
    let mut fed = Duration::ZERO;
    loop {
        if c.stopped() {
            return End::Stopped;
        }
        let ahead = fed.saturating_sub(began.elapsed());
        if c.paused() {
            // The player took a moment to start, so a little more was not heard yet.
            let unheard = ahead + Duration::from_millis(150);
            pcm.back(unheard.as_secs_f64() * f64::from(rate), c);
            return End::Paused;
        }
        if let Some(status) = run.ended() {
            if tx.is_none() && status.success() {
                return End::Heard;
            }
            return End::Failed(began.elapsed() > WORKS);
        }
        if let Some(to) = &tx
            && ahead < AHEAD
        {
            let long = Duration::from_secs_f64(next.len() as f64 / 2. / f64::from(rate));
            match to.try_send(std::mem::take(&mut next)) {
                Ok(()) => {
                    (fed, last) = (fed + long, Instant::now());
                    next = bytes(pcm.fill(c));
                    if next.is_empty() {
                        tx = None;
                    }
                    continue;
                }
                Err(TrySendError::Full(b) | TrySendError::Disconnected(b)) => next = b,
            }
        }
        if last.elapsed() > HANGS + ahead {
            return End::Failed(false);
        }
        std::thread::sleep(LOOK);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc::channel};

    use super::*;

    /// A program that is being written cannot be started, and a process another test starts
    /// meanwhile holds it open: one test at a time.
    static ONE: Mutex<()> = Mutex::new(());

    /// A folder with programs, for `PATH`.
    struct Fakes(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);

    impl Fakes {
        fn new(name: &str, programs: &[(&str, &str)]) -> Self {
            let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
            let dir = std::env::temp_dir().join(format!("bunshn-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, script) in programs {
                let file = dir.join(name);
                let script = format!("#!/bin/sh\ncd '{}'\n{script}\n", dir.display());
                std::fs::write(&file, script).unwrap();
                std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
            }
            Self(dir, one)
        }

        /// Record for `secs`: the samples, and why it failed.
        fn record(&self, secs: f32) -> (Result<Vec<f32>, Error>, Option<&'static str>) {
            let stop = Arc::new(AtomicBool::new(false));
            let (tx, rx) = channel();
            let mut why = None;
            let s = stop.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f32(secs));
                s.store(true, Ordering::Relaxed);
            });
            let failed = |w| why = Some(w);
            let out = record_with(self.0.as_os_str(), &stop, &AtomicU32::new(0), tx, failed);
            (rx.recv().unwrap().map(|()| out), why)
        }

        fn play(&self, pcm: &[i16], c: &Control) -> Result<(), Error> {
            play_with(self.0.as_os_str(), 24_000, &mut Stretch::new(pcm.into()), c)
        }

        /// What the player `name` wrote down.
        fn heard(&self, name: &str) -> Vec<i16> {
            let bytes = std::fs::read(self.0.join(name)).unwrap_or_default();
            let pairs = bytes.as_chunks::<2>().0.iter();
            pairs.map(|b| i16::from_le_bytes(*b)).collect()
        }
    }

    impl Drop for Fakes {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Two samples of a half, then silence of its own accord.
    const SPEAKS: &str = r"printf '\000\100\000\300'; exec sleep 9";

    #[test]
    fn nothing_installed() {
        let f = Fakes::new("none", &[]);
        assert!(matches!(f.record(0.1).0, Err(Error::NoRecorder)));
        let r = f.play(&[1; 10], &Control::new(1.));
        assert!(matches!(r, Err(Error::NoPlayer)));
    }

    #[test]
    fn the_first_recorder_that_works_is_used() {
        let f = Fakes::new("rec", &[("pw-record", "exit 1"), ("arecord", SPEAKS)]);
        let (out, why) = f.record(0.5);
        assert_eq!((out.unwrap(), why), (vec![0.5, -0.5], None));
        // The one of PipeWire before 1.4.
        let old = format!("[ $1 = --raw ] && exit 1\n{SPEAKS}");
        drop(f);
        let f = Fakes::new("old", &[("pw-record", &old)]);
        assert_eq!(f.record(0.5).0.unwrap().len(), 2);
    }

    #[test]
    fn a_recorder_that_hangs_or_talks_nonsense_is_given_up() {
        let began = Instant::now();
        let hangs = ("parec", "exec sleep 60");
        let f = Fakes::new("hang", &[hangs, ("arecord", "exec cat /dev/zero")]);
        let (out, why) = f.record(20.);
        assert_eq!(out.unwrap(), []);
        assert_eq!(why, Some("could not record from a microphone"));
        assert!(began.elapsed() < Duration::from_secs(9));
    }

    #[test]
    fn what_was_said_before_the_recorder_failed_is_kept() {
        let f = Fakes::new("cut", &[("parec", "head -c 40001 /dev/zero; exit 1")]);
        let (out, why) = f.record(20.);
        assert_eq!(out.unwrap().len(), 20_000);
        assert_eq!(why, Some("the microphone stopped"));
    }

    #[test]
    fn all_is_played_once_by_the_first_player_that_works() {
        let pcm: Vec<i16> = (0..24_000).map(|i| (i % 999) as i16).collect();
        let hangs = ("pw-play", "exec sleep 60");
        let f = Fakes::new("play", &[hangs, ("paplay", "cat > heard")]);
        f.play(&pcm[..12_000], &Control::new(1.)).unwrap();
        let heard = f.heard("heard");
        assert!(heard.len() >= 12_000);
        let near = |(a, b): (&i16, &i16)| (a - b).abs() <= 1;
        assert!(pcm[..12_000].iter().zip(&heard).all(near));
    }

    #[test]
    fn a_player_that_fails_is_told() {
        let f = Fakes::new("bad", &[("aplay", "exit 1")]);
        let r = f.play(&[0; 24_000], &Control::new(1.));
        assert!(matches!(r, Err(Error::Speaker(why)) if why == "could not play on a speaker"));
    }

    #[test]
    fn no_player_runs_in_a_pause_and_little_is_heard_twice() {
        let f = Fakes::new("pause", &[("paplay", "echo x >> runs; exec cat >> heard")]);
        let c = Arc::new(Control::new(1.));
        let pcm = vec![7; 36_000];
        std::thread::scope(|s| {
            let played = s.spawn(|| f.play(&pcm, &c));
            std::thread::sleep(Duration::from_millis(500));
            c.pause(true);
            std::thread::sleep(Duration::from_millis(300));
            let before = f.heard("heard").len();
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(f.heard("heard").len(), before);
            assert!(before < 26_000, "{before}");
            c.pause(false);
            played.join().unwrap().unwrap();
        });
        assert_eq!(std::fs::read(f.0.join("runs")).unwrap(), b"x\nx\n");
        let heard = f.heard("heard").len();
        assert!((36_000..48_000).contains(&heard), "{heard}");
        // Stopped: at once, though the player hangs.
        drop(f);
        let f = Fakes::new("stop", &[("paplay", "exec sleep 60")]);
        let began = Instant::now();
        std::thread::scope(|s| {
            let played = s.spawn(|| f.play(&pcm, &c));
            std::thread::sleep(Duration::from_millis(200));
            c.stop();
            played.join().unwrap().unwrap();
        });
        assert!(began.elapsed() < Duration::from_secs(1));
    }
}
