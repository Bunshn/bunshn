//! An app opened from the Dock gets only the system's `PATH`, without Homebrew, `~/.local/bin` or
//! nvm, so no harness is found. Before anything runs, take the one of the user's login shell;
//! harness lookups and children see it.

use std::{
    ffi::{OsStr, OsString},
    io::{self, Read as _},
    os::{
        fd::AsRawFd as _,
        unix::{ffi::OsStringExt as _, process::CommandExt as _},
    },
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const SYSTEM: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];
/// The desktop waits about 10 s for the server it starts.
const LIMIT: Duration = Duration::from_secs(5);
/// Around the answer: the shell's start files may print too.
const MARK: &str = "__bunshn_path__";
/// More than any `PATH`, and what start files print before it.
const MOST: usize = 1 << 20;

/// Whether `path` is empty or has nothing but the system's folders. One from a terminal has more,
/// and is kept.
fn bare(path: &OsStr) -> bool {
    path.is_empty() || std::env::split_paths(path).all(|d| SYSTEM.iter().any(|s| d == Path::new(s)))
}

/// Call this first thing in `main`, before any other thread exists.
#[allow(clippy::disallowed_methods)]
pub fn refresh() {
    // These answer at once, or are started by a harness that has the `PATH`.
    let quick = ["--version", "--help", "-h", "pair", "mcp"];
    let current = std::env::var_os("PATH").unwrap_or_default();
    if std::env::args().any(|a| quick.contains(&&*a)) || !bare(&current) {
        return;
    }
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let began = Instant::now();
    match ask(Command::new(shell), LIMIT) {
        Ok(path) => {
            if let Some(path) = merge(&path, &current) {
                // SAFETY: no other thread exists yet, as the caller promises.
                unsafe { std::env::set_var("PATH", path) };
            }
            let took = began.elapsed().as_millis();
            eprintln!("PATH taken from the login shell in {took} ms");
        }
        Err(e) => eprintln!("PATH not taken from the login shell: {e}"),
    }
}

/// The folders of the shell, then those of `current` it lacks. A relative one would name a folder
/// in whatever project an agent works in, so it is left out.
fn merge(shell: &OsStr, current: &OsStr) -> Option<OsString> {
    let mut dirs = Vec::new();
    for d in std::env::split_paths(shell).chain(std::env::split_paths(current)) {
        if d.is_absolute() && !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    std::env::join_paths(dirs).ok()
}

/// csh and tcsh take `-l` only when it is alone. Without it they still read `.cshrc`.
fn no_login_flag(shell: &OsStr) -> bool {
    let name = Path::new(shell).file_name();
    name.is_some_and(|n| n == "csh" || n == "tcsh")
}

/// The `PATH` that `shell` has as a login shell someone types in: nvm sets it up only there.
fn ask(mut shell: Command, limit: Duration) -> io::Result<OsString> {
    // Not `$PATH`: fish keeps a list in it.
    let print = format!("echo {MARK}; /usr/bin/printenv PATH; echo {MARK}");
    if !no_login_flag(shell.get_program()) {
        shell.arg("-l");
    }
    shell
        .args(["-i", "-c", &print])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A session of its own: without a terminal the shell cannot stop to wait for one, and it can
    // be ended together with what it runs.
    // SAFETY: `setsid` may be called between fork and exec.
    unsafe {
        shell.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        })
    };
    let mut child = shell.spawn()?;
    let out = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let said = answer(out, Instant::now() + limit);
    // SAFETY: takes numbers only; the child is not yet waited for, so its id is still its own.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    let _ = child.kill();
    let _ = child.wait();
    said
}

/// What stands between the marks. It does not read to the end: a program that the start files
/// left running may hold the pipe open.
fn answer(mut out: std::process::ChildStdout, until: Instant) -> io::Result<OsString> {
    let mark = MARK.as_bytes();
    let find = |text: &[u8]| text.windows(mark.len()).position(|w| w == mark);
    let (mut said, mut buf) = (Vec::new(), [0; 4096]);
    loop {
        let left = until.saturating_duration_since(Instant::now()).as_millis();
        let mut fd = libc::pollfd {
            fd: out.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        match unsafe { libc::poll(&mut fd, 1, left as libc::c_int) } {
            0 => return Err(io::Error::new(io::ErrorKind::TimedOut, "it took too long")),
            -1 => match io::Error::last_os_error() {
                e if e.kind() == io::ErrorKind::Interrupted => continue,
                e => return Err(e),
            },
            _ => {}
        }
        let n = out.read(&mut buf)?;
        said.extend_from_slice(&buf[..n]);
        if let Some(start) = find(&said).map(|at| at + mark.len())
            && let Some(len) = find(&said[start..])
        {
            let path = said[start..start + len].trim_ascii();
            return Ok(OsString::from_vec(path.to_vec()));
        }
        if n == 0 || said.len() > MOST {
            return Err(io::Error::other("it did not say"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for a shell: `start` is its start file.
    fn shell(start: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        // Called as `sh -c SCRIPT sh -l -i -c PRINT`.
        cmd.args(["-c", &format!("{start}\neval \"$4\""), "sh"]);
        cmd
    }

    #[test]
    fn the_shell_says_its_path() {
        // It prints, and leaves a program running that holds the pipe.
        let noisy = "echo hello; sleep 20 & PATH=/opt/my\\ tools:$PATH; export PATH";
        let began = Instant::now();
        let path = ask(shell(noisy), LIMIT).unwrap();
        assert!(path.to_str().unwrap().starts_with("/opt/my tools:"));
        assert!(began.elapsed() < LIMIT);
    }

    #[test]
    fn csh_says_its_path_too() {
        assert!(!no_login_flag("/bin/zsh".as_ref()));
        for shell in ["/bin/csh", "/bin/tcsh"] {
            let path = ask(Command::new(shell), LIMIT).unwrap();
            assert!(path.to_str().unwrap().contains("/usr/bin"));
        }
    }

    #[test]
    fn a_shell_that_hangs_or_fails_is_given_up() {
        let began = Instant::now();
        let hangs = ask(shell("sleep 20"), Duration::from_millis(300));
        assert_eq!(hangs.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(ask(shell("exit 1"), LIMIT).is_err());
        assert!(ask(Command::new("/no/such/shell"), LIMIT).is_err());
    }

    #[test]
    fn only_a_bare_path_is_replaced() {
        assert!(bare("/usr/bin:/bin:/usr/sbin:/sbin".as_ref()));
        assert!(bare("".as_ref()));
        assert!(!bare("/opt/homebrew/bin:/usr/bin:/bin".as_ref()));
        let merged = merge("/opt/x:.:bin:/usr/bin".as_ref(), "/usr/bin:/sbin".as_ref());
        assert_eq!(merged.unwrap(), "/opt/x:/usr/bin:/sbin");
    }
}
