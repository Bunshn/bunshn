//! HTML on Linux, with the browser the system has: there is no webview whose licence we could
//! link. For the picture in the chat, Bunshn starts a Chrome, Chromium, Edge or Brave without a
//! window, takes one picture and ends it: nothing runs in between. "Open in browser" hands the
//! page to the default browser, which can be any.
//!
//! The page is untrusted (agent output). For the picture the rules are those of `html.rs`: the
//! CSP, scripts off, no way to the network, a profile of its own that goes with the browser. The
//! browser keeps its sandbox: one that cannot have it does not start, and the source is shown.
//! We talk to it through its debugging pipe, which no other program can reach.

use std::ffi::OsStr;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

use crate::html::{
    Base, CSP_SCRIPTS, MAX_HEIGHT, NO_WEBRTC, Reply, Snapshot, TIMEOUT, document,
    truncate_for_webview,
};

/// What a browser that can draw is called.
const NAMES: [&str; 8] = [
    "google-chrome-stable",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "microsoft-edge-stable",
    "microsoft-edge",
    "brave-browser",
    "brave",
];

/// No window, nothing of the user's (keyring, extensions, account), nothing a browser does by
/// itself, and no network. The CSP blocks fetches, but not a page's hints to connect to a host or
/// a page that sends the browser on: all traffic goes to a proxy that is not there and no name
/// resolves, as on Windows (`html.rs`).
const ARGS: [&str; 18] = [
    "--headless=new",
    "--remote-debugging-pipe",
    "--incognito",
    "--no-first-run",
    "--no-default-browser-check",
    "--password-store=basic",
    "--blink-settings=scriptEnabled=false",
    "--disable-extensions",
    "--disable-sync",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-breakpad",
    "--disable-gpu",
    "--hide-scrollbars",
    "--mute-audio",
    "--proxy-server=127.0.0.1:9",
    "--proxy-bypass-list=<-loopback>",
    "--host-resolver-rules=MAP * ~NOTFOUND",
];

/// The longest answer read: a picture of the tallest page is far below it.
const LONGEST: u64 = 128 << 20;
/// Pictures are taken at twice the size, for sharp text, up to this many CSS px².
const SHARP: f32 = 4e6;

struct Job {
    html: String,
    width: f32,
    reply: Reply,
}

/// Draws one page after the other.
static QUEUE: LazyLock<mpsc::Sender<Job>> = LazyLock::new(|| {
    let (tx, jobs) = mpsc::channel::<Job>();
    // Without the thread `jobs` is dropped, and `request` says so.
    let _ = std::thread::Builder::new()
        .name("bunshn-html".into())
        .spawn(move || {
            for job in jobs {
                let path = std::env::var_os("PATH").unwrap_or_default();
                let drawn = match installed(&path, Path::new(SNAPS)) {
                    Some(browser) => draw(&browser, &job.html, job.width, TIMEOUT),
                    None => Err("this needs Chrome, Chromium, Edge or Brave".into()),
                };
                let _ = job.reply.try_send(drawn);
            }
        });
    tx
});

/// Queues a picture of `html` laid out `width` CSS px wide; the result goes to `reply`.
pub fn request(html: String, width: f32, reply: Reply) {
    if let Err(e) = QUEUE.send(Job { html, width, reply }) {
        let _ = (e.0.reply).try_send(Err("could not start the drawing thread".into()));
    }
}

/// Where snaps have their programs. Looked at even if it is not in the path: Ubuntu's
/// /usr/bin/chromium-browser is a script that starts the snap, and does not look like one.
const SNAPS: &str = "/snap/bin";

fn installed(path: &OsStr, snaps: &Path) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .chain([snaps.to_owned()])
        .collect();
    let file = |name| dirs.iter().map(|d| d.join(name)).find(|p| p.is_file());
    NAMES.into_iter().find_map(file)
}

/// Where the snap `name` can read and write. It sees neither /tmp nor hidden folders.
fn snap_dir(name: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(format!("snap/{name}/common"));
    dir.is_dir().then_some(dir)
}

/// Deletes the profiles of a Bunshn that ended while it drew.
pub fn clear_old() {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let snaps = home.and_then(|home| std::fs::read_dir(home.join("snap")).ok());
    let snaps = snaps.into_iter().flatten().flatten();
    for dir in snaps.map(|snap| snap.path().join("common")) {
        clear_old_in(&dir);
    }
    clear_old_in(&std::env::temp_dir());
}

fn clear_old_in(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let pid = (name.to_str())
            .and_then(|name| name.strip_prefix(PROFILE)?.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok());
        // Another Bunshn may be drawing.
        if pid.is_some_and(|pid| !Path::new("/proc").join(pid.to_string()).exists()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// What a profile's folder is called, before the process id and the time.
const PROFILE: &str = "bunshn-page-";

/// A folder only we can read, deleted with this.
struct Profile(PathBuf);

impl Profile {
    fn new(browser: &Path) -> std::io::Result<Self> {
        let snap = std::fs::canonicalize(browser).is_ok_and(|p| p.ends_with("snap"));
        let name = browser.file_name().and_then(OsStr::to_str);
        let parent = name.filter(|_| snap).and_then(snap_dir);
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let dir = parent.unwrap_or_else(std::env::temp_dir).join(format!(
            "{PROFILE}{}-{}",
            std::process::id(),
            now.unwrap_or_default().as_nanos()
        ));
        // Fails if somebody made it before us.
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // The browser's other processes end just after it, and may still write.
        for _ in 0..20 {
            match std::fs::remove_dir_all(&self.0) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => return,
            }
        }
    }
}

/// A running browser. It ends with this, and its profile after it.
struct Browser {
    child: Child,
    /// To the thread that writes: a browser that hangs does not read.
    calls: mpsc::Sender<Vec<u8>>,
    answers: mpsc::Receiver<Value>,
    /// The page's session, once there is one.
    session: Option<String>,
    /// The pages that have loaded.
    loaded: Vec<Value>,
    count: u64,
    end: Instant,
    _profile: Profile,
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const ODD: &str = "the browser gave an answer Bunshn does not understand";

impl Browser {
    #[allow(clippy::disallowed_methods)]
    fn start(program: &Path, time: Duration) -> Result<Self, String> {
        let profile = Profile::new(program).map_err(|e| e.to_string())?;
        let mut data = std::ffi::OsString::from("--user-data-dir=");
        data.push(&profile.0);
        // The pipe is descriptors 3 and 4, which only a shell can set without unsafe code.
        let mut child = Command::new("/bin/sh")
            .args(["-c", r#"exec "$@" 3<&0 4>&1 </dev/null >/dev/null"#, "sh"])
            .arg(program)
            .args(ARGS)
            .arg(data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let (mut stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let (calls, to_write) = mpsc::channel::<Vec<u8>>();
        let (read, answers) = mpsc::channel();
        // Both end with the pipe.
        std::thread::spawn(move || {
            while let (Some(stdin), Ok(call)) = (&mut stdin, to_write.recv()) {
                if stdin.write_all(&call).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || -> Option<()> {
            let mut stdout = BufReader::new(stdout?);
            loop {
                let mut answer = Vec::new();
                let mut one = (&mut stdout).take(LONGEST);
                one.read_until(0, &mut answer).ok()?;
                if answer.pop()? != 0 {
                    return None;
                }
                let answer = serde_json::from_slice(&answer).unwrap_or(Value::Null);
                read.send(answer).ok()?;
            }
        });
        Ok(Self {
            child,
            calls,
            answers,
            session: None,
            loaded: Vec::new(),
            count: 0,
            end: Instant::now() + time,
            _profile: profile,
        })
    }

    /// The next answer. News of a loaded page is kept in `loaded`.
    fn next(&mut self) -> Result<Value, String> {
        let left = self.end.saturating_duration_since(Instant::now());
        let answer = self.answers.recv_timeout(left).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => "the browser took too long",
            mpsc::RecvTimeoutError::Disconnected => "the browser ended",
        })?;
        if !answer.is_object() {
            return Err(ODD.into());
        }
        if answer["method"] == "Page.lifecycleEvent" && answer["params"]["name"] == "load" {
            self.loaded.push(answer["params"]["loaderId"].clone());
        }
        Ok(answer)
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.count += 1;
        let mut call = json!({"id": self.count, "method": method, "params": params});
        if let Some(session) = &self.session {
            call["sessionId"] = json!(session);
        }
        let mut call = call.to_string().into_bytes();
        call.push(0);
        let _ = self.calls.send(call);
        loop {
            let mut answer = self.next()?;
            if answer["id"] == self.count {
                return match answer["result"].take() {
                    Value::Null => Err("the browser refused to draw it".into()),
                    result => Ok(result),
                };
            }
        }
    }

    fn picture(&mut self, html: &str, width: f32) -> Result<Snapshot, String> {
        let size = |height: f32, scale: u32| json!({"width": width, "height": height, "deviceScaleFactor": scale, "mobile": false});
        let text = |value: &Value| value.as_str().map(str::to_owned).ok_or(ODD);

        let tab = self.call("Target.createTarget", json!({"url": "about:blank"}))?;
        let tab = json!({"targetId": tab["targetId"], "flatten": true});
        let session = self.call("Target.attachToTarget", tab)?;
        self.session = Some(text(&session["sessionId"])?);

        self.call(
            "Emulation.setScriptExecutionDisabled",
            json!({"value": true}),
        )?;
        self.call("Emulation.setDeviceMetricsOverride", size(200., 1))?;
        self.call("Page.enable", json!({}))?;
        self.call("Page.setLifecycleEventsEnabled", json!({"enabled": true}))?;
        let html = BASE64_STANDARD.encode(truncate_for_webview(html));
        let url = format!("data:text/html;charset=utf-8;base64,{html}");
        let page = self.call("Page.navigate", json!({"url": url}))?;
        text(&page["loaderId"])?;
        while !self.loaded.contains(&page["loaderId"]) {
            self.next()?;
        }

        // As on Windows: the height of the page's root, not of the view.
        let nodes = self.call("DOM.getDocument", json!({"depth": 1}))?;
        let nodes = nodes["root"]["children"].as_array().ok_or(ODD)?;
        let root = nodes.iter().find(|n| n["nodeName"] == "HTML").ok_or(ODD)?;
        let shape = self.call("DOM.getBoxModel", json!({"nodeId": root["nodeId"]}))?;
        // Four corners from the top left, clockwise: the sixth number is a lower one's y.
        let bottom = shape["model"]["border"][5].as_f64().ok_or(ODD)?;
        let height = (bottom.ceil() as f32).clamp(16., MAX_HEIGHT);

        let scale = if width * height > SHARP { 1 } else { 2 };
        self.call("Emulation.setDeviceMetricsOverride", size(height, scale))?;
        let shot = self.call("Page.captureScreenshot", json!({"format": "png"}))?;
        let png = BASE64_STANDARD.decode(text(&shot["data"])?);
        Ok(Snapshot {
            png: png.map_err(|_| ODD)?,
            w: width,
            h: height,
        })
    }
}

fn draw(browser: &Path, html: &str, width: f32, time: Duration) -> Result<Snapshot, String> {
    Browser::start(browser, time)?.picture(html, width)
}

/// Runs after `NO_WEBRTC` and takes every frame out of the page before scripts run in it: one with
/// a page of its own (`srcdoc`) would have WebRTC again, and neither Chrome nor Firefox obeys the
/// CSP's `webrtc 'block'`. Other frames could not load anything. A frame in a shadow root would be
/// out of its sight, so there are none: `page` renames the attribute that declares one, and what
/// makes one from a script is gone. It keeps the function it needs, for the page may replace it.
const NO_INNER: &str = r"(() => {
  for (const [of, names] of [[Element, ['attachShadow', 'setHTMLUnsafe']],
    [ShadowRoot, ['setHTMLUnsafe']], [Document, ['write', 'writeln']]])
    for (const name of names) delete of.prototype[name];
  delete Document.parseHTMLUnsafe;
  const remove = Function.prototype.call.bind(Element.prototype.remove);
  const frames = document.getElementsByTagNameNS('http://www.w3.org/1999/xhtml', 'iframe');
  new MutationObserver(() => { while (frames[0]) remove(frames[0]); })
    .observe(document, { childList: true, subtree: true });
})()";

/// The page for "Open in browser". Scripts run, in a frame that has nothing of the browser's: no
/// storage, no other windows, no forms. The CSP of the outer page holds for the frame too, and
/// keeps it from going to another address, which a page of its own could always do. What is left:
/// a browser may look up and connect to a host the page names before it refuses to go there. No
/// request is sent, but the host sees the address of this computer, and a script can put data in
/// the name that is looked up.
fn page(src: &str, base: &Base) -> String {
    let mut src = src.to_owned();
    let lower = src.to_ascii_lowercase();
    for (at, declared) in lower.match_indices("shadowrootmode") {
        src.replace_range(at..at + declared.len(), "data-shadow-md");
    }
    let inner = document(&src, base, true)
        .replacen(
            "</head>",
            &format!("<script>{NO_WEBRTC};{NO_INNER}</script></head>"),
            1,
        )
        .replace('&', "&amp;")
        .replace('"', "&quot;");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta \
         http-equiv=\"Content-Security-Policy\" content=\"{CSP_SCRIPTS}\">\
         <meta http-equiv=\"x-dns-prefetch-control\" content=\"off\"><title>Preview</title>\
         <style>html,body{{margin:0;height:100%}}iframe{{display:block;border:0;width:100%;\
         height:100%}}</style></head><body><iframe sandbox=\"allow-scripts\" srcdoc=\"{inner}\">\
         </iframe></body></html>"
    )
}

/// What `command` prints. It is ended after `time`.
fn printed(command: &mut Command, time: Duration) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(std::io::read_to_string(stdout?).ok()?).ok());
    let text = rx.recv_timeout(time).ok();
    let _ = child.kill();
    let _ = child.wait();
    text
}

/// Writes `src` as a page and says where, for the default browser to open. There is one such
/// file: the last page opened.
#[allow(clippy::disallowed_methods)]
pub fn save_page(src: &str, base: &Base, data_dir: &Path) -> std::io::Result<url::Url> {
    // Ubuntu's own Firefox and Chromium are snaps: their desktop files are "firefox_firefox".
    let default = printed(
        Command::new("xdg-settings").args(["get", "default-web-browser"]),
        Duration::from_secs(2),
    );
    let snap = default.and_then(|d| snap_dir(d.split_once('_')?.0));
    let file = snap
        .unwrap_or_else(|| data_dir.to_owned())
        .join("bunshn-preview.html");
    let _ = std::fs::remove_file(&file);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)?
        .write_all(page(src, base).as_bytes())?;
    url::Url::from_file_path(&file).map_err(|()| std::io::ErrorKind::InvalidFilename.into())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn base() -> Base {
        Base {
            dark: false,
            fg: "#000".into(),
            bg: "#fff".into(),
            link: "#00f".into(),
            border: "#ccc".into(),
        }
    }

    /// A program called chromium in a folder of its own. It writes its process id and arguments
    /// beside itself, then does `then`, where `say` answers and `$line` is the last call.
    fn fake(name: &str, then: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bunshn-fake-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("chromium");
        let script = format!(
            "#!/bin/bash\necho $$ > \"$0.pid\"; printf '%s\\n' \"$@\" > \"$0.args\"\n\
             say() {{ printf '%s\\0' \"$1\" >&4; }}\n{then}\n"
        );
        let text = dir.join("script");
        std::fs::write(&text, script).unwrap();
        // Written by another process: one that a test beside this one starts meanwhile would have
        // our open file too, and what is open for writing does not start ("Text file busy").
        let copied = Command::new("cp").args([&text, &file]).status().unwrap();
        assert!(copied.success());
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o700)).unwrap();
        file
    }

    /// Answers as Chrome does. The picture is the four bytes "png!".
    const WORKS: &str = r#"while IFS= read -r -d '' line <&3; do
        printf '%s\n' "$line" >> "$0.calls"
        [[ $line =~ \"id\":([0-9]+) ]] && id=${BASH_REMATCH[1]}
        case $line in
            *createTarget*) r='{"targetId":"T"}';;
            *attachToTarget*) r='{"sessionId":"S"}';;
            *Page.navigate*)
                say '{"method":"Page.lifecycleEvent","params":{"name":"load","loaderId":"blank"}}'
                r='{"loaderId":"L"}';;
            *getDocument*) r='{"root":{"children":[{"nodeName":"html"},{"nodeName":"HTML","nodeId":7}]}}';;
            *getBoxModel*) r='{"model":{"border":[0,0,400,0,400,320.4,0,320.4]}}';;
            *captureScreenshot*) r='{"data":"cG5nIQ=="}';;
            *) r='{}';;
        esac
        say "{\"id\":$id,\"result\":$r}"
        case $line in *Page.navigate*)
            say '{"method":"Page.lifecycleEvent","params":{"name":"load","loaderId":"L"}}';;
        esac
    done"#;

    fn read(file: &Path, what: &str) -> String {
        std::fs::read_to_string(file.with_extension(what)).unwrap()
    }

    /// The browser has ended and its profile is gone.
    fn nothing_left(file: &Path) {
        let pid = read(file, "pid");
        assert!(!Path::new("/proc").join(pid.trim()).exists());
        let args = read(file, "args");
        let profile = args
            .lines()
            .find_map(|a| a.strip_prefix("--user-data-dir="));
        assert!(!Path::new(profile.unwrap()).exists());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    const SLOW: &str = "the browser took too long";

    fn fails(name: &str, then: &str, why: &str) {
        let file = fake(name, then);
        let start = Instant::now();
        // More than a pipe holds, so a browser that does not read is stuck with it.
        let html = "x".repeat(300_000);
        // Only one that hangs is waited for to the end; on a busy computer any may be slow to start.
        let time = match why {
            SLOW => Duration::from_secs(5),
            _ => TIMEOUT,
        };
        let drawn = draw(&file, &html, 400., time);
        assert_eq!(drawn.map(|_| ()), Err(why.to_owned()));
        // The fakes that hang do so for a minute.
        assert!(start.elapsed() < Duration::from_secs(40));
        nothing_left(&file);
    }

    #[test]
    fn takes_one_picture_and_ends() {
        let file = fake("works", WORKS);
        let shot = draw(&file, "<p>hi", 400., TIMEOUT).unwrap();
        assert_eq!((&shot.png[..], shot.w, shot.h), (&b"png!"[..], 400., 321.));

        let args = read(&file, "args");
        let has = |arg| args.lines().any(|a| a == arg);
        assert!(has("--proxy-server=127.0.0.1:9") && has("--proxy-bypass-list=<-loopback>"));
        assert!(has("--host-resolver-rules=MAP * ~NOTFOUND"));
        assert!(has("--blink-settings=scriptEnabled=false") && has("--incognito"));
        assert!(!args.contains("no-sandbox"));
        let calls = read(&file, "calls");
        let at = |call| calls.find(call).unwrap();
        assert!(at("setScriptExecutionDisabled") < at("Page.navigate"));
        nothing_left(&file);
    }

    #[test]
    fn a_browser_that_hangs_is_ended() {
        fails("hangs", "exec sleep 60", SLOW);
    }

    #[test]
    fn a_page_that_never_loads_is_given_up() {
        let never = WORKS.replace(r#""loaderId":"L"}}"#, r#""loaderId":"other"}}"#);
        fails("never", &never, SLOW);
    }

    #[test]
    fn nonsense_is_no_picture() {
        fails("nonsense", "say 'hello'; exec sleep 60", ODD);
        fails("list", "say '[1,2]'; exec sleep 60", ODD);
        let short = WORKS.replace("[0,0,400,0,400,320.4,0,320.4]", "[0]");
        fails("short", &short, ODD);
        let no_base64 = WORKS.replace("cG5nIQ==", "%%%");
        fails("no-base64", &no_base64, ODD);
    }

    #[test]
    fn a_browser_that_ends_or_refuses_says_so() {
        fails("ends", "exit 1", "the browser ended");
        let refuses = WORKS.replace("result", "error");
        fails("refuses", &refuses, "the browser refused to draw it");
    }

    #[test]
    fn finds_a_browser_that_can_draw() {
        let file = fake("found", "");
        let dir = file.parent().unwrap();
        let none = Path::new("/none");
        assert_eq!(installed(dir.as_os_str(), none), Some(file.clone()));
        // Ubuntu's script for the snap: the snap itself is found, in the path or not.
        let script = dir.join("chromium-browser");
        std::fs::rename(&file, &script).unwrap();
        assert_eq!(installed(dir.as_os_str(), none), Some(script.clone()));
        let snaps = dir.join("snaps");
        std::fs::create_dir(&snaps).unwrap();
        std::fs::write(snaps.join("chromium"), "").unwrap();
        let found = installed(dir.as_os_str(), &snaps);
        assert_eq!(found, Some(snaps.join("chromium")));
        std::fs::rename(&script, dir.join("firefox")).unwrap();
        assert_eq!(installed(dir.as_os_str(), none), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_profiles_go_and_others_stay() {
        let dir = std::env::temp_dir().join(format!("bunshn-old-{}", std::process::id()));
        // No process has a number this high.
        let old = dir.join(format!("{PROFILE}4294967295-1"));
        let ours = dir.join(format!("{PROFILE}{}-1", std::process::id()));
        let other = dir.join("bunshn-page-notes");
        for dir in [&old.join("Default"), &ours, &other] {
            std::fs::create_dir_all(dir).unwrap();
        }
        clear_old_in(&dir);
        assert_eq!(
            [&old, &ours, &other].map(|d| d.exists()),
            [false, true, true]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_program_that_hangs_says_nothing() {
        let sh = |script: &str| printed(Command::new("sh").args(["-c", script]), WAIT);
        const WAIT: Duration = Duration::from_millis(500);
        assert_eq!(
            sh("echo firefox_firefox.desktop").unwrap(),
            "firefox_firefox.desktop\n"
        );
        let start = Instant::now();
        // The second one also leaves a child with the pipe.
        assert_eq!((sh("exec sleep 20"), sh("sleep 5; true")), (None, None));
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_page_for_the_browser_stays_in_its_frame() {
        let html = page("<p title=\"a & b\"></iframe><script>go()</script>", &base());
        let (outer, inner) = html.split_once("srcdoc=\"").unwrap();
        assert!(outer.contains("default-src 'none'"));
        assert!(outer.ends_with("<iframe sandbox=\"allow-scripts\" "));
        // Nothing of the page gets out of the attribute.
        let (inner, rest) = inner.split_once('"').unwrap();
        assert_eq!(rest, "></iframe></body></html>");
        assert!(inner.contains("<p title=&quot;a &amp; b&quot;></iframe>"));
        assert!(inner.find("RTCPeerConnection").unwrap() < inner.find("go()").unwrap());
        // A closed shadow root in the markup would hide a frame from `NO_INNER`.
        let html = page("é<template ShadowRootMode=closed>", &base());
        assert!(html.contains("é<template data-shadow-md=closed>"));
    }

    /// With the browser of this computer. The picture may not even connect. The page that opens
    /// with scripts on may send nothing, though that browser is not kept off the network.
    #[test]
    #[ignore = "starts a real browser"]
    fn pages_cannot_reach_the_network() {
        use std::net::{TcpListener, UdpSocket};

        let path = std::env::var_os("PATH").unwrap();
        let browser = installed(&path, Path::new(SNAPS)).expect("a browser");
        let firefox = std::env::split_paths(&path).map(|d| d.join("firefox"));
        let firefox = firefox.into_iter().find(|p| p.is_file());
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        // Firefox sends no WebRTC to 127.0.0.1. This sends nothing, but tells our own address.
        let udp = UdpSocket::bind("0.0.0.0:0").unwrap();
        udp.connect("192.0.2.1:9").unwrap();
        let udp = UdpSocket::bind((udp.local_addr().unwrap().ip(), 0)).unwrap();
        tcp.set_nonblocking(true).unwrap();
        udp.set_nonblocking(true).unwrap();
        let web = format!("http://{}", tcp.local_addr().unwrap());
        let stun = format!("stun:{}", udp.local_addr().unwrap());
        let hints = format!(
            "<link rel=preconnect href='{web}'><link rel=prefetch href='{web}/p'>\
             <meta http-equiv=refresh content='1;url={web}/r'>"
        );
        let call = format!(
            "w => {{ try {{
                 const c = new w.RTCPeerConnection({{ iceServers: [{{ urls: '{stun}' }}] }});
                 c.createDataChannel('x');
                 c.createOffer().then(o => c.setLocalDescription(o));
             }} catch {{}} }}"
        );
        let body = format!(
            "<img src='{web}/i'><iframe src='{web}/s'></iframe><p style='height:300px'>text</p>\
             <script>
             const call = {call};
             call(window);
             const frame = () => document.body.appendChild(document.createElement('iframe'));
             try {{ call(frame().contentWindow) }} catch {{}}
             const inner = '<script>(' + call + ')(window)<' + '/script>';
             frame().srcdoc = inner;
             const bare = frame();
             bare.srcdoc = inner;
             bare.src = 'javascript:void 0';
             bare.removeAttribute('srcdoc');
             const own = JSON.stringify('javascript:' + JSON.stringify(inner))
                 .replaceAll('</', '<\\\\/');
             const deep = document.createElement('iframe');
             deep.srcdoc = inner;
             frame().srcdoc = deep.outerHTML;
             frame().srcdoc = `<script>setTimeout(() => location = ${{own}}, 300)<` + '/script>';
             const host = document.body.appendChild(document.createElement('div'));
             try {{ host.attachShadow({{ mode: 'open', clonable: true }}) }} catch {{}}
             const twin = document.body.appendChild(host.cloneNode(true));
             twin.shadowRoot?.append(deep);
             fetch('{web}/f').catch(() => {{}});
             open('{web}/o');
             setTimeout(() => location = '{web}/l', 3000);
             </script>"
        );
        let shot = draw(&browser, &(hints.clone() + &body), 400., TIMEOUT).unwrap();
        assert!(
            shot.png.starts_with(b"\x89PNG") && shot.h > 300.,
            "{}",
            shot.h
        );
        assert!(tcp.accept().is_err(), "the picture connected");
        assert!(udp.recv(&mut [0; 64]).is_err());

        let mut browsers = vec![(browser, vec!["--headless=new", "--remote-debugging-port=0"])];
        browsers.extend(firefox.map(|f| (f, vec!["--headless", "--no-remote"])));
        let declared = format!(
            "<div><template ShadowRootMode=closed><iframe srcdoc=\"<script>
             const c = new RTCPeerConnection({{ iceServers: [{{ urls: '{stun}' }}] }});
             c.createDataChannel('x');
             c.createOffer().then(o => c.setLocalDescription(o));
             </script>\"></iframe></template></div>"
        );
        let body = body + &declared;
        // The page puts another in its own place, where nothing of ours has run.
        let replaced = format!(
            "<script>
             const call = {call};
             const page = '<script>(' + call + ')(window)<' + '/script>';
             setTimeout(() => location = 'javascript:' + JSON.stringify(page), 300);
             </script>"
        );
        let pages = [
            ("the page", &body),
            ("a hint", &hints),
            ("another", &replaced),
        ];
        for (browser, args) in &browsers {
            for (what, src) in pages {
                let dir = Profile::new(Path::new("x")).unwrap();
                let url = save_page(src, &base(), &dir.0).unwrap();
                let mut run = Command::new(browser);
                match browser.ends_with("firefox") {
                    true => run.arg("--profile").arg(&dir.0),
                    false => run.arg(format!("--user-data-dir={}", dir.0.display())),
                };
                let mut child = run
                    .args(args)
                    .arg(url.as_str())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                std::thread::sleep(Duration::from_secs(5));
                let _ = child.kill();
                let _ = child.wait();
                let what = format!("{what} in {}", browser.display());
                assert!(udp.recv(&mut [0; 64]).is_err(), "{what} sent WebRTC");
                while let Ok((mut connection, _)) = tcp.accept() {
                    connection.set_nonblocking(false).unwrap();
                    let wait = Some(Duration::from_millis(200));
                    connection.set_read_timeout(wait).unwrap();
                    let mut sent = [0; 64];
                    let n = connection.read(&mut sent).unwrap_or(0);
                    let sent = &sent[..n];
                    assert!(sent.is_empty(), "{what}: {}", String::from_utf8_lossy(sent));
                }
            }
        }
    }
}
