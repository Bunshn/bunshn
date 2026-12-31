//! Screenshot test: the real desktop against a seeded server, each screen compared with a
//! reference image in `tests/screens/`.
//!
//! Windows only, and it needs an unlocked desktop session (it moves the window to the front
//! and sends shortcuts), so it is ignored by default:
//!
//! ```sh
//! cargo test -p bunshn-desktop --test screens -- --ignored
//! BUNSHN_UPDATE_SCREENS=1 cargo test -p bunshn-desktop --test screens -- --ignored   # new references
//! ```
//!
//! References depend on the machine's fonts and display scaling, so regenerate them after a
//! deliberate UI change or on a new machine. A screen passes when at most `MAX_DIFF` of its
//! pixels differ noticeably: small text that varies between runs (tool durations, the caret)
//! stays under it, a moved panel or a missing element does not. Failures leave
//! `<name>.actual.png` and `<name>.diff.png` (differences in red) in `target/screens/out`.
#![cfg(windows)]
// Tests and helpers start what they need (clippy.toml).
#![allow(clippy::disallowed_methods)]

use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use bunshn_client::{ClientRx, ClientTx, connect, load_pairing};
use bunshn_protocol::{
    ApprovalDecision, ClientMsg, Event, PermissionMode, Request, Response, ServerMsg, ThreadId,
};
use image::{Rgba, RgbaImage};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleBitmap,
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC,
        SRCCOPY, SelectObject,
    },
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL,
            VK_ESCAPE, VK_MENU, VK_OEM_COMMA, VK_SHIFT,
        },
        WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GetClientRect, GetForegroundWindow, GetWindow,
            GetWindowThreadProcessId, IsWindowVisible, SWP_NOZORDER, SetCursorPos,
            SetForegroundWindow, SetWindowPos,
        },
    },
};

/// Share of pixels that may differ before a screen fails.
const MAX_DIFF: f64 = 0.002;
/// A pixel differs when a channel moved by more than this.
const CHANNEL_TOLERANCE: i16 = 40;
/// Window size in physical pixels.
const SIZE: (i32, i32) = (1600, 1000);
/// Pixels cut from each edge of a capture.
const EDGE: i32 = 4;

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `target/screens`, as a plain absolute path (it shows in the UI).
fn root() -> PathBuf {
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target");
    std::fs::create_dir_all(&target).unwrap();
    let target = target.canonicalize().unwrap();
    let plain = target
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned();
    PathBuf::from(plain).join("screens")
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Bunshn")
        .env("GIT_AUTHOR_EMAIL", "bunshn@example.com")
        .env("GIT_COMMITTER_NAME", "Bunshn")
        .env("GIT_COMMITTER_EMAIL", "bunshn@example.com")
        .env("GIT_AUTHOR_DATE", "2026-01-01T12:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T12:00:00Z")
        .status()
        .expect("git")
        .success();
    assert!(ok, "git {args:?}");
}

/// A small git project for the agent to work in.
fn project(dir: &Path) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("README.md"), "# demo-app\n\nA tiny crate.\n").unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        "fn main() {\n    println!(\"hello\");\n}\n",
    )
    .unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

/// Where cargo puts the workspace's binaries (`target/debug`).
fn bin_dir() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_bunshn-desktop"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn call(tx: &mut ClientTx, rx: &mut ClientRx, id: &mut u64, req: Request) -> Response {
    *id += 1;
    tx.send(&ClientMsg::Request { id: *id, req }).await.unwrap();
    loop {
        if let ServerMsg::Response { id: rid, result } = rx.recv().await.unwrap()
            && rid == *id
        {
            return result.expect("request failed");
        }
    }
}

/// Send a prompt and wait for the turn to end, allowing any approval.
async fn turn(tx: &mut ClientTx, rx: &mut ClientRx, id: &mut u64, thread: &ThreadId, text: &str) {
    let req = Request::SendPrompt {
        thread_id: thread.clone(),
        text: text.into(),
    };
    *id += 1;
    tx.send(&ClientMsg::Request { id: *id, req }).await.unwrap();
    loop {
        if let ServerMsg::Event { event, .. } = rx.recv().await.unwrap() {
            match event {
                Event::ApprovalRequested { approval_id, .. } => {
                    *id += 1;
                    let req = Request::AnswerApproval {
                        approval_id,
                        decision: ApprovalDecision::AllowOnce,
                        message: None,
                    };
                    tx.send(&ClientMsg::Request { id: *id, req }).await.unwrap();
                }
                Event::TurnCompleted { thread_id, ok, .. } if &thread_id == thread => {
                    assert!(ok, "turn failed");
                    return;
                }
                _ => {}
            }
        }
    }
}

/// Two turns on the project's thread: one that runs a tool and changes files, one reply.
fn seed(data: &Path, work: &Path) {
    let pairing = load_pairing(data).unwrap();
    smol::block_on(async {
        let (mut tx, mut rx, _) = connect(&pairing, None).await.unwrap();
        let mut id = 0;
        let Response::Project(p) = call(
            &mut tx,
            &mut rx,
            &mut id,
            Request::AddProject {
                path: work.to_string_lossy().into_owned(),
            },
        )
        .await
        else {
            panic!("AddProject")
        };
        let thread = p.default_thread_id;
        call(
            &mut tx,
            &mut rx,
            &mut id,
            Request::SetThreadOptions {
                thread_id: thread.clone(),
                model: Some("haiku".into()),
                permission_mode: PermissionMode::Default,
            },
        )
        .await;
        let first = "Add an add() helper and run the tests [tool] \
                     [fs write src/lib.rs=pub fn add(a: i32, b: i32) -> i32 { a + b }; \
                     write README.md=# demo-app]";
        // The file-changing turn last, so the diff panel opens on it.
        turn(&mut tx, &mut rx, &mut id, &thread, "hello").await;
        turn(&mut tx, &mut rx, &mut id, &thread, first).await;
        call(
            &mut tx,
            &mut rx,
            &mut id,
            Request::RenameThread {
                thread_id: thread.clone(),
                title: "Add an add() helper".into(),
            },
        )
        .await;
        // A sub-thread, so the sidebar shows how one nests.
        call(
            &mut tx,
            &mut rx,
            &mut id,
            Request::ForkThread {
                thread_id: thread,
                before_user_message: None,
                title: "Try a macro instead".into(),
            },
        )
        .await;
    });
}

fn find_window(pid: u32) -> Option<HWND> {
    struct Find {
        pid: u32,
        hwnd: HWND,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> i32 {
        let f = unsafe { &mut *(lp as *mut Find) };
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut owner) };
        if owner == f.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            f.hwnd = hwnd;
            return 0;
        }
        1
    }
    let mut f = Find {
        pid,
        hwnd: std::ptr::null_mut(),
    };
    unsafe { EnumWindows(Some(each), &mut f as *mut Find as LPARAM) };
    (!f.hwnd.is_null()).then_some(f.hwnd)
}

/// The Settings window: `main` owns it.
fn settings_of(main: HWND) -> HWND {
    struct Find {
        main: HWND,
        hwnd: HWND,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> i32 {
        let f = unsafe { &mut *(lp as *mut Find) };
        if unsafe { GetWindow(hwnd, GW_OWNER) == f.main && IsWindowVisible(hwnd) != 0 } {
            f.hwnd = hwnd;
        }
        1
    }
    let hwnd = std::ptr::null_mut();
    let mut f = Find { main, hwnd };
    let start = Instant::now();
    while f.hwnd.is_null() {
        assert!(start.elapsed() < Duration::from_secs(10), "settings window");
        unsafe { EnumWindows(Some(each), &mut f as *mut Find as LPARAM) };
        std::thread::sleep(Duration::from_millis(100));
    }
    f.hwnd
}

fn key(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Press `keys` together (modifiers first), then release them.
fn chord(keys: &[u16]) {
    let mut inputs: Vec<INPUT> = keys.iter().map(|&k| key(k, false)).collect();
    inputs.extend(keys.iter().rev().map(|&k| key(k, true)));
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    std::thread::sleep(Duration::from_millis(600));
}

fn to_front(hwnd: HWND) {
    for _ in 0..20 {
        if unsafe { GetForegroundWindow() } == hwnd {
            return;
        }
        // A tapped Alt lets this process move another window to the front. Only when needed:
        // it also leaves a window in menu mode, which swallows the next key.
        chord(&[VK_MENU]);
        unsafe { SetForegroundWindow(hwnd) };
        if unsafe { GetForegroundWindow() } == hwnd {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    panic!("could not bring the window to the front");
}

/// The window's client area, from the screen (the window must be in front).
fn capture(hwnd: HWND) -> RgbaImage {
    unsafe {
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetClientRect(hwnd, &mut rc);
        let mut origin = POINT { x: 0, y: 0 };
        ClientToScreen(hwnd, &mut origin);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let screen = GetDC(std::ptr::null_mut());
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp);
        BitBlt(mem, 0, 0, w, h, screen, origin.x, origin.y, SRCCOPY);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            px.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        let full = RgbaImage::from_raw(w as u32, h as u32, px).unwrap();
        // The outer few pixels can show what is behind the frameless window's edge.
        let m = EDGE as u32;
        image::imageops::crop_imm(&full, m, m, w as u32 - 2 * m, h as u32 - 2 * m).to_image()
    }
}

/// Compare with the reference; returns a failure message, if any.
fn check(name: &str, actual: &RgbaImage) -> Option<String> {
    let refs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/screens");
    let out = root().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let reference = refs.join(format!("{name}.png"));
    if std::env::var_os("BUNSHN_UPDATE_SCREENS").is_some() {
        std::fs::create_dir_all(&refs).unwrap();
        actual.save(&reference).unwrap();
        return None;
    }
    actual.save(out.join(format!("{name}.actual.png"))).unwrap();
    let Ok(expected) = image::open(&reference).map(|i| i.to_rgba8()) else {
        return Some(format!(
            "{name}: no reference (run with BUNSHN_UPDATE_SCREENS=1)"
        ));
    };
    if expected.dimensions() != actual.dimensions() {
        return Some(format!(
            "{name}: size {:?}, reference {:?}",
            actual.dimensions(),
            expected.dimensions()
        ));
    }
    let mut diff = expected.clone();
    let mut n = 0u64;
    for (x, y, a) in actual.enumerate_pixels() {
        let e = expected.get_pixel(x, y);
        let off = (0..3).any(|c| (a[c] as i16 - e[c] as i16).abs() > CHANNEL_TOLERANCE);
        if off {
            n += 1;
            diff.put_pixel(x, y, Rgba([255, 0, 0, 255]));
        }
    }
    let share = n as f64 / (actual.width() * actual.height()) as f64;
    if share > MAX_DIFF {
        diff.save(out.join(format!("{name}.diff.png"))).unwrap();
        return Some(format!(
            "{name}: {:.2}% of pixels differ (limit {:.2}%)",
            share * 100.,
            MAX_DIFF * 100.
        ));
    }
    None
}

#[test]
#[ignore = "drives the real desktop; run with --ignored in a desktop session"]
fn screens() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let root = root();
    let _ = std::fs::remove_dir_all(&root);
    let (data, work) = (root.join("data"), root.join("work").join("demo-app"));
    std::fs::create_dir_all(&data).unwrap();
    project(&work);
    // The server and the fake agent are bins of bunshn-server.
    let ok = Command::new(env!("CARGO"))
        .args(["build", "-q", "-p", "bunshn-server", "--bins"])
        .status()
        .unwrap()
        .success();
    assert!(ok, "building bunshn-server");
    let bins = bin_dir();
    let log = std::fs::File::create(root.join("server.log")).unwrap();
    let _server = Kill(
        Command::new(bins.join("bunshn-server.exe"))
            .arg("--data-dir")
            .arg(&data)
            .args(["--addr", &format!("127.0.0.1:{}", free_port())])
            .env("BUNSHN_CLAUDE_BIN", bins.join("fake-claude.exe"))
            .env("FAKE_CLAUDE_LOG", root.join("fake-claude.log"))
            .env("BUNSHN_SHELL", "cmd.exe")
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    while !data.join("pairing.json").exists() {
        assert!(start.elapsed() < Duration::from_secs(20), "server start");
        std::thread::sleep(Duration::from_millis(100));
    }
    seed(&data, &work);
    std::fs::write(
        data.join("desktop.json"),
        r#"{"version":1,"theme":"mocha","details_open":true,"terminal_height":260}"#,
    )
    .unwrap();

    let log = std::fs::File::create(root.join("desktop.log")).unwrap();
    let desktop = Kill(
        Command::new(env!("CARGO_BIN_EXE_bunshn-desktop"))
            .arg("--data-dir")
            .arg(&data)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    let hwnd = loop {
        if let Some(h) = find_window(desktop.0.id()) {
            break h;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "desktop window");
        std::thread::sleep(Duration::from_millis(200));
    };
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            40,
            40,
            SIZE.0,
            SIZE.1,
            SWP_NOZORDER,
        )
    };
    to_front(hwnd);
    // Keep the pointer off the window, so nothing shows a hover state.
    unsafe { SetCursorPos(0, 0) };
    std::thread::sleep(Duration::from_secs(4));

    let (ctrl, shift) = (VK_CONTROL, VK_SHIFT);
    let mut failures = Vec::new();
    let mut shot_of = |hwnd: HWND, name: &str| {
        to_front(hwnd);
        std::thread::sleep(Duration::from_millis(800));
        if let Some(f) = check(name, &capture(hwnd)) {
            failures.push(f);
        }
    };
    let mut shot = |name: &str| shot_of(hwnd, name);
    shot("chat");
    chord(&[ctrl, shift, b'G' as u16]);
    shot("diff");
    chord(&[ctrl, shift, b'G' as u16]);
    chord(&[ctrl, b'J' as u16]);
    std::thread::sleep(Duration::from_secs(2));
    shot("terminal");
    chord(&[ctrl, b'J' as u16]);
    chord(&[ctrl, VK_OEM_COMMA]);
    shot_of(settings_of(hwnd), "settings");
    let mut shot = |name: &str| shot_of(hwnd, name);
    chord(&[VK_ESCAPE]);
    chord(&[ctrl, b'K' as u16]);
    shot("palette");
    chord(&[VK_ESCAPE]);
    chord(&[ctrl, shift, b'L' as u16]);
    shot("chat-latte");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
