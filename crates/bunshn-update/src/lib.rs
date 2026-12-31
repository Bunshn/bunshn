//! Updates of the installed programs (docs/RELEASING.md "Updates"): find a newer version of the
//! same line, check its signature, and swap the two programs before anything runs. The old version
//! stays beside the new one until that has reached its server; if it does not, the old one comes
//! back. When that happens is the desktop's business (its `update.rs`).
//!
//! In the folder of the programs, `.update` holds:
//! `package` and `ready` (the download and its signed list: to install at the next start),
//! `new` and `old` (the programs, while they are swapped), `swap` (which versions; there while the
//! new one is on trial, and Bunshn never opens on an unsettled one), `ok` (written by the new
//! one), `bad` (a version that did not work here), and the locks `lock` (of a swap) and `loading`
//! (of `package` and `ready`).
//!
//! On macOS that folder is not in the app, and the whole app is swapped: `app.rs`.

#![cfg_attr(test, allow(clippy::disallowed_methods))]

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use futures_lite::io::AsyncReadExt as _;
use ring::{digest, signature};

mod app;
mod limited;
mod system;
pub use app::{Hold, alert, updater};
pub use limited::Limited;
pub use system::system_program;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
pub const KEYS: &str = include_str!("../update-keys.txt");
const API: &str = "https://api.github.com/repos/Bunshn/bunshn";
const DOWNLOADS: &str = "https://github.com/Bunshn/bunshn/releases";
/// How often the desktop looks for a new version by itself.
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How long a server may take to end its agents and itself.
pub const SERVER_END: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

pub const SERVER: &str = if cfg!(windows) {
    "bunshn-server.exe"
} else {
    "bunshn-server"
};
pub const DESKTOP: &str = if cfg!(windows) {
    "bunshn-desktop.exe"
} else {
    "bunshn-desktop"
};
/// What replaces the app on macOS, in the app.
pub const UPDATER: &str = "bunshn-updater";

/// The new version runs with this until it has reached its server. Later versions must keep it,
/// and `--version` of all programs: the version before them relies on both.
pub const ON_TRIAL: &str = "--updated";
/// macOS: this start comes from the updater, which has done what it can.
pub const TRIED: &str = "--update-tried";
/// How long a new version may take to reach its server.
pub const TRIAL: Duration = Duration::from_secs(120);

/// What the user reads when neither version is fit to be opened.
pub fn unsettled(e: &anyhow::Error) -> String {
    format!(
        "Bunshn could not undo an update that did not work: {e:#}.\n\nIt tries again at the next \
         start. If that does not help, install Bunshn again; your threads are kept."
    )
}

/// What a swap replaces. The desktop comes last: until then the old one still starts, and mends
/// a swap that was cut off. (On Windows a running program cannot be replaced in one step: if the
/// computer goes off between the two renames of the desktop, it has to be installed again.)
const PARTS: [&str; 3] = [SERVER, "licences", DESKTOP];

// ---- versions ----

pub use bunshn_protocol::{UNSENT_HERE, UNSENT_UNDONE, Version};

/// The version of this build, unless it is a local one or has no key to check updates with.
pub fn current() -> Option<Version> {
    keys(KEYS).next()?;
    Version::parse(CURRENT)
}

/// The newest version to go to, in GitHub's answer: one release, or a list of them. With
/// `need_list` only one that has the signed list of this system.
fn newest(current: Version, answer: &[u8], need_list: bool) -> Result<Option<Version>> {
    let json: serde_json::Value = serde_json::from_slice(answer).context("not a release list")?;
    let list = match &json {
        serde_json::Value::Array(list) => list.as_slice(),
        one => std::slice::from_ref(one),
    };
    let versions = list.iter().filter_map(|r| {
        let tag = r["tag_name"].as_str()?.strip_prefix('v')?;
        let has_list = || {
            let name = list_name(Version::parse(tag)?);
            r["assets"].as_array()?.iter().find(|a| a["name"] == name)
        };
        (!need_list || has_list().is_some()).then_some(tag)
    });
    Ok(current.newest(versions))
}

/// What a restart ends: "2 agents are working, 1 command is running".
pub fn at_work(agents: usize, commands: usize, terminals: usize) -> Option<String> {
    let some = |n: usize, one: &str, more: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {more}")),
    };
    let agents = some(agents, "agent is working", "agents are working");
    let commands = some(commands, "command is running", "commands are running");
    let terminals = some(terminals, "terminal is open", "terminals are open");
    let all: Vec<String> = [agents, commands, terminals]
        .into_iter()
        .flatten()
        .collect();
    (!all.is_empty()).then(|| all.join(", "))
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

/// The files for macOS come after the release, or not at all if their build failed, so they have
/// a list of their own.
const OWN_LIST: bool = cfg!(target_os = "macos");

/// The signed list that names the download of this system.
fn list_name(v: Version) -> String {
    let system = if OWN_LIST { "-macos" } else { "" };
    format!("bunshn-{v}{system}-update.txt")
}

/// The download of this system.
fn package_name(v: Version) -> String {
    let zip = cfg!(any(windows, target_os = "macos"));
    let end = if zip { "zip" } else { "tar.gz" };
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

/// The protocol that a version speaks, if its signed list says: a line `protocol N`.
pub fn signed_protocol(list: &str, keys_text: &str, want: Version) -> Result<Option<u32>> {
    // Verifies the signature and the version; no file has the empty name.
    signed_asset(list, keys_text, want, "")?;
    let mut lines = list.lines().skip(2);
    Ok(lines.find_map(|l| l.strip_prefix("protocol ")?.parse().ok()))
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

/// Where releases come from, and whose signature counts.
#[derive(Debug, Clone)]
pub struct Source {
    pub keys: String,
    /// Another place than GitHub.
    pub feed: Option<String>,
}

impl Source {
    /// GitHub and the keys built in, unless `BUNSHN_UPDATE_FEED` says another place.
    pub fn real() -> Self {
        Self {
            keys: KEYS.to_owned(),
            feed: feed(),
        }
    }

    fn get(&self, url: &str) -> impl Future<Output = Result<Vec<u8>>> {
        get(url, self.feed.is_some())
    }

    /// The newest version of this line, if this install is behind it.
    pub async fn find(&self, current: Version) -> Result<Option<Version>> {
        self.find_after(current, 0).await
    }

    /// `find`, after `limited` looks in a row that met GitHub's limit.
    async fn find_after(&self, current: Version, limited: u32) -> Result<Option<Version>> {
        let api = self.feed.clone().unwrap_or_else(|| API.to_owned());
        // GitHub's "latest" is never a pre-release, and `newest` would not take one either.
        let url = if current.is_dev() {
            format!("{api}/releases?per_page=100")
        } else {
            format!("{api}/releases/latest")
        };
        let answer = limited::get(curl(&url, self.feed.is_some())?, limited).await?;
        newest(current, &answer, OWN_LIST)
    }

    /// Where the files of `v` are.
    fn files(&self, v: Version) -> String {
        let base = self.feed.clone().unwrap_or_else(|| DOWNLOADS.to_owned());
        format!("{base}/download/v{v}")
    }

    async fn list(&self, v: Version) -> Result<String> {
        let list = self
            .get(&format!("{}/{}", self.files(v), list_name(v)))
            .await?;
        String::from_utf8(list).context("the list is not text")
    }

    /// A page of the releases with their notes, for "What's new" (`bunshn-changelog`). It asks
    /// as a look does; nothing of it is read here.
    pub async fn releases(&self, page: u32) -> Result<Vec<u8>> {
        let api = self.feed.clone().unwrap_or_else(|| API.to_owned());
        let url = format!("{api}/releases?per_page=100&page={page}");
        limited::get(curl(&url, self.feed.is_some())?, 0).await
    }

    /// The protocol of `v`, if its signed list says.
    pub async fn protocol(&self, v: Version) -> Result<Option<u32>> {
        signed_protocol(&self.list(v).await?, &self.keys, v)
    }
}

#[allow(clippy::disallowed_methods)]
fn curl(url: &str, http: bool) -> Result<async_process::Command> {
    let program = system_program("curl")?;
    let mut cmd = async_process::Command::new(&program);
    let proto = if http { "=http,https" } else { "=https" };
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
        use async_process::windows::CommandExt as _;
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

/// What `cmd` prints, a small text, and how it ended.
async fn run(mut cmd: async_process::Command) -> Result<(Vec<u8>, Result<()>)> {
    const MAX: u64 = 4 << 20;
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let mut body = Vec::new();
    let out = child.stdout.take().context("curl")?;
    out.take(MAX + 1).read_to_end(&mut body).await?;
    ensure!(body.len() as u64 <= MAX, "the answer is too long");
    let done = child.output().await?;
    let good = done.status.success();
    let end = good.then_some(()).ok_or_else(|| curl_failed(&done.stderr));
    Ok((body, end))
}

/// A small text.
async fn get(url: &str, http: bool) -> Result<Vec<u8>> {
    let (body, end) = run(curl(url, http)?).await?;
    end.map(|()| body)
}

/// The newest version of this line, if this install is behind it. `limited`: how many looks in a
/// row met GitHub's limit before this one.
pub async fn find(current: Version, limited: u32) -> Result<Option<Version>> {
    Source::real().find_after(current, limited).await
}

/// Where a person downloads a version.
pub fn page(v: Version) -> String {
    format!("{DOWNLOADS}/tag/v{v}")
}

/// What installs a version from Terminal.
pub fn install_line(v: Version) -> String {
    let branch = if v.is_dev() { "dev" } else { "main" };
    format!(
        "curl -fsSL https://raw.githubusercontent.com/Bunshn/bunshn/{branch}/scripts/install.sh \
         | sh -s -- --version {v}"
    )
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
    /// Of the programs.
    dir: PathBuf,
    /// Of the updates.
    files: PathBuf,
    /// macOS: the app that the programs are in.
    app: Option<PathBuf>,
}

/// `swap`: the versions and the data folder of an update on trial, or of one that nobody
/// finished: the computer went off, say.
struct Note {
    from: Version,
    to: Version,
    /// The two apps.
    apps: Option<(app::Id, app::Id)>,
    data: PathBuf,
}

/// How a swap ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Swapped {
    New,
    /// The new version did not work, and the old one is back.
    Back(String),
}

/// What a swap does to programs, so that tests can use others.
pub struct Programs<'a> {
    /// The signature of a new app; asked for no other.
    pub seal: &'a dyn Fn(&Path) -> Result<()>,
    /// Its `--version` must answer: it is whole and can run on this system.
    pub probe: &'a dyn Fn(&Path, Version) -> Result<()>,
    pub start: &'a dyn Fn(&Path) -> Result<Child>,
    pub trial: Duration,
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

/// A lock that ends with this. The end of the file alone may come later: a program that another
/// thread is just starting has it too, for a moment.
pub struct Lock(fs::File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Folder {
    pub fn here() -> Option<Self> {
        Self::of(DESKTOP, SERVER)
    }

    /// The same folder, asked by the server in it.
    pub fn beside_server() -> Option<Self> {
        Self::of(SERVER, DESKTOP)
    }

    fn of(own: &str, other: &str) -> Option<Self> {
        let exe = program()?;
        let dir = exe.parent()?.to_path_buf();
        let whole = exe.file_name()? == own && dir.join(other).is_file();
        whole.then(|| Self::at_dir(dir))
    }

    /// The programs in `dir`.
    pub fn at_dir(dir: PathBuf) -> Self {
        let app = cfg!(target_os = "macos").then(|| app::of_programs(&dir));
        match app.flatten() {
            Some(app) => Self::of_app(app::files(&app), app),
            None => Self {
                files: dir.join(".update"),
                dir,
                app: None,
            },
        }
    }

    fn of_app(files: PathBuf, app: PathBuf) -> Self {
        Self {
            dir: app::programs(&app),
            files,
            app: Some(app),
        }
    }

    /// Whether this is an app, which only the updater can replace.
    pub fn is_app(&self) -> bool {
        self.app.is_some()
    }

    /// Whether `v` is downloaded and newer than `current`.
    pub fn has(&self, source: &Source, current: Version, v: Version) -> bool {
        self.ready_with(&source.keys, current)
            .is_some_and(|(ready, _)| ready == v)
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.files.join(name)
    }

    /// A new version has not yet said that it works.
    pub fn on_trial(&self) -> bool {
        self.at("swap").exists()
    }

    /// The folder of the programs.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether Bunshn may replace its own files here.
    pub fn own(&self) -> bool {
        self.hold().is_none()
    }

    /// Why it may not: not a package manager's files (the `.deb`), not single files inside a macOS
    /// app, whose signature any new file breaks, and not where the user may not write.
    pub fn hold(&self) -> Option<Hold> {
        if let Some(app) = &self.app {
            if let Some(hold) = app::hold(app, &self.files) {
                return Some(hold);
            }
        } else {
            let system = cfg!(unix) && self.dir.starts_with("/usr");
            // A start through a link keeps the link's name: the check needs the real folder.
            let app = fs::canonicalize(&self.dir).map_or(true, |d| d.ends_with("Contents/MacOS"));
            if system || app {
                return Some(Hold::Cannot);
            }
        }
        let own = fs::create_dir_all(self.at("")).is_ok()
            && fs::write(self.at("probe"), "").is_ok()
            && fs::remove_file(self.at("probe")).is_ok();
        (!own).then_some(Hold::Cannot)
    }

    pub fn lock(&self, name: &str) -> Option<Lock> {
        let file = fs::File::create(self.at(name)).ok()?;
        file.try_lock().is_ok().then(|| Lock(file))
    }

    /// Download `v` and check it.
    pub async fn fetch(&self, v: Version) -> Result<Got> {
        self.fetch_from(&Source::real(), v).await
    }

    pub async fn fetch_from(&self, source: &Source, v: Version) -> Result<Got> {
        let base = source.files(v);
        let list = source.list(v).await?;
        let asset = signed_asset(&list, &source.keys, v, &package_name(v))?;
        let Some(asset) = asset.filter(|_| self.own()) else {
            return Ok(Got::Tell);
        };
        let _lock = self.lock("loading");
        ensure!(_lock.is_some(), "another Bunshn is downloading it");
        self.discard();
        let part = self.at("part");
        let url = format!("{base}/{}", package_name(v));
        let mut cmd = curl(&url, source.feed.is_some())?;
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
        // That was about the download before this one.
        self.forget_stuck();
        Ok(())
    }

    pub fn holds_a_download(&self) -> bool {
        self.at("ready").exists()
    }

    /// The window offers the download to its user ("Restart to update"): whoever made it, it is
    /// the desktop's now, until it is forgotten.
    pub fn claim(&self) {
        let _ = fs::write(self.at("claimed"), "");
    }

    pub fn claimed(&self) -> bool {
        self.at("claimed").exists()
    }

    /// The window was asked to restart and does not: `why`, for the server that waits for it.
    pub fn refuse(&self, why: &str) {
        let _ = fs::write(self.at("refused.part"), why)
            .and_then(|()| fs::rename(self.at("refused.part"), self.at("refused")));
    }

    /// Why the window did not restart, once.
    pub fn take_refusal(&self) -> Option<String> {
        let why = fs::read_to_string(self.at("refused")).ok()?;
        let _ = fs::remove_file(self.at("refused"));
        Some(why)
    }

    /// Forget the download.
    pub fn discard(&self) {
        for f in ["ready", "package", "part", "claimed"] {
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

    /// A downloaded version that a start could not install, and why. Unlike a `bad` one it stays
    /// downloaded, and the next start tries it again.
    pub fn stuck(&self) -> Option<(Version, String)> {
        let text = fs::read_to_string(self.at("stuck")).ok()?;
        let (v, why) = text.split_once('\n')?;
        Some((Version::parse(v)?, why.to_owned()))
    }

    /// macOS: why the next start does not install the download. What macOS did not allow it will
    /// not allow by itself, so only the user has it tried again.
    pub fn blocked(&self) -> Option<(Version, String)> {
        self.blocked_with(KEYS, current()?)
    }

    fn blocked_with(&self, keys: &str, current: Version) -> Option<(Version, String)> {
        let (ready, _) = self.ready_with(keys, current)?;
        self.stuck().filter(|(v, _)| self.is_app() && *v == ready)
    }

    pub fn forget_stuck(&self) {
        let _ = fs::remove_file(self.at("stuck"));
    }

    /// `swap`, keeping the reason when it could not be done, for who asked for it from elsewhere.
    pub fn install(
        &self,
        data: &Path,
        keys: &str,
        from: Version,
        programs: &Programs<'_>,
    ) -> Result<Swapped> {
        self.forget_stuck();
        let to = self.ready_with(keys, from).map(|(v, _)| v);
        let done = self.swap(data, keys, from, programs);
        // With a `swap` left the undo failed, and that is told at this computer.
        if let (Err(e), Some(to), false) = (&done, to, self.on_trial()) {
            let _ = fs::write(self.at("stuck"), format!("{to}\n{e:#}"));
        }
        done
    }

    fn set_bad(&self, v: Version, why: &str) {
        self.discard();
        let _ = fs::write(self.at("bad"), format!("{v}\n{why}"));
    }

    /// Put the downloaded version in the place of the old one and start it. An error changed
    /// nothing.
    pub fn swap(
        &self,
        data: &Path,
        keys: &str,
        from: Version,
        programs: &Programs<'_>,
    ) -> Result<Swapped> {
        let (to, asset) = self.ready_with(keys, from).context("nothing to install")?;
        let unpacked = match &self.app {
            Some(_) => self.swapped_app(),
            None => self.at("new").join(package_folder(to)),
        };
        let whole = check_file(&self.at("package"), &asset).and_then(|()| {
            fresh_dir(&self.at("new"))?;
            unpack(&self.at("package"), &self.at("new"))
        });
        // Before anything in it runs. The version is good, so this is not `bad`.
        if whole.is_ok() && self.app.is_some() && app::marked(&unpacked) {
            let _ = fs::remove_dir_all(self.at("new"));
            bail!("macOS would ask about it, so it has to be installed by hand");
        }
        let sound = whole.and_then(|()| {
            if self.app.is_some() {
                // Before anything in it runs.
                (programs.seal)(&unpacked)?;
                for p in [SERVER, DESKTOP, UPDATER] {
                    let program = app::programs(&unpacked).join(p);
                    (programs.probe)(&program, to).with_context(|| p.to_owned())?;
                }
                app::sync_all(&unpacked)?;
                return Ok(());
            }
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
        let mut apps = String::new();
        if let Some(app) = &self.app {
            let (old, new) = (app::id(app)?, app::id(&unpacked)?);
            apps = format!("{old} {new}\n");
        }
        fresh_dir(&self.at("old"))?;
        ensure!(!server_running(data), "a server has started");
        back_up(data).context("a copy of the data")?;
        let _ = fs::remove_file(self.at("ok"));
        let whose = data.to_str().context("the name of the data folder")?;
        let note = format!("{from}\n{to}\n{apps}{whose}");
        fs::write(self.at("swap.part"), note)?;
        sync(&self.at("swap.part"))?;
        fs::rename(self.at("swap.part"), self.at("swap"))?;
        if let Some(app) = &self.app
            && let Err(e) = app::exchange(app, &unpacked)
        {
            self.undo(data)?;
            return Err(anyhow!(e).context("macOS did not let it replace the app"));
        }
        for p in self.parts() {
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

    /// What is replaced one by one. An app is replaced as a whole.
    fn parts(&self) -> &'static [&'static str] {
        if self.app.is_some() { &[] } else { &PARTS }
    }

    /// Where the new app is unpacked, and the old one is while the new one is on trial.
    fn swapped_app(&self) -> PathBuf {
        self.at("new").join(app::BUNDLE)
    }

    /// Wait until the new version has said that it works; end it if it does not. Only `ok` says
    /// that it works: `child` may be macOS's `open`, whose end tells nothing.
    fn watch(&self, mut child: Child, to: Version, trial: Duration) -> Result<()> {
        let began = Instant::now();
        loop {
            // Before the look at `ok`: it may write that and end at once.
            let ended = child.try_wait()?;
            if self.says_ok(to) {
                return Ok(());
            }
            match (ended, &self.app) {
                (Some(status), None) => bail!("it ended before it was ready ({status})"),
                (Some(_), Some(app)) if app::windows(app).is_empty() => {
                    // It may have written `ok` since the look at it.
                    if self.says_ok(to) {
                        return Ok(());
                    }
                    bail!("it ended before it was ready");
                }
                _ => {}
            }
            if began.elapsed() > trial {
                if let Some(app) = &self.app {
                    app::end_windows(app)?;
                }
                child.kill()?;
                child.wait()?;
                bail!("it was not ready after {} seconds", trial.as_secs());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn says_ok(&self, to: Version) -> bool {
        fs::read_to_string(self.at("ok")).is_ok_and(|v| v == to.to_string())
    }

    /// The new version works: nothing goes back any more.
    pub fn finish(&self, data: &Path) {
        let _ = fs::remove_file(self.at("swap"));
        let _ = fs::remove_dir_all(data.join(BACKUP));
        self.discard();
        self.sweep();
    }

    /// Remove the programs of the last swap. One that still runs stays until the next start.
    pub fn sweep(&self) {
        let _ = fs::remove_file(self.at("ok"));
        let _ = fs::remove_dir_all(self.at("new"));
        let _ = fs::remove_dir_all(self.at("old"));
    }

    /// Bring the old programs and data back. After one that was cut off it can run again.
    fn undo(&self, data: &Path) -> Result<()> {
        // Never under a server: it would go on with a database that is half another one.
        ensure!(wait_for_server_end(data), "a server still runs");
        if let Some(app) = &self.app {
            ensure!(app::none_left(app), "Bunshn still runs");
        }
        // Which app is where, its number tells. If the note does not, the app stays that is there:
        // the data of before is good for both.
        if let Some(app) = &self.app
            && let Some(Note {
                apps: Some((old, new)),
                ..
            }) = self.cut_off()
            && app::id(app).ok() == Some(new)
            && app::id(&self.swapped_app()).ok() == Some(old)
        {
            app::exchange(app, &self.swapped_app()).context("bringing the app back")?;
        }
        let trash = self.at("new");
        fs::create_dir_all(&trash)?;
        for p in self.parts() {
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

    fn cut_off(&self) -> Option<Note> {
        let text = fs::read_to_string(self.at("swap")).ok()?;
        let mut lines = text.splitn(if self.app.is_some() { 4 } else { 3 }, '\n');
        let mut version = || Version::parse(lines.next()?);
        let (from, to) = (version()?, version()?);
        let apps = match &self.app {
            Some(_) => {
                let (old, new) = lines.next()?.split_once(' ')?;
                Some((old.parse().ok()?, new.parse().ok()?))
            }
            None => None,
        };
        Some(Note {
            from,
            to,
            apps,
            data: lines.next()?.into(),
        })
    }

    /// The app in its place is neither the old nor the new one, or the old one is gone: there is
    /// nothing to bring back.
    fn replaced_since(&self, note: &Note, current: Version) -> bool {
        let (Some(app), Some((old, new))) = (&self.app, note.apps) else {
            return current != note.from && current != note.to;
        };
        match app::id(app) {
            Ok(here) if here == old => false,
            Ok(here) if here == new => app::id(&self.swapped_app()).ok() != Some(old),
            _ => true,
        }
    }

    /// Settle such a swap. True when the version that runs now is not the one that stays.
    pub fn settle(&self, data: &Path, current: Version) -> Result<bool> {
        if !self.at("swap").exists() {
            return Ok(false);
        }
        let Some(note) = self.cut_off() else {
            self.undo(data)?;
            return Ok(true);
        };
        // Its own data, which may not be this Bunshn's.
        let (to, data) = (note.to, &note.data);
        // Neither of the two: the user has installed another version since.
        if self.says_ok(to) || self.replaced_since(&note, current) {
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

/// The system's `tar`; the one of Windows reads zip files too. On macOS what made the zip of the
/// app.
#[allow(clippy::disallowed_methods)]
fn unpack(package: &Path, into: &Path) -> Result<()> {
    let mut cmd;
    if cfg!(target_os = "macos") {
        cmd = Command::new(system_program("ditto")?);
        cmd.args(["-x", "-k"]).arg(package).arg(into);
    } else {
        cmd = Command::new(system_program("tar")?);
        cmd.arg("-xf").arg(package).arg("-C").arg(into);
    }
    let done = quiet(&mut cmd).stdin(Stdio::null()).output()?;
    let why = String::from_utf8_lossy(&done.stderr);
    ensure!(done.status.success(), "unpacking: {}", why.trim());
    Ok(())
}

/// Without a console window of its own.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, CREATE_NO_WINDOW);
    cmd
}

#[allow(clippy::disallowed_methods)]
pub fn probe(program: &Path, v: Version) -> Result<()> {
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
pub const BACKUP: &str = "before-update";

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

/// Copy `UNSENT_HERE` as it is now. A new version gives what is in it to its server and deletes it;
/// undone, the database of before does not have it.
fn copy_unsent(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (from.join(UNSENT_HERE), to.join(UNSENT_HERE));
    if !from.is_dir() {
        return Ok(());
    }
    fresh_dir(&to)?;
    #[cfg(unix)]
    fs::set_permissions(&to, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    for (path, name) in plain_files(&from)? {
        let copy = to.join(name);
        fs::copy(path, &copy)?;
        sync(&copy)?;
    }
    Ok(())
}

/// Copy the database, the settings, the keys and what is not sent. No server may run.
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
    let copied = copied.and_then(|()| copy_unsent(data, &to));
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
    if from.join(UNSENT_HERE).is_dir() {
        set_unsent_aside(&from, data)?;
    }
    copy_unsent(&from, data)
}

/// Keep what was typed or attached while the new version was on trial, for the user: only that
/// version is sure to read it.
fn set_unsent_aside(backup: &Path, data: &Path) -> io::Result<()> {
    let (old, now) = (backup.join(UNSENT_HERE), data.join(UNSENT_HERE));
    if !now.is_dir() {
        return Ok(());
    }
    let mut new = false;
    for (path, name) in plain_files(&now)? {
        let old = old.join(name);
        new |= !old.is_file() || fs::read(path)? != fs::read(old)?;
    }
    if !new {
        return Ok(());
    }
    let aside = bunshn_protocol::unsent_aside(data);
    // First, so that no folder is set aside without a word.
    let mut told = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join(UNSENT_UNDONE))?;
    let name = aside.file_name().unwrap_or_default().to_string_lossy();
    io::Write::write_all(&mut told, format!("{name}\n").as_bytes())?;
    rename(&now, &aside)
}

// ---- starts ----

/// False if it did not end.
pub fn wait_for_server_end(data: &Path) -> bool {
    let began = Instant::now();
    while server_running(data) {
        if began.elapsed() > SERVER_END {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

pub fn server_running(data: &Path) -> bool {
    data.is_dir() && server_holds(data)
}

/// Whether a server holds the data dir's `SERVER_LOCK`. Only a lock that is free for the
/// taking counts as "not running"; anything unexpected is treated as running.
pub fn server_holds(data_dir: &Path) -> bool {
    let path = data_dir.join(bunshn_protocol::SERVER_LOCK);
    let Ok(file) = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
    else {
        return true;
    };
    let free = file.try_lock().is_ok();
    if free {
        drop(Lock(file));
    }
    !free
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
            let found = newest(v(from), answer, false).unwrap();
            found.map(|v| v.to_string())
        };
        assert_eq!(pick("0.5.0", list).as_deref(), Some("0.6.0"));
        assert_eq!(pick("0.5.0-dev.4", list).as_deref(), Some("0.6.0-dev.10"));
        assert_eq!(pick("0.6.0-dev.10", list), None);
        // A test build that GitHub calls the latest release, by a mistake there.
        assert_eq!(pick("0.5.0", br#"{"tag_name":"v0.6.0-dev.1"}"#), None);
        assert_eq!(pick("0.5.0", br#"{"tag_name":"v0.6.0"}"#).unwrap(), "0.6.0");
        assert!(newest(v("0.5.0"), b"<html>", false).is_err());
    }

    /// The files for macOS come later than the rest, or not at all.
    #[test]
    fn a_release_without_the_files_of_this_system_is_not_new() {
        let (with, without) = (list_name(v("0.6.0-dev.2")), list_name(v("0.6.0-dev.1")));
        let list = format!(
            r#"[{{"tag_name":"v0.6.0-dev.3","assets":[{{"name":"{without}"}}]}},
            {{"tag_name":"v0.6.0-dev.2","assets":[{{"name":"x"}},{{"name":"{with}"}}]}},
            {{"tag_name":"v0.6.0-dev.4"}}]"#
        );
        let pick = |need| newest(v("0.5.0-dev.1"), list.as_bytes(), need).unwrap();
        assert_eq!(pick(true), Some(v("0.6.0-dev.2")));
        assert_eq!(pick(false), Some(v("0.6.0-dev.4")));
    }

    pub(crate) struct Key(Ed25519KeyPair);

    impl Key {
        fn new() -> Self {
            let random = ring::rand::SystemRandom::new();
            let der = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
            Self(Ed25519KeyPair::from_pkcs8(der.as_ref()).unwrap())
        }

        pub(crate) fn public(&self) -> String {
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

    #[test]
    fn a_restart_names_the_work_it_ends() {
        assert_eq!(at_work(0, 0, 0), None);
        assert_eq!(at_work(1, 0, 0).unwrap(), "1 agent is working");
        assert_eq!(at_work(0, 2, 0).unwrap(), "2 commands are running");
        assert_eq!(
            at_work(3, 1, 1).unwrap(),
            "3 agents are working, 1 command is running, 1 terminal is open"
        );
    }

    /// The released updaters' `signed_asset` is this one, unchanged: the line is nothing to it.
    #[test]
    fn a_list_names_the_protocol_without_troubling_old_installs() {
        let key = Key::new();
        let sha = "0".repeat(64);
        let body = format!("bunshn 0.6.0\nprotocol 11\n{sha} 4 a.zip\n");
        let sig = hex(key.0.sign(body.as_bytes()).as_ref());
        let list = format!("{sig}\n{body}");
        let to = v("0.6.0");
        let asset = signed_asset(&list, &key.public(), to, "a.zip").unwrap();
        assert_eq!(asset.map(|a| a.size), Some(4));
        assert_eq!(signed_protocol(&list, &key.public(), to).unwrap(), Some(11));
        let without = key.list("0.6.0", "a.zip", b"data");
        assert_eq!(signed_protocol(&without, &key.public(), to).unwrap(), None);
        assert!(signed_protocol(&list, &Key::new().public(), to).is_err());
        assert!(signed_protocol(&list, &key.public(), v("0.7.0")).is_err());
    }

    /// What `packaging/release/sign.mjs` wrote, with a key made for this test.
    #[test]
    fn reads_what_the_release_workflow_signs() {
        let key = "892a0fb06208bc95ac2955612c55238537df6a553b60e62e0bc7b7a6cd9bdea5";
        let sha = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let list = format!(
            "1407c8d5173bee33e4adaeb37ceff681b876479bcf418da0f2067208d6a28797\
             5fa1f8132d583a43533e924aa48b2b30995aca5b69a621ada5868c01595d7c04\n\
             bunshn 1.2.3-dev.4\n\
             protocol 29\n\
             {sha} 5 bunshn-1.2.3-dev.4-linux-x86_64.tar.gz\n\
             {sha} 5 bunshn-1.2.3-dev.4-macos-aarch64.zip\n\
             {sha} 5 bunshn-1.2.3-dev.4-windows-x86_64.zip\n"
        );
        let to = v("1.2.3-dev.4");
        let asset = signed_asset(&list, key, to, &package_name(to)).unwrap();
        let sha256 = sha.to_owned();
        assert_eq!(asset, Some(Asset { sha256, size: 5 }));
    }

    /// An installed 0.5.0 with some data, and 0.6.0 downloaded.
    pub(crate) struct Install {
        root: PathBuf,
        pub(crate) here: Folder,
        pub(crate) data: PathBuf,
        pub(crate) key: Key,
        pub(crate) package: Vec<u8>,
    }

    impl Drop for Install {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Install {
        /// A folder of programs, and an app where apps can be told apart.
        fn both(name: &str) -> Vec<Self> {
            let app = cfg!(unix).then(|| Self::make(&format!("{name}-app"), true));
            [Some(Self::new(name)), app].into_iter().flatten().collect()
        }

        fn new(name: &str) -> Self {
            Self::make(name, false)
        }

        #[cfg(unix)]
        pub(crate) fn app(name: &str) -> Self {
            Self::make(name, true)
        }

        fn make(name: &str, app: bool) -> Self {
            let root = format!("bunshn-update-{name}-{}", std::process::id());
            let root = std::env::temp_dir().join(root);
            let _ = fs::remove_dir_all(&root);
            let data = root.join("data");
            let place = root.join("app").join(app::BUNDLE);
            let here = if app {
                Folder::of_app(root.join("files"), place)
            } else {
                Folder::at_dir(root.join("app"))
            };
            let dir = here.dir.clone();
            let write = |dir: &Path, what: &str| {
                fs::create_dir_all(dir.join("licences")).unwrap();
                for p in [SERVER, DESKTOP, UPDATER, "licences/MIT"] {
                    fs::write(dir.join(p), what).unwrap();
                }
            };
            write(&dir, "old");
            fs::write(dir.join("mine.txt"), "mine").unwrap();
            fs::create_dir_all(data.join("threads")).unwrap();
            fs::write(data.join("bunshn.db"), "old db").unwrap();
            fs::write(data.join("bunshn.db-wal"), "old wal").unwrap();
            fs::create_dir_all(data.join(UNSENT_HERE)).unwrap();
            fs::write(data.join(UNSENT_HERE).join("list.json"), "old list").unwrap();
            fs::write(data.join(UNSENT_HERE).join("a"), "a file").unwrap();

            let to = v("0.6.0");
            let folder = if app {
                app::BUNDLE.to_owned()
            } else {
                package_folder(to)
            };
            let new = root.join("new").join(&folder);
            write(&if app { app::programs(&new) } else { new }, "new");
            let package = Self::pack(&root, &folder);
            assert!(here.own());
            let key = Key::new();
            Self {
                root,
                here,
                data,
                key,
                package,
            }
        }

        /// The download, of what is in `new`.
        fn pack(root: &Path, folder: &str) -> Vec<u8> {
            let file = root.join(package_name(v("0.6.0")));
            let packed = Command::new(system_program("tar").unwrap())
                .args(["-a", "-cf"])
                .arg(&file)
                .arg("-C")
                .arg(root.join("new"))
                .arg(folder)
                .status();
            assert!(packed.unwrap().success());
            fs::read(file).unwrap()
        }

        /// Hand over `bytes` as the download.
        pub(crate) fn keep(&self, bytes: &[u8]) -> Result<()> {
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
                seal: &sealed,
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

        fn install(&self) -> Result<Swapped> {
            let programs = Programs {
                seal: &sealed,
                probe: &|_, _| Ok(()),
                start: &|_| panic!("nothing was swapped"),
                trial: Duration::from_millis(500),
            };
            let keys = self.key.public();
            self.here.install(&self.data, &keys, v("0.5.0"), &programs)
        }

        /// The new version opens the database, as its server does.
        fn migrate(&self) {
            assert_eq!(self.programs(), "new new new");
            fs::write(self.data.join("bunshn.db"), "new db").unwrap();
            fs::write(self.data.join("bunshn.db-wal"), "new wal").unwrap();
            fs::write(self.data.join("bunshn.db-shm"), "new shm").unwrap();
            // Its server has them now, in the database that goes.
            let unsent = self.data.join(UNSENT_HERE);
            fs::remove_dir_all(&unsent).unwrap();
            fs::create_dir(&unsent).unwrap();
            fs::write(unsent.join("b"), "new").unwrap();
        }

        pub(crate) fn programs(&self) -> String {
            [SERVER, "licences/MIT", DESKTOP]
                .map(|p| fs::read_to_string(self.here.dir.join(p)).unwrap())
                .join(" ")
        }

        pub(crate) fn is_as_before(&self) {
            assert_eq!(self.programs(), "old old old");
            let read = |f: &str| fs::read_to_string(self.data.join(f)).ok();
            assert_eq!(read("bunshn.db").as_deref(), Some("old db"));
            assert_eq!(read("bunshn.db-wal").as_deref(), Some("old wal"));
            assert_eq!(read("bunshn.db-shm"), None);
            let unsent = plain_files(&self.data.join(UNSENT_HERE)).unwrap();
            let mut unsent: Vec<_> = unsent.into_iter().map(|(_, name)| name).collect();
            unsent.sort();
            assert_eq!(unsent, ["a", "list.json"]);
            assert_eq!(read("unsent-here/list.json").as_deref(), Some("old list"));
            assert!(!self.data.join(BACKUP).exists() && !self.here.at("swap").exists());
        }
    }

    fn sealed(app: &Path) -> Result<()> {
        ensure!(app::programs(app).is_dir(), "not an app");
        Ok(())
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
    fn nothing_is_written_inside_a_macos_app() {
        let app = format!("bunshn-update-bundle-{}.app", std::process::id());
        let app = std::env::temp_dir().join(app);
        let dir = app.join("Contents").join("MacOS");
        fs::create_dir_all(&dir).unwrap();
        // On a Mac it may replace the whole app.
        let own = Folder::at_dir(dir.clone()).own() && !cfg!(target_os = "macos");
        let empty = fs::read_dir(&dir).unwrap().next().is_none();
        fs::remove_dir_all(&app).unwrap();
        assert!(!own && empty);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_macos_app_is_the_app() {
        let root = format!("bunshn-update-link-{}", std::process::id());
        let root = std::env::temp_dir().join(root);
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("Bunshn.app/Contents/MacOS");
        fs::create_dir_all(&dir).unwrap();
        let link = root.join("bin");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let here = Folder::at_dir(link);
        assert_eq!(here.is_app(), cfg!(target_os = "macos"));
        let own = here.own() && !here.is_app();
        let empty = fs::read_dir(&dir).unwrap().next().is_none();
        fs::remove_dir_all(&root).unwrap();
        assert!(!own && empty);
    }

    #[test]
    fn a_damaged_download_is_never_ready() {
        for i in Install::both("damaged") {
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
        for i in Install::both("works") {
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
            assert!(i.here.is_app() || i.here.dir.join("mine.txt").exists());
            assert!(!i.data.join(BACKUP).exists() && !i.here.at("old").exists() && !i.ready());
            assert!(!i.here.settle(&i.data, v("0.6.0")).unwrap());
            assert_eq!(i.programs(), "new new new");
        }
    }

    #[test]
    fn a_version_that_does_not_start_goes_back() {
        for i in Install::both("broken") {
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
    }

    #[test]
    fn what_was_typed_on_trial_is_set_aside() {
        for i in Install::both("typed") {
            for n in 1..=2 {
                i.keep(&i.package).unwrap();
                let end = i.swap(&|_| {
                    i.migrate();
                    ends_at_once()
                });
                assert!(matches!(end.unwrap(), Swapped::Back(_)));
                i.is_as_before();
                let aside = i.data.join(format!("unsent-here-unread-{n}"));
                assert_eq!(fs::read_to_string(aside.join("b")).unwrap(), "new");
            }
            let told = || fs::read_to_string(i.data.join(UNSENT_UNDONE)).unwrap();
            assert_eq!(told(), "unsent-here-unread-1\nunsent-here-unread-2\n");

            // Nothing new in it, also when an undo that was cut off runs again: nothing to keep.
            back_up(&i.data).unwrap();
            fs::remove_file(i.data.join(UNSENT_HERE).join("a")).unwrap();
            put_back(&i.data).unwrap();
            put_back(&i.data).unwrap();
            assert!(!i.data.join("unsent-here-unread-3").exists());
            assert_eq!(told().lines().count(), 2);
            fs::remove_dir_all(i.data.join(BACKUP)).unwrap();
            i.is_as_before();
        }
    }

    /// It may hold the database of the new version open.
    #[test]
    fn nothing_goes_back_under_a_running_server() {
        for i in Install::both("server") {
            i.keep(&i.package).unwrap();
            let lock = fs::File::create(i.data.join(bunshn_protocol::SERVER_LOCK)).unwrap();
            lock.lock().unwrap();
            let end = i.swap(&|_| panic!("started beside a server"));
            assert!(end.is_err() && !i.here.at("swap").exists());
            lock.unlock().unwrap();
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

    #[test]
    fn a_download_that_cannot_be_installed_says_why_and_stays() {
        for i in Install::both("stuck") {
            i.keep(&i.package).unwrap();
            // No room for the copy of the data: a file stands where its folder goes.
            fs::write(i.data.join(BACKUP), "in the way").unwrap();
            assert!(i.install().is_err());
            let (to, why) = i.here.stuck().unwrap();
            assert_eq!(to, v("0.6.0"));
            assert!(why.starts_with("a copy of the data"), "{why}");
            // Nothing changed, and the next start tries again.
            assert!(i.ready() && i.here.bad().is_none() && !i.here.on_trial());
            // On macOS only when the user says so.
            let blocked = || i.here.blocked_with(&i.key.public(), v("0.5.0"));
            assert_eq!(blocked(), i.here.is_app().then_some((to, why)));
            // That was another version than the one that is ready.
            fs::write(i.here.at("stuck"), "0.5.9\nno room").unwrap();
            assert_eq!(blocked(), None);
            // A new download starts anew.
            i.keep(&i.package).unwrap();
            assert_eq!(i.here.stuck(), None);
        }
    }

    /// Elsewhere than on macOS a file with that name stands for a marked one.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn nothing_of_a_marked_app_runs() {
        let mut i = Install::app("marked");
        let new = i.root.join("new").join(app::BUNDLE);
        fs::write(app::programs(&new).join("licences/marked"), "").unwrap();
        i.package = Install::pack(&i.root, app::BUNDLE);
        i.keep(&i.package).unwrap();
        let programs = Programs {
            seal: &|_| panic!("looked at it"),
            probe: &|_, _| panic!("ran it"),
            start: &|_| panic!("started it"),
            trial: Duration::ZERO,
        };
        let keys = i.key.public();
        let done = i.here.install(&i.data, &keys, v("0.5.0"), &programs);
        assert!(done.is_err());
        // By hand it may work: it is told, and not called bad.
        let (to, why) = i.here.blocked_with(&keys, v("0.5.0")).unwrap();
        assert!(to == v("0.6.0") && why.contains("by hand"), "{why}");
        assert!(i.here.bad().is_none() && !i.here.at("new").exists());
        i.is_as_before();
    }

    /// An app whose update went off after the copy of the data: before the two apps changed places,
    /// or after.
    #[cfg(unix)]
    fn cut_off_app(name: &str, swapped: bool) -> Install {
        let i = Install::app(name);
        let place = i.here.app.clone().unwrap();
        fresh_dir(&i.here.at("new")).unwrap();
        fs::rename(i.root.join("new").join(app::BUNDLE), i.here.swapped_app()).unwrap();
        back_up(&i.data).unwrap();
        let (old, new) = (app::id(&place), app::id(&i.here.swapped_app()));
        let (old, new, whose) = (old.unwrap(), new.unwrap(), i.data.display());
        fs::write(
            i.here.at("swap"),
            format!("0.5.0\n0.6.0\n{old} {new}\n{whose}"),
        )
        .unwrap();
        if swapped {
            app::exchange(&place, &i.here.swapped_app()).unwrap();
            i.migrate();
        }
        i
    }

    /// The version that asks does not matter: the updater may be of either.
    #[cfg(unix)]
    #[test]
    fn an_update_of_an_app_that_was_cut_off_is_undone() {
        for (swapped, asks) in [(false, "0.5.0"), (true, "0.5.0"), (true, "0.6.0")] {
            let i = cut_off_app("cut-app", swapped);
            i.here.settle(&i.data, v(asks)).unwrap();
            i.is_as_before();
            assert_eq!(i.here.bad().unwrap().0, v("0.6.0"));
        }
        // Off in the middle of the way back: the old app is there, and the data not yet.
        let i = cut_off_app("cut-back", true);
        app::exchange(i.here.app.as_ref().unwrap(), &i.here.swapped_app()).unwrap();
        i.here.settle(&i.data, v("0.5.0")).unwrap();
        i.is_as_before();
    }

    #[cfg(unix)]
    #[test]
    fn an_app_that_is_not_of_the_update_stays() {
        let db = |i: &Install| fs::read_to_string(i.data.join("bunshn.db")).unwrap();
        // It had said that it works.
        let i = cut_off_app("cut-ok", true);
        fs::write(i.here.at("ok"), "0.6.0").unwrap();
        i.here.settle(&i.data, v("0.6.0")).unwrap();
        assert_eq!(
            (i.programs().as_str(), db(&i).as_str()),
            ("new new new", "new db")
        );

        // The user has put another one there since.
        let i = cut_off_app("cut-other", true);
        let place = i.here.app.clone().unwrap();
        fs::rename(&place, i.root.join("trash")).unwrap();
        fs::create_dir_all(app::programs(&place).join("licences")).unwrap();
        for p in [SERVER, DESKTOP, "licences/MIT"] {
            fs::write(i.here.dir.join(p), "other").unwrap();
        }
        i.here.settle(&i.data, v("0.5.0")).unwrap();
        assert_eq!(
            (i.programs().as_str(), db(&i).as_str()),
            ("other other other", "new db")
        );
        assert!(!i.here.on_trial());

        // The old one is gone, so there is nothing to go back to.
        let i = cut_off_app("cut-lost", true);
        fs::remove_dir_all(i.here.swapped_app()).unwrap();
        i.here.settle(&i.data, v("0.6.0")).unwrap();
        assert_eq!(
            (i.programs().as_str(), db(&i).as_str()),
            ("new new new", "new db")
        );

        // The note does not say which is which: the app stays, with data that either can open.
        let i = cut_off_app("cut-note", true);
        fs::write(i.here.at("swap"), "").unwrap();
        i.here.settle(&i.data, v("0.6.0")).unwrap();
        assert_eq!(
            (i.programs().as_str(), db(&i).as_str()),
            ("new new new", "old db")
        );
        assert!(!i.here.on_trial());
    }

    /// Whatever its signature and the list say, an app that macOS would refuse is not installed.
    #[cfg(unix)]
    #[test]
    fn an_app_with_a_broken_seal_is_not_started() {
        let i = Install::app("seal");
        i.keep(&i.package).unwrap();
        let programs = Programs {
            seal: &|_| bail!("a sealed resource is missing"),
            probe: &|_, _| panic!("ran it"),
            start: &|_| panic!("started it"),
            trial: Duration::ZERO,
        };
        let done = i.here.swap(&i.data, &i.key.public(), v("0.5.0"), &programs);
        assert_eq!(
            done.unwrap(),
            Swapped::Back("a sealed resource is missing".into())
        );
        i.is_as_before();
    }
}
