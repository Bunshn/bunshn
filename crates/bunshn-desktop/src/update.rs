//! Updates of the installed programs (docs/RELEASING.md "Updates"): find a newer version of the
//! same line, check its signature, and swap the two programs at a start of Bunshn, before
//! anything runs. The old version stays beside the new one until that has reached its server; if
//! it does not, the old one comes back. The window's side is in `updater.rs`.
//!
//! In the folder of the programs, `.update` holds:
//! `package` and `ready` (the download and its signed list: to install at the next start),
//! `new` and `old` (the programs, while they are swapped), `swap` (which versions; there while the
//! new one is on trial, and Bunshn never opens on an unsettled one), `ok` (written by the new
//! one), `bad` (a version that did not work here), and the locks `lock` (of a swap) and `loading`
//! (of `package` and `ready`).

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use ring::{digest, signature};
use smol::io::AsyncReadExt as _;

use crate::linked_image::system_program;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const KEYS: &str = include_str!("../update-keys.txt");
const API: &str = "https://api.github.com/repos/Bunshn/bunshn";
const DOWNLOADS: &str = "https://github.com/Bunshn/bunshn/releases";

/// The new version runs with this until it has reached its server. Later versions must keep it,
/// and `--version` of both programs: the version before them relies on both.
const ON_TRIAL: &str = "--updated";
/// Wait for the Bunshn that started this one to end (its end closes our stdin).
const AFTER_QUIT: &str = "--after-quit";
/// How long a new version may take to reach its server.
const TRIAL: Duration = Duration::from_secs(120);
/// How long a server may take to end its agents and itself.
const SERVER_END: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

const SERVER: &str = if cfg!(windows) {
    "bunshn-server.exe"
} else {
    "bunshn-server"
};
const DESKTOP: &str = if cfg!(windows) {
    "bunshn-desktop.exe"
} else {
    "bunshn-desktop"
};
/// What a swap replaces. The desktop comes last: until then the old one still starts, and mends
/// a swap that was cut off. (On Windows a running program cannot be replaced in one step: if the
/// computer goes off between the two renames of the desktop, it has to be installed again.)
const PARTS: [&str; 3] = [SERVER, "licences", DESKTOP];

// ---- versions ----

/// `X.Y.Z` of the stable line, or `X.Y.Z-dev.N` of the dev line. Nothing else is a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    number: [u32; 3],
    dev: Option<u32>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        let num = |s: &str| {
            let digits = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| s.parse().ok()).flatten()
        };
        let (number, dev) = match s.split_once('-') {
            Some((n, pre)) => (n, Some(num(pre.strip_prefix("dev.")?)?)),
            None => (s, None),
        };
        let mut parts = number.split('.').map(num);
        let number = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Self { number, dev })
    }

    pub fn is_dev(self) -> bool {
        self.dev.is_some()
    }

    /// Newer, and of the same line: an install never changes its line by itself.
    pub fn follows(self, current: Self) -> bool {
        self.is_dev() == current.is_dev() && (self.number, self.dev) > (current.number, current.dev)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.number;
        write!(f, "{a}.{b}.{c}")?;
        self.dev.map_or(Ok(()), |n| write!(f, "-dev.{n}"))
    }
}

/// The version of this build, unless it is a local one or has no key to check updates with.
pub fn current() -> Option<Version> {
    keys(KEYS).next()?;
    Version::parse(CURRENT)
}

/// The newest version to go to, in GitHub's answer: one release, or a list of them.
fn newest(current: Version, answer: &[u8]) -> Result<Option<Version>> {
    let json: serde_json::Value = serde_json::from_slice(answer).context("not a release list")?;
    let list = match &json {
        serde_json::Value::Array(list) => list.as_slice(),
        one => std::slice::from_ref(one),
    };
    let tags = list.iter().filter_map(|r| r["tag_name"].as_str());
    Ok(tags
        .filter_map(|t| Version::parse(t.strip_prefix('v')?))
        .filter(|v| v.follows(current))
        .max_by_key(|v| (v.number, v.dev)))
}

// ---- what is signed ----

/// A file of a release, as its signed list names it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asset {
    sha256: String,
    size: u64,
}

fn keys(text: &str) -> impl Iterator<Item = Vec<u8>> {
    let lines = text.lines().map(str::trim);
    lines
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(unhex)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return None;
    }
    let pairs = (0..s.len()).step_by(2);
    pairs
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The download of this system.
fn package_name(v: Version) -> String {
    let end = if cfg!(windows) { "zip" } else { "tar.gz" };
    format!("{}.{end}", package_folder(v))
}

/// The one folder in it.
fn package_folder(v: Version) -> String {
    format!(
        "bunshn-{v}-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// The file `name` in the signed list of `want` (`packaging/release/sign.mjs` writes it): the
/// Ed25519 signature of all that follows its line, `bunshn VERSION`, then `SHA256 SIZE NAME`
/// lines. The version is signed too, so an old list is no answer for a new version.
fn signed_asset(list: &str, keys_text: &str, want: Version, name: &str) -> Result<Option<Asset>> {
    let (sig, body) = list.split_once('\n').context("the list is not signed")?;
    let sig = unhex(sig.trim_end()).context("the list is not signed")?;
    let good = |key: Vec<u8>| {
        signature::UnparsedPublicKey::new(&signature::ED25519, key)
            .verify(body.as_bytes(), &sig)
            .is_ok()
    };
    ensure!(
        keys(keys_text).any(good),
        "its signature is not from Bunshn"
    );
    let mut lines = body.lines();
    ensure!(
        lines.next() == Some(&format!("bunshn {want}")),
        "it is signed for another version"
    );
    for line in lines {
        let mut words = line.splitn(3, ' ');
        if let (Some(sha), Some(size), Some(n)) = (words.next(), words.next(), words.next())
            && n == name
        {
            let (sha256, size) = (sha.to_owned(), size.parse().context("bad size")?);
            return Ok(Some(Asset { sha256, size }));
        }
    }
    Ok(None)
}

fn check_file(path: &Path, want: &Asset) -> Result<()> {
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    ensure!(
        size == want.size,
        "the download has {size} of {} bytes",
        want.size
    );
    let mut sum = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0; 1 << 16];
    loop {
        match io::Read::read(&mut file, &mut buf)? {
            0 => break,
            n => sum.update(&buf[..n]),
        }
    }
    ensure!(
        hex(sum.finish().as_ref()) == want.sha256,
        "the download is damaged or changed"
    );
    Ok(())
}

// ---- the network: the system's curl, which sends nothing but the address asked for ----

/// Another place to look for releases, to try an update; what it gives must be signed all the
/// same.
fn feed() -> Option<String> {
    std::env::var("BUNSHN_UPDATE_FEED").ok()
}

fn curl(url: &str) -> Result<smol::process::Command> {
    let program = system_program("curl")?;
    let mut cmd = smol::process::Command::new(&program);
    let proto = if feed().is_some() {
        "=http,https"
    } else {
        "=https"
    };
    cmd.args(["-q", "--globoff", "--fail", "--silent", "--show-error"])
        .args(["--location", "--max-redirs", "5", "--connect-timeout", "20"])
        .args(["--proto", proto, "--proto-redir", proto])
        // A stalled transfer ends; a slow one may take its time.
        .args(["--speed-limit", "500", "--speed-time", "60"])
        .args(["--url", url])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        use smol::process::windows::CommandExt as _;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(cmd)
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn curl_failed(stderr: &[u8]) -> anyhow::Error {
    let text = String::from_utf8_lossy(stderr);
    anyhow!("{}", text.lines().last().unwrap_or("curl failed").trim())
}

/// A small text.
async fn get(url: &str) -> Result<Vec<u8>> {
    const MAX: u64 = 4 << 20;
    let mut child = curl(url)?.stdout(Stdio::piped()).spawn()?;
    let mut body = Vec::new();
    let out = child.stdout.take().context("curl")?;
    out.take(MAX + 1).read_to_end(&mut body).await?;
    ensure!(body.len() as u64 <= MAX, "the answer is too long");
    let done = child.output().await?;
    ensure!(done.status.success(), curl_failed(&done.stderr));
    Ok(body)
}

/// The newest version of this line, if this install is behind it.
pub async fn find(current: Version) -> Result<Option<Version>> {
    let api = feed().unwrap_or_else(|| API.to_owned());
    // GitHub's "latest" is never a pre-release, and `newest` would not take one either.
    let url = if current.is_dev() {
        format!("{api}/releases?per_page=100")
    } else {
        format!("{api}/releases/latest")
    };
    newest(current, &get(&url).await?)
}

/// Where a person downloads a version.
pub fn page(v: Version) -> String {
    format!("{DOWNLOADS}/tag/v{v}")
}

// ---- the folder of the programs ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Got {
    /// Downloaded: the next start installs it.
    Ready,
    /// Bunshn cannot replace itself here, so the user does.
    Tell,
}

#[derive(Debug, Clone)]
pub struct Folder {
    dir: PathBuf,
}

/// How a swap ended.
#[derive(Debug, PartialEq, Eq)]
enum Swapped {
    New,
    /// The new version did not work, and the old one is back.
    Back(String),
}

/// What a swap does to programs, so that tests can use others.
struct Programs<'a> {
    /// Its `--version` must answer: it is whole and can run on this system.
    probe: &'a dyn Fn(&Path, Version) -> Result<()>,
    start: &'a dyn Fn(&Path) -> Result<Child>,
    trial: Duration,
}

/// This program's file. Asked for first thing in `main`: after a swap, Linux names another one.
pub fn program() -> Option<&'static Path> {
    static PROGRAM: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let exe = PROGRAM.get_or_init(|| std::env::current_exe().ok());
    exe.as_deref()
}

/// Put `new` at `place`, and what was there at `aside`.
fn exchange(place: &Path, new: &Path, aside: &Path) -> io::Result<()> {
    // Unix replaces a file in one step, so there is a program at every moment.
    let linked = cfg!(unix) && place.is_file() && fs::hard_link(place, aside).is_ok();
    if !linked && place.exists() {
        rename(place, aside)?;
    }
    rename(new, place)
}

/// Write to the disk itself, before a rename relies on it: the computer may go off.
fn sync(file: &Path) -> io::Result<()> {
    fs::File::options().write(true).open(file)?.sync_all()
}

impl Folder {
    pub fn here() -> Option<Self> {
        let exe = program()?;
        let dir = exe.parent()?.to_path_buf();
        let whole = exe.file_name()? == DESKTOP && dir.join(SERVER).is_file();
        whole.then_some(Self { dir })
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.join(".update").join(name)
    }

    /// Whether Bunshn may replace its own files here: not a package manager's (the `.deb`), and
    /// not where the user may not write.
    fn own(&self) -> bool {
        let system = cfg!(unix) && self.dir.starts_with("/usr");
        !system
            && fs::create_dir_all(self.at("")).is_ok()
            && fs::write(self.at("probe"), "").is_ok()
            && fs::remove_file(self.at("probe")).is_ok()
    }

    fn lock(&self, name: &str) -> Option<fs::File> {
        let file = fs::File::create(self.at(name)).ok()?;
        file.try_lock().is_ok().then_some(file)
    }

    /// Download `v` and check it.
    pub async fn fetch(&self, v: Version) -> Result<Got> {
        let base = feed().unwrap_or_else(|| DOWNLOADS.to_owned());
        let base = format!("{base}/download/v{v}");
        let list = get(&format!("{base}/bunshn-{v}-update.txt")).await?;
        let list = String::from_utf8(list).context("the list is not text")?;
        let asset = signed_asset(&list, KEYS, v, &package_name(v))?;
        let Some(asset) = asset.filter(|_| self.own()) else {
            return Ok(Got::Tell);
        };
        let _lock = self.lock("loading");
        ensure!(_lock.is_some(), "another Bunshn is downloading it");
        self.discard();
        let part = self.at("part");
        let mut cmd = curl(&format!("{base}/{}", package_name(v)))?;
        cmd.args(["--max-filesize", &asset.size.to_string(), "--output"])
            .arg(&part)
            .stdout(Stdio::null());
        let done = cmd.output().await?;
        let kept = if done.status.success() {
            self.keep(&part, &asset, &list)
        } else {
            Err(curl_failed(&done.stderr))
        };
        if kept.is_err() {
            let _ = fs::remove_file(&part);
        }
        kept.map(|()| Got::Ready)
    }

    /// Take a download in for the next start, if it is what was signed.
    fn keep(&self, part: &Path, asset: &Asset, list: &str) -> Result<()> {
        check_file(part, asset)?;
        fs::rename(part, self.at("package"))?;
        // Last, and at once: there is a `ready` only with the whole package.
        fs::write(self.at("ready.part"), list)?;
        fs::rename(self.at("ready.part"), self.at("ready"))?;
        let _ = fs::remove_file(self.at("bad"));
        Ok(())
    }

    /// Forget the download.
    pub fn discard(&self) {
        for f in ["ready", "package", "part"] {
            let _ = fs::remove_file(self.at(f));
        }
    }

    /// The version that the next start installs, and its package.
    fn ready_with(&self, keys: &str, current: Version) -> Option<(Version, Asset)> {
        let list = fs::read_to_string(self.at("ready")).ok()?;
        let v = Version::parse(list.lines().nth(1)?.strip_prefix("bunshn ")?)?;
        let asset = signed_asset(&list, keys, v, &package_name(v)).ok()??;
        v.follows(current).then_some((v, asset))
    }

    pub fn ready(&self) -> Option<Version> {
        Some(self.ready_with(KEYS, current()?)?.0)
    }

    /// A version that did not work here, and why.
    pub fn bad(&self) -> Option<(Version, String)> {
        let text = fs::read_to_string(self.at("bad")).ok()?;
        let (v, why) = text.split_once('\n')?;
        Some((Version::parse(v)?, why.to_owned()))
    }

    fn set_bad(&self, v: Version, why: &str) {
        self.discard();
        let _ = fs::write(self.at("bad"), format!("{v}\n{why}"));
    }

    /// Put the downloaded version in the place of the old one and start it. An error changed
    /// nothing.
    fn swap(
        &self,
        data: &Path,
        keys: &str,
        from: Version,
        programs: &Programs<'_>,
    ) -> Result<Swapped> {
        let (to, asset) = self.ready_with(keys, from).context("nothing to install")?;
        let unpacked = self.at("new").join(package_folder(to));
        let sound = check_file(&self.at("package"), &asset).and_then(|()| {
            fresh_dir(&self.at("new"))?;
            unpack(&self.at("package"), &self.at("new"))?;
            for p in [SERVER, DESKTOP] {
                (programs.probe)(&unpacked.join(p), to).with_context(|| p.to_owned())?;
                sync(&unpacked.join(p))?;
            }
            Ok(())
        });
        if let Err(e) = sound {
            let why = format!("{e:#}");
            self.set_bad(to, &why);
            let _ = fs::remove_dir_all(self.at("new"));
            return Ok(Swapped::Back(why));
        }
        fresh_dir(&self.at("old"))?;
        ensure!(!server_running(data), "a server has started");
        back_up(data).context("a copy of the data")?;
        let _ = fs::remove_file(self.at("ok"));
        let whose = data.to_str().context("the name of the data folder")?;
        fs::write(self.at("swap.part"), format!("{from}\n{to}\n{whose}"))?;
        sync(&self.at("swap.part"))?;
        fs::rename(self.at("swap.part"), self.at("swap"))?;
        for p in PARTS {
            let (place, new) = (self.dir.join(p), unpacked.join(p));
            if !new.exists() {
                continue;
            }
            if let Err(e) = exchange(&place, &new, &self.at("old").join(p)) {
                self.undo(data)?;
                return Err(anyhow!(e).context(format!("replacing {p}")));
            }
        }
        let why = match (programs.start)(&self.dir.join(DESKTOP)) {
            Ok(child) => match self.watch(child, to, programs.trial) {
                Ok(()) => {
                    self.finish(data);
                    return Ok(Swapped::New);
                }
                Err(e) => format!("{e:#}"),
            },
            Err(e) => format!("{e:#}"),
        };
        self.undo(data)?;
        self.set_bad(to, &why);
        Ok(Swapped::Back(why))
    }

    /// Wait until the new version has said that it works; end it if it does not.
    fn watch(&self, mut child: Child, to: Version, trial: Duration) -> Result<()> {
        let began = Instant::now();
        loop {
            // Before the look at `ok`: it may write that and end at once.
            let ended = child.try_wait()?;
            if fs::read_to_string(self.at("ok")).is_ok_and(|v| v == to.to_string()) {
                return Ok(());
            }
            if let Some(status) = ended {
                bail!("it ended before it was ready ({status})");
            }
            if began.elapsed() > trial {
                child.kill()?;
                child.wait()?;
                bail!("it was not ready after {} seconds", trial.as_secs());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The new version works: nothing goes back any more.
    fn finish(&self, data: &Path) {
        let _ = fs::remove_file(self.at("swap"));
        let _ = fs::remove_dir_all(data.join(BACKUP));
        self.discard();
        self.sweep();
    }

    /// Remove the programs of the last swap. One that still runs stays until the next start.
    fn sweep(&self) {
        let _ = fs::remove_file(self.at("ok"));
        let _ = fs::remove_dir_all(self.at("new"));
        let _ = fs::remove_dir_all(self.at("old"));
    }

    /// Bring the old programs and data back. After one that was cut off it can run again.
    fn undo(&self, data: &Path) -> Result<()> {
        // Never under a server: it would go on with a database that is half another one.
        ensure!(wait_for_server_end(data), "a server still runs");
        let trash = self.at("new");
        fs::create_dir_all(&trash)?;
        for p in PARTS {
            let (place, old) = (self.dir.join(p), self.at("old").join(p));
            if !old.exists() {
                continue;
            }
            let mut free = (0..).map(|n| trash.join(format!("{p}.{n}")));
            let free = free.find(|f| !f.exists()).context("a name")?;
            exchange(&place, &old, &free).with_context(|| format!("bringing {p} back"))?;
        }
        put_back(data).context("bringing the data back")?;
        fs::remove_file(self.at("swap"))?;
        let _ = fs::remove_dir_all(data.join(BACKUP));
        Ok(())
    }

    /// The versions and the data folder of a swap that nobody finished: the computer went off, say.
    fn cut_off(&self) -> Option<(Version, Version, PathBuf)> {
        let text = fs::read_to_string(self.at("swap")).ok()?;
        let mut lines = text.splitn(3, '\n');
        let mut version = || Version::parse(lines.next()?);
        Some((version()?, version()?, lines.next()?.into()))
    }

    /// Settle such a swap. True when the version that runs now is not the one that stays.
    fn settle(&self, data: &Path, current: Version) -> Result<bool> {
        if !self.at("swap").exists() {
            return Ok(false);
        }
        let Some((from, to, data)) = self.cut_off() else {
            self.undo(data)?;
            return Ok(true);
        };
        // Its own data, which may not be this Bunshn's.
        let data = &data;
        let works = fs::read_to_string(self.at("ok")).is_ok_and(|v| v == to.to_string());
        // Neither of the two: the user has installed another version since.
        if works || (current != from && current != to) {
            self.finish(data);
            return Ok(false);
        }
        self.undo(data)?;
        self.set_bad(to, "the update was cut off");
        Ok(current == to)
    }
}

/// Retried for a moment: a virus scanner may hold a file that is new.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(_) if tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

fn fresh_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => fs::create_dir_all(dir),
    }
}

/// The system's `tar`; the one of Windows reads zip files too.
fn unpack(package: &Path, into: &Path) -> Result<()> {
    let mut cmd = Command::new(system_program("tar")?);
    cmd.arg("-xf").arg(package).arg("-C").arg(into);
    let done = quiet(&mut cmd).stdin(Stdio::null()).output()?;
    let why = String::from_utf8_lossy(&done.stderr);
    ensure!(done.status.success(), "unpacking: {}", why.trim());
    Ok(())
}

/// Without a console window of its own.
fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, CREATE_NO_WINDOW);
    cmd
}

fn probe(program: &Path, v: Version) -> Result<()> {
    let mut cmd = Command::new(program);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = quiet(&mut cmd).spawn()?;
    let began = Instant::now();
    while child.try_wait()?.is_none() {
        if began.elapsed() > SERVER_END {
            child.kill()?;
            child.wait()?;
            bail!("it does not answer");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let done = child.wait_with_output()?;
    let said = String::from_utf8_lossy(&done.stdout);
    ensure!(
        done.status.success() && said.split_whitespace().last() == Some(&v.to_string()),
        "it does not run on this system ({})",
        done.status
    );
    Ok(())
}

// ---- the data, as it was before the new version opened it ----

/// Only there while a new version is on trial: it would keep what the user deletes.
const BACKUP: &str = "before-update";

fn plain_files(dir: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && let Ok(name) = entry.file_name().into_string()
        {
            found.push((entry.path(), name));
        }
    }
    Ok(found)
}

/// Copy the database, the settings and the keys. No server may run.
fn back_up(data: &Path) -> io::Result<()> {
    if !data.is_dir() {
        return Ok(());
    }
    let to = data.join(BACKUP);
    fresh_dir(&to)?;
    #[cfg(unix)]
    fs::set_permissions(&to, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let copied = plain_files(data)?.into_iter().try_for_each(|(path, name)| {
        if name.contains(".log") || name.ends_with(".lock") {
            return Ok(());
        }
        let copy = to.join(name);
        fs::copy(path, &copy)?;
        sync(&copy)
    });
    if copied.is_err() {
        let _ = fs::remove_dir_all(&to);
    }
    copied
}

fn put_back(data: &Path) -> io::Result<()> {
    let from = data.join(BACKUP);
    if !from.is_dir() {
        return Ok(());
    }
    // SQLite would apply the log of the new database to the old one.
    for log in ["bunshn.db-wal", "bunshn.db-shm"] {
        match fs::remove_file(data.join(log)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    for (path, name) in plain_files(&from)? {
        fs::copy(path, data.join(name))?;
    }
    Ok(())
}

// ---- starts ----

fn given(flag: &str) -> bool {
    std::env::args().any(|a| a == flag)
}

/// This program's arguments, to start it again with them.
fn own_args() -> impl Iterator<Item = std::ffi::OsString> {
    std::env::args_os()
        .skip(1)
        .filter(|a| a != ON_TRIAL && a != AFTER_QUIT)
}

/// False if it did not end.
fn wait_for_server_end(data: &Path) -> bool {
    let began = Instant::now();
    while server_running(data) {
        if began.elapsed() > SERVER_END {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

fn server_running(data: &Path) -> bool {
    data.is_dir() && crate::net::server_running(data)
}

/// First thing in `main`: after "Restart to update", wait for the Bunshn that is quitting.
pub fn wait_for_quit(data: &Path) {
    if given(AFTER_QUIT) {
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        wait_for_server_end(data);
    }
}

/// Start this program again once this one has ended. The caller quits.
pub fn start_after_quit() -> Result<()> {
    static NEXT: std::sync::Mutex<Option<Child>> = std::sync::Mutex::new(None);
    let mut cmd = Command::new(program().context("this program's file")?);
    cmd.args(own_args())
        .arg(AFTER_QUIT)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Kept to the end of this program: its stdin closes then.
    *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some(cmd.spawn()?);
    Ok(())
}

fn start(program: &Path, on_trial: bool) -> Result<Child> {
    let mut cmd = Command::new(program);
    cmd.args(own_args()).args(on_trial.then_some(ON_TRIAL));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = cmd.spawn()?;
    // This program has no window, so Windows would open the new one's behind the others.
    #[cfg(windows)]
    // SAFETY: takes a process id only.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(child.id());
    }
    Ok(child)
}

/// Before the window opens and a server starts: install what was downloaded, or bring back what a
/// broken update replaced. True when this program should end: another version runs now, or the
/// data is not fit to be opened.
pub fn at_start(data: &Path, log: &dyn Fn(&str)) -> bool {
    let (Some(current), Some(here)) = (current(), Folder::here()) else {
        return false;
    };
    // On trial: the old version watches, and holds the lock.
    if given(ON_TRIAL) || !here.at("").is_dir() {
        return false;
    }
    // The user may start Bunshn again while an update has no window yet. Going on would open the
    // data that it copies; so wait, and start what is there then.
    let Some(_lock) = here.lock("lock") else {
        if let Ok(lock) = fs::File::create(here.at("lock")) {
            let _ = lock.lock();
        }
        return start(&here.dir.join(DESKTOP), false).is_ok();
    };
    let unsettled = |e: anyhow::Error| {
        let why = format!(
            "Bunshn could not undo an update that did not work: {e:#}.\n\nIt tries again at the \
             next start. If that does not help, install Bunshn again; your threads are kept."
        );
        log(&why);
        tell(&why);
        true
    };
    match here.settle(data, current) {
        Ok(false) => {}
        Ok(true) => {
            log("an update was cut off; the version before it is back");
            return start(&here.dir.join(DESKTOP), false).is_ok();
        }
        Err(e) => return unsettled(e),
    }
    here.sweep();
    if server_running(data) {
        return false;
    }
    let _ = fs::remove_dir_all(data.join(BACKUP));
    // Another instance may be downloading: its files are left alone.
    let Some(_loading) = here.lock("loading") else {
        return false;
    };
    let Some(to) = here.ready() else {
        here.discard();
        return false;
    };
    let programs = Programs {
        probe: &probe,
        start: &|p| start(p, true),
        trial: TRIAL,
    };
    match here.swap(data, KEYS, current, &programs) {
        Ok(Swapped::New) => {
            log(&format!("updated from {current} to {to}"));
            true
        }
        Ok(Swapped::Back(why)) => {
            log(&format!("{to} does not work here, {current} stays: {why}"));
            false
        }
        Err(e) if here.at("swap").exists() => unsettled(e),
        Err(e) => {
            log(&format!(
                "{to} could not be installed, {current} stays: {e:#}"
            ));
            false
        }
    }
}

/// There is no window yet.
fn tell(text: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // SAFETY: NUL-terminated strings, and no owner window.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(text).as_ptr(),
                wide("Bunshn").as_ptr(),
                MB_ICONERROR,
            );
        }
    }
    #[cfg(not(windows))]
    eprintln!("{text}");
}

/// This version has reached its server: the update that brought it is done.
pub fn works() {
    if !given(ON_TRIAL) {
        return;
    }
    if let Some(here) = Folder::here() {
        // The old version reads it once it is whole.
        let part = here.at("ok.part");
        let _ = fs::write(&part, CURRENT).and_then(|()| fs::rename(&part, here.at("ok")));
        #[cfg(windows)]
        name_in_apps("Bunshn", &here.dir, CURRENT);
    }
}

/// Keep the version right in Settings > Apps, if the installer put this folder there.
#[cfg(windows)]
fn name_in_apps(product: &str, dir: &Path, version: &str) -> bool {
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW,
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(&format!(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{product}"
    ));
    let mut buf = [0u16; 1024];
    let mut len = size_of_val(&buf) as u32;
    // SAFETY: NUL-terminated names, and buffers with their sizes in bytes.
    unsafe {
        let read = RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("InstallLocation").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        );
        let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
        let there = String::from_utf16_lossy(&buf[..end]);
        if read != 0 || !dir.as_os_str().eq_ignore_ascii_case(there.as_str()) {
            return false;
        }
        let version = wide(version);
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("DisplayVersion").as_ptr(),
            REG_SZ,
            version.as_ptr().cast(),
            size_of_val(version.as_slice()) as u32,
        ) == 0
    }
}

#[cfg(test)]
mod tests {
    use ring::signature::{Ed25519KeyPair, KeyPair as _};

    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn only_releases_have_a_version() {
        for good in ["0.5.0", "1.20.3", "0.5.0-dev.4"] {
            assert_eq!(v(good).to_string(), good);
        }
        for bad in [
            "0.0.0-dev", // a local build
            "0.0.0-test",
            "0.5",
            "0.5.0.1",
            "0.5.0-dev",
            "0.5.0-dev.",
            "0.5.0-dev.4.1",
            "0.5.0-rc.1",
            "0.5.0-dev.-1",
            "+0.5.0",
            "v0.5.0",
            "",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
        assert_eq!(current(), None, "a test build never updates itself");
    }

    #[test]
    fn an_install_stays_on_its_line() {
        let follows = |new: &str, old: &str| v(new).follows(v(old));
        assert!(follows("0.5.1", "0.5.0") && follows("0.10.0", "0.9.9"));
        assert!(!follows("0.5.0", "0.5.0") && !follows("0.4.9", "0.5.0"));
        // Not as text: 10 comes after 9.
        assert!(follows("0.5.0-dev.10", "0.5.0-dev.9") && !follows("0.5.0-dev.9", "0.5.0-dev.10"));
        assert!(follows("0.6.0-dev.1", "0.5.0-dev.10"));
        // Never across, in either direction, however new.
        assert!(!follows("0.6.0-dev.1", "0.5.0") && !follows("9.0.0-dev.1", "0.5.0"));
        assert!(!follows("0.5.0", "0.5.0-dev.4") && !follows("9.0.0", "0.5.0-dev.4"));
    }

    #[test]
    fn the_newest_of_the_line_is_picked() {
        let list = br#"[{"tag_name":"v0.6.0"},{"tag_name":"v0.6.0-dev.9","prerelease":false},
            {"tag_name":"v0.6.0-dev.10"},{"tag_name":"v0.7.0-rc.1"},{"tag_name":"nightly"},{},
            {"tag_name":"mobile-v9.9.9"},{"tag_name":"mobile-v9.9.9-dev.9"}]"#;
        let pick = |from: &str, answer: &[u8]| {
            let found = newest(v(from), answer).unwrap();
            found.map(|v| v.to_string())
        };
        assert_eq!(pick("0.5.0", list).as_deref(), Some("0.6.0"));
        assert_eq!(pick("0.5.0-dev.4", list).as_deref(), Some("0.6.0-dev.10"));
        assert_eq!(pick("0.6.0-dev.10", list), None);
        // A test build that GitHub calls the latest release, by a mistake there.
        assert_eq!(pick("0.5.0", br#"{"tag_name":"v0.6.0-dev.1"}"#), None);
        assert_eq!(pick("0.5.0", br#"{"tag_name":"v0.6.0"}"#).unwrap(), "0.6.0");
        assert!(newest(v("0.5.0"), b"<html>").is_err());
    }

    struct Key(Ed25519KeyPair);

    impl Key {
        fn new() -> Self {
            let random = ring::rand::SystemRandom::new();
            let der = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
            Self(Ed25519KeyPair::from_pkcs8(der.as_ref()).unwrap())
        }

        fn public(&self) -> String {
            hex(self.0.public_key().as_ref())
        }

        fn list(&self, version: &str, name: &str, data: &[u8]) -> String {
            let sha = hex(digest::digest(&digest::SHA256, data).as_ref());
            let body = format!("bunshn {version}\n{sha} {} {name}\n", data.len());
            format!("{}\n{body}", hex(self.0.sign(body.as_bytes()).as_ref()))
        }
    }

    #[test]
    fn a_list_needs_the_signature_of_a_known_key() {
        let (key, other) = (Key::new(), Key::new());
        let known = format!("# a comment\n{}\r\n{}\n", Key::new().public(), key.public());
        let list = key.list("0.6.0", "a.zip", b"data");
        let check = |list: &str, want: &str, name: &str| signed_asset(list, &known, v(want), name);
        let asset = check(&list, "0.6.0", "a.zip").unwrap().unwrap();
        assert_eq!(asset.size, 4);
        assert_eq!(check(&list, "0.6.0", "b.zip").unwrap(), None);

        assert!(check(&list, "0.6.1", "a.zip").is_err(), "an older list");
        for changed in [
            list.replace(" 4 a.zip", " 5 a.zip"),
            list.replace("a.zip", "b.zip"),
            format!("{list}{} 4 b.zip\n", "0".repeat(64)),
            other.list("0.6.0", "a.zip", b"data"),
            list.split_once('\n').unwrap().1.to_owned(),
            String::new(),
        ] {
            assert!(check(&changed, "0.6.0", "a.zip").is_err(), "{changed}");
        }
        assert!(signed_asset(&list, "# none\n", v("0.6.0"), "a.zip").is_err());
    }

    /// What `packaging/release/sign.mjs` wrote, with a key made for this test.
    #[test]
    fn reads_what_the_release_workflow_signs() {
        let key = "54bf36255e395b06db2541e002f6d804a659c7e7b6c700f09c4532733162c440";
        let sha = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let list = format!(
            "6ea0c01398c0ccba04c9217a385f19a75f6b7206214cb706209d225f54b5609e\
             272cd193a9d5d6a2b8dc932c04153d8bd4b2d43e0776261462f697568078730e\n\
             bunshn 1.2.3-dev.4\n\
             {sha} 5 bunshn-1.2.3-dev.4-linux-x86_64.tar.gz\n\
             {sha} 5 bunshn-1.2.3-dev.4-macos-aarch64.tar.gz\n\
             {sha} 5 bunshn-1.2.3-dev.4-windows-x86_64.zip\n"
        );
        let to = v("1.2.3-dev.4");
        let asset = signed_asset(&list, key, to, &package_name(to)).unwrap();
        let sha256 = sha.to_owned();
        assert_eq!(asset, Some(Asset { sha256, size: 5 }));
    }

    /// An installed 0.5.0 with some data, and 0.6.0 downloaded.
    struct Install {
        root: PathBuf,
        here: Folder,
        data: PathBuf,
        key: Key,
        package: Vec<u8>,
    }

    impl Drop for Install {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Install {
        fn new(name: &str) -> Self {
            let root = format!("bunshn-update-{name}-{}", std::process::id());
            let root = std::env::temp_dir().join(root);
            let _ = fs::remove_dir_all(&root);
            let (dir, data) = (root.join("app"), root.join("data"));
            let write = |dir: &Path, what: &str| {
                fs::create_dir_all(dir.join("licences")).unwrap();
                for p in [SERVER, DESKTOP, "licences/MIT"] {
                    fs::write(dir.join(p), what).unwrap();
                }
            };
            write(&dir, "old");
            fs::write(dir.join("mine.txt"), "mine").unwrap();
            fs::create_dir_all(data.join("threads")).unwrap();
            fs::write(data.join("bunshn.db"), "old db").unwrap();
            fs::write(data.join("bunshn.db-wal"), "old wal").unwrap();

            let to = v("0.6.0");
            write(&root.join(package_folder(to)), "new");
            let file = root.join(package_name(to));
            let packed = Command::new(system_program("tar").unwrap())
                .args(["-a", "-cf"])
                .arg(&file)
                .arg("-C")
                .arg(&root)
                .arg(package_folder(to))
                .status();
            assert!(packed.unwrap().success());
            let here = Folder { dir };
            assert!(here.own());
            let package = fs::read(file).unwrap();
            let key = Key::new();
            Self {
                root,
                here,
                data,
                key,
                package,
            }
        }

        /// Hand over `bytes` as the download.
        fn keep(&self, bytes: &[u8]) -> Result<()> {
            let to = v("0.6.0");
            let list = self.key.list("0.6.0", &package_name(to), &self.package);
            let asset = signed_asset(&list, &self.key.public(), to, &package_name(to))?.unwrap();
            let part = self.here.at("part");
            fs::write(&part, bytes)?;
            self.here.keep(&part, &asset, &list)
        }

        fn ready(&self) -> bool {
            let ready = self.here.ready_with(&self.key.public(), v("0.5.0"));
            ready.is_some()
        }

        fn swap(&self, start: &dyn Fn(&Path) -> Result<Child>) -> Result<Swapped> {
            let programs = Programs {
                probe: &|p, _| {
                    ensure!(fs::read_to_string(p)? == "new", "not the new one");
                    Ok(())
                },
                start,
                trial: Duration::from_millis(500),
            };
            let keys = self.key.public();
            self.here.swap(&self.data, &keys, v("0.5.0"), &programs)
        }

        /// The new version opens the database, as its server does.
        fn migrate(&self) {
            assert_eq!(self.programs(), "new new new");
            fs::write(self.data.join("bunshn.db"), "new db").unwrap();
            fs::write(self.data.join("bunshn.db-wal"), "new wal").unwrap();
            fs::write(self.data.join("bunshn.db-shm"), "new shm").unwrap();
        }

        fn programs(&self) -> String {
            [SERVER, "licences/MIT", DESKTOP]
                .map(|p| fs::read_to_string(self.here.dir.join(p)).unwrap())
                .join(" ")
        }

        fn is_as_before(&self) {
            assert_eq!(self.programs(), "old old old");
            let read = |f: &str| fs::read_to_string(self.data.join(f)).ok();
            assert_eq!(read("bunshn.db").as_deref(), Some("old db"));
            assert_eq!(read("bunshn.db-wal").as_deref(), Some("old wal"));
            assert_eq!(read("bunshn.db-shm"), None);
            assert!(!self.data.join(BACKUP).exists() && !self.here.at("swap").exists());
        }
    }

    fn ends_at_once() -> Result<Child> {
        let (sh, c) = if cfg!(windows) {
            ("cmd", "/c")
        } else {
            ("sh", "-c")
        };
        Ok(quiet(Command::new(sh).args([c, "exit 3"])).spawn()?)
    }

    fn hangs() -> Result<Child> {
        let mut cmd = if cfg!(windows) {
            let mut ping = Command::new("ping");
            ping.args(["-n", "60", "127.0.0.1"]);
            ping
        } else {
            let mut sleep = Command::new("sleep");
            sleep.arg("60");
            sleep
        };
        Ok(quiet(&mut cmd).stdout(Stdio::null()).spawn()?)
    }

    #[test]
    fn a_damaged_download_is_never_ready() {
        let i = Install::new("damaged");
        let mut changed = i.package.clone();
        changed[40] ^= 1;
        assert!(i.keep(&changed).is_err() && !i.ready());
        let cut = &i.package[..i.package.len() - 1];
        assert!(i.keep(cut).is_err() && !i.ready());
        assert!(i.keep(b"").is_err() && !i.ready());
        i.keep(&i.package).unwrap();
        assert!(i.ready());
        // Changed between the download and the start.
        fs::write(i.here.at("package"), &changed).unwrap();
        let end = i.swap(&|_| panic!("started a changed package"));
        assert!(matches!(end.unwrap(), Swapped::Back(_)));
        i.is_as_before();
        assert!(!i.ready());
        // And its list, by one who does not have the key.
        i.keep(&i.package).unwrap();
        let list = Key::new().list("0.6.0", &package_name(v("0.6.0")), &i.package);
        fs::write(i.here.at("ready"), list).unwrap();
        assert!(!i.ready());
    }

    #[test]
    fn a_download_is_only_for_an_older_install_of_its_line() {
        let i = Install::new("line");
        i.keep(&i.package).unwrap();
        for not_from in ["0.6.0", "0.7.0", "0.5.0-dev.4"] {
            let ready = i.here.ready_with(&i.key.public(), v(not_from));
            assert_eq!(ready, None, "{not_from}");
        }
    }

    #[test]
    fn a_version_that_works_stays() {
        let i = Install::new("works");
        i.keep(&i.package).unwrap();
        let end = i.swap(&|_| {
            i.migrate();
            fs::write(i.here.at("ok"), "0.6.0")?;
            ends_at_once()
        });
        // Also when the user has quit it since.
        assert_eq!(end.unwrap(), Swapped::New);
        assert_eq!(i.programs(), "new new new");
        let db = fs::read_to_string(i.data.join("bunshn.db")).unwrap();
        assert_eq!(db, "new db");
        assert!(i.here.dir.join("mine.txt").exists());
        assert!(!i.data.join(BACKUP).exists() && !i.here.at("old").exists() && !i.ready());
        assert!(!i.here.settle(&i.data, v("0.6.0")).unwrap());
        assert_eq!(i.programs(), "new new new");
    }

    #[test]
    fn a_version_that_does_not_start_goes_back() {
        let i = Install::new("broken");
        let starts: [&dyn Fn() -> Result<Child>; 3] =
            [&ends_at_once, &hangs, &|| bail!("Windows blocks it")];
        for start in starts {
            i.keep(&i.package).unwrap();
            assert_eq!(i.here.bad(), None);
            let end = i.swap(&|_| {
                i.migrate();
                start()
            });
            assert!(matches!(end.unwrap(), Swapped::Back(_)));
            i.is_as_before();
            // Not tried again at the next start.
            assert!(!i.ready() && i.here.bad().unwrap().0 == v("0.6.0"));
        }
    }

    /// It may hold the database of the new version open.
    #[test]
    fn nothing_goes_back_under_a_running_server() {
        let i = Install::new("server");
        i.keep(&i.package).unwrap();
        let lock = fs::File::create(i.data.join(bunshn_protocol::SERVER_LOCK)).unwrap();
        lock.lock().unwrap();
        let end = i.swap(&|_| panic!("started beside a server"));
        assert!(end.is_err() && !i.here.at("swap").exists());
        drop(lock);
        i.is_as_before();

        let held = std::cell::RefCell::new(None);
        let end = i.swap(&|_| {
            i.migrate();
            let lock = fs::File::create(i.data.join(bunshn_protocol::SERVER_LOCK))?;
            lock.lock()?;
            held.replace(Some(lock));
            ends_at_once()
        });
        assert!(end.is_err() && i.here.at("swap").exists());
        let db = || fs::read_to_string(i.data.join("bunshn.db")).unwrap();
        assert_eq!(db(), "new db");
        // The next start, when it has ended.
        held.take();
        assert!(i.here.settle(&i.data, v("0.6.0")).unwrap());
        i.is_as_before();
    }

    #[cfg(windows)]
    #[test]
    fn a_program_that_cannot_be_replaced_leaves_all_of_the_old_ones() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let i = Install::new("held");
        i.keep(&i.package).unwrap();
        // The last one to be replaced, when the others are new already.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(i.here.dir.join(DESKTOP))
            .unwrap();
        assert!(i.swap(&|_| panic!("started half an update")).is_err());
        drop(held);
        i.is_as_before();
        assert!(i.ready(), "the next start tries again");
    }

    #[test]
    fn a_swap_that_was_cut_off_is_undone() {
        let i = Install::new("cut");
        // Off after the server was replaced: the old desktop starts.
        let half = || {
            fresh_dir(&i.here.at("old")).unwrap();
            back_up(&i.data).unwrap();
            let whose = i.data.to_str().unwrap();
            fs::write(i.here.at("swap"), format!("0.5.0\n0.6.0\n{whose}")).unwrap();
            fs::rename(i.here.dir.join(SERVER), i.here.at("old").join(SERVER)).unwrap();
            fs::write(i.here.dir.join(SERVER), "new").unwrap();
        };
        half();
        assert!(!i.here.settle(&i.data, v("0.5.0")).unwrap());
        i.is_as_before();

        // Off while the new one was on trial: that starts, and hands over to the old one.
        half();
        for p in ["licences", DESKTOP] {
            fs::rename(i.here.dir.join(p), i.here.at("old").join(p)).unwrap();
        }
        fs::create_dir(i.here.dir.join("licences")).unwrap();
        fs::write(i.here.dir.join("licences/MIT"), "new").unwrap();
        fs::write(i.here.dir.join(DESKTOP), "new").unwrap();
        i.migrate();
        assert!(i.here.settle(&i.data, v("0.6.0")).unwrap());
        i.is_as_before();

        // The next start is of an instance with other data: the data of the update comes back.
        half();
        fs::write(i.data.join("bunshn.db"), "new db").unwrap();
        let other = i.root.join("other");
        fs::create_dir(&other).unwrap();
        assert!(!i.here.settle(&other, v("0.5.0")).unwrap());
        i.is_as_before();

        // Its note is unreadable: never taken for a swap that is done.
        half();
        fs::write(i.here.at("swap"), "").unwrap();
        assert!(i.here.settle(&i.data, v("0.5.0")).unwrap());
        i.is_as_before();

        // The user installed another version since: that one stays.
        half();
        assert!(!i.here.settle(&i.data, v("0.7.0")).unwrap());
        assert!(i.programs().starts_with("new") && !i.here.at("swap").exists());
    }

    #[cfg(windows)]
    #[test]
    fn settings_apps_shows_the_new_version_of_this_install_only() {
        let product = format!("BunshnTest-{}", std::process::id());
        let key = format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{product}");
        let reg = |args: &[&str]| {
            let out = Command::new("reg").args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        reg(&[
            "add",
            &key,
            "/v",
            "InstallLocation",
            "/d",
            r"C:\Some\App",
            "/f",
        ]);
        let other = name_in_apps(&product, Path::new(r"C:\Other"), "0.6.0");
        let own = name_in_apps(&product, Path::new(r"c:\some\app"), "0.6.0");
        let shown = reg(&["query", &key, "/v", "DisplayVersion"]);
        reg(&["delete", &key, "/f"]);
        assert!(!other && own && shown.contains("0.6.0"), "{shown}");
    }
}
