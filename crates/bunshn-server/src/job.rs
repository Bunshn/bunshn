//! A child's whole process tree, so killing an agent kills what it started. On Windows npm
//! harnesses are `.cmd` files run through `cmd.exe`: killing the child alone ends only
//! `cmd.exe` and leaves node (and its tools) running. The tree is a Job Object that kills its
//! processes when it is closed, so dropping a `Tree` (or the server dying) ends them too.
//! Elsewhere it is the child's process group (`prepare`), which goes with the `Tree` as well. A
//! command that a harness gives a group of its own is not in it.
//!
//! An agent's tree (`contain_agent`) runs at the priority set (`set_priority`): by default the
//! server's own, or lower where the user chose that, so agents do not starve the rest of the
//! machine. A command an agent asks Bunshn to run is at normal priority (`contain_pty_command`):
//! held back, it may take minutes to start on a busy machine. What an agent starts itself is in its
//! tree. Every other tree keeps the server's own priority.

use crate::limited;
use std::sync::atomic::{AtomicU8, Ordering};

use bunshn_protocol::AgentPriority;

use crate::store::now_ms;

/// The CPU priority of the processes of agent trees made from now on (`set_priority`).
static PRIORITY: AtomicU8 = AtomicU8::new(AgentPriority::Normal as u8);

pub fn set_priority(priority: AgentPriority) {
    PRIORITY.store(priority as u8, Ordering::Relaxed);
}

fn priority() -> AgentPriority {
    from_u8(PRIORITY.load(Ordering::Relaxed))
}

/// The priority stored as `value` in [`PRIORITY`].
fn from_u8(value: u8) -> AgentPriority {
    match value {
        1 => AgentPriority::BelowNormal,
        2 => AgentPriority::Low,
        _ => AgentPriority::Normal,
    }
}

/// The most memory a tree's processes may commit together, in bytes. Windows only.
#[cfg(windows)]
const MEMORY_LIMIT: Option<usize> = None;

pub struct Tree {
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
    /// The child's process id.
    #[cfg(windows)]
    root: u32,
    #[cfg(unix)]
    group: Option<u32>,
    #[cfg(unix)]
    keep: bool,
    /// When its child started, in Unix milliseconds.
    pub since: i64,
}

// The job handle is a kernel handle, usable from any thread.
unsafe impl Send for Tree {}
unsafe impl Sync for Tree {}

/// A console program gets a console of its own, without a window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
static SHARED_CONSOLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For the tests: git runs on the console of this process, which must have one. A console of its own
/// is a second process to start for each git, and they start tens of thousands.
#[cfg(windows)]
#[doc(hidden)]
pub fn share_console() {
    SHARED_CONSOLE.store(true, Ordering::Relaxed);
}

/// The flags to start `program` with.
#[cfg(windows)]
pub(crate) fn console_flags(program: &std::ffi::OsStr) -> u32 {
    match program == "git" && SHARED_CONSOLE.load(Ordering::Relaxed) {
        true => 0,
        false => CREATE_NO_WINDOW,
    }
}

/// Let `cmd` start without a window, ready for [`contain`].
pub fn prepare(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    #[cfg(unix)]
    cmd.process_group(0);
}

/// For a harness or its helper that starts in a project's folder: Windows' `cmd`, which runs the
/// `.cmd` launchers, then looks for a program by its bare name on `PATH` only, not there first.
/// What `cmd` starts inherits this, so an agent types `.\tool`.
pub fn skip_current_dir(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    #[cfg(not(windows))]
    let _ = cmd;
}

/// [`prepare`] for an agent, ready for [`contain_agent`].
pub fn prepare_agent(cmd: &mut tokio::process::Command) {
    prepare(cmd);
    #[cfg(unix)]
    {
        let nice = match priority() {
            AgentPriority::Normal => 0,
            AgentPriority::BelowNormal => 10,
            AgentPriority::Low => 19,
        };
        // SAFETY: `nice` may be called between fork and exec. A failure leaves the priority.
        unsafe {
            cmd.pre_exec(move || {
                libc::nice(nice);
                Ok(())
            })
        };
    }
}

/// Put `child` (and so everything it starts after this) in a new tree.
pub fn contain(child: &tokio::process::Child) -> Tree {
    #[cfg(windows)]
    return new(child.raw_handle(), false, None);
    #[cfg(unix)]
    Tree {
        group: child.id(),
        keep: false,
        since: now_ms(),
    }
}

/// [`contain`] for an agent: it and what it starts run at the priority set.
pub fn contain_agent(child: &tokio::process::Child) -> Tree {
    #[cfg(windows)]
    return new(child.raw_handle(), false, Some(priority()));
    // `prepare_agent` set it.
    #[cfg(unix)]
    contain(child)
}

/// Run `cmd` to its end. Nothing it started runs on, also when this is given up.
pub async fn output(mut cmd: tokio::process::Command) -> std::io::Result<std::process::Output> {
    prepare(&mut cmd);
    let mut child = cmd.spawn()?;
    let _tree = contain(&child);
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let out = async {
        match out {
            Some(pipe) => limited::read_all(pipe).await,
            None => Ok(Vec::new()),
        }
    };
    let err = async {
        match err {
            Some(pipe) => limited::read_all(pipe).await,
            None => Ok(Vec::new()),
        }
    };
    // Together: a full pipe would stop the other. Above the limit, the tree ends with this.
    let (status, stdout, stderr) = tokio::try_join!(child.wait(), out, err)?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// [`contain`] for a `std` child. With `keep`, what it leaves running outlives the tree: only
/// [`Tree::kill`] ends that.
pub fn contain_std(child: &std::process::Child, keep: bool) -> Tree {
    #[cfg(windows)]
    return new(
        Some(std::os::windows::io::AsRawHandle::as_raw_handle(child)),
        keep,
        None,
    );
    #[cfg(unix)]
    Tree {
        group: Some(child.id()),
        keep,
        since: now_ms(),
    }
}

/// [`contain`] for a program on a pseudo-terminal. What it leaves running when it ends stays, as
/// in any terminal.
pub fn contain_pty(child: &(dyn portable_pty::Child + Send + Sync)) -> Tree {
    #[cfg(windows)]
    return new(child.as_raw_handle(), true, None);
    #[cfg(unix)]
    Tree {
        // It leads a session of its own, and so a group.
        group: child.process_id(),
        keep: true,
        since: now_ms(),
    }
}

/// [`contain_pty`] for a command an agent asked to run: on Windows it starts at normal priority,
/// also where the server runs below that. Set on the process, not the job: a job's class would keep
/// a command from lowering its own.
pub fn contain_pty_command(child: &(dyn portable_pty::Child + Send + Sync)) -> Tree {
    let tree = contain_pty(child);
    #[cfg(windows)]
    if let Some(process) = child.as_raw_handle() {
        use windows_sys::Win32::System::Threading::{NORMAL_PRIORITY_CLASS, SetPriorityClass};
        // SAFETY: the child's own handle, open as long as `child`. A failure leaves the priority.
        unsafe { SetPriorityClass(process, NORMAL_PRIORITY_CLASS) };
    }
    tree
}

/// `agent` is the priority of an agent's tree; other trees have none.
#[cfg(windows)]
fn new(
    child: Option<std::os::windows::io::RawHandle>,
    keep: bool,
    agent: Option<AgentPriority>,
) -> Tree {
    {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PRIORITY_CLASS,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
        };
        let since = now_ms();
        // SAFETY: plain Win32 calls on handles we own; `info` outlives the call.
        unsafe {
            let root = child.map_or(0, |h| {
                windows_sys::Win32::System::Threading::GetProcessId(h)
            });
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Tree { job, root, since };
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            if !keep {
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            }
            let class = match agent {
                None | Some(AgentPriority::Normal) => None,
                Some(AgentPriority::BelowNormal) => Some(BELOW_NORMAL_PRIORITY_CLASS),
                Some(AgentPriority::Low) => Some(IDLE_PRIORITY_CLASS),
            };
            if let Some(class) = class {
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PRIORITY_CLASS;
                info.BasicLimitInformation.PriorityClass = class;
            }
            if let Some(bytes) = MEMORY_LIMIT {
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
                info.JobMemoryLimit = bytes;
            }
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if let Some(h) = child {
                AssignProcessToJobObject(job, h);
            }
            Tree { job, root, since }
        }
    }
}

/// How long [`Ending::wait`] waits.
#[cfg(windows)]
const EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The processes of a tree, to wait for once it has been ended. Windows only: elsewhere an open
/// folder does not keep anyone from deleting it.
pub struct Ending {
    #[cfg(windows)]
    processes: Vec<std::os::windows::io::OwnedHandle>,
}

impl Ending {
    /// Wait until the processes of all of `endings` have exited, and so let go of their files and
    /// folders. One [`EXIT_WAIT`] for all together.
    pub async fn gone(endings: Vec<Ending>) {
        #[cfg(windows)]
        {
            let _ = tokio::task::spawn_blocking(move || Ending::wait(&endings)).await;
        }
        #[cfg(not(windows))]
        drop(endings);
    }

    /// [`Ending::gone`] for a thread that may block. False if a process still runs at the limit.
    pub fn wait(endings: &[Ending]) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle as _;
            use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
            use windows_sys::Win32::System::Threading::WaitForSingleObject;
            let until = std::time::Instant::now() + EXIT_WAIT;
            endings.iter().flat_map(|e| &e.processes).all(|p| {
                let left = until.saturating_duration_since(std::time::Instant::now());
                let left = left.as_millis() as u32;
                // SAFETY: a process handle we own.
                unsafe { WaitForSingleObject(p.as_raw_handle(), left) != WAIT_TIMEOUT }
            })
        }
        #[cfg(not(windows))]
        {
            let _ = endings;
            true
        }
    }
}

impl Tree {
    /// Take hold of the processes of the tree, before it is ended.
    pub fn ending(&self) -> Ending {
        #[cfg(windows)]
        {
            use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
            use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
            // Without a job, `pids` would list the server's own.
            let ids = match self.job.is_null() {
                true => Vec::new(),
                // The child's id may be another process's by now: one that started later.
                false => {
                    let root = started(self.root).filter(|at| *at <= self.since);
                    let root = root.map(|_| self.root);
                    self.pids().into_iter().chain(root).collect()
                }
            };
            let ids = ids.into_iter();
            let processes = ids.filter_map(|id| {
                // SAFETY: a plain Win32 call; the handle is owned from here on.
                unsafe {
                    let p = OpenProcess(PROCESS_SYNCHRONIZE, 0, id);
                    (!p.is_null()).then(|| OwnedHandle::from_raw_handle(p))
                }
            });
            Ending {
                processes: processes.collect(),
            }
        }
        #[cfg(not(windows))]
        Ending {}
    }

    /// End every process in the tree now.
    pub fn kill(&self) {
        #[cfg(windows)]
        if !self.job.is_null() {
            let ours = self.pids().into_iter();
            let mut ours: Vec<_> = ours.filter_map(|id| Some((id, started(id)?))).collect();
            // SAFETY: a job handle we own.
            unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1) };
            // The child may be gone already.
            ours.push((self.root, self.since));
            end_below(ours);
        }
        #[cfg(unix)]
        if let Some(group) = self.group {
            // SAFETY: only sends a signal. Without such a group it does nothing.
            unsafe { libc::kill(-(group as i32), libc::SIGKILL) };
        }
    }

    /// Whether `left_program` finds one.
    pub fn left_running(&self, first: i64, shells: bool) -> bool {
        self.left_program(first, shells).is_some()
    }

    /// Whether something still runs that a command left behind at `first` (Unix ms) or later,
    /// such as a development server: a process whose parent is gone (`&`, `Start-Process`) or,
    /// with `shells`, a shell. What the agent runs for itself is older or neither of the two.
    #[cfg(windows)]
    pub fn left_program(&self, first: i64, shells: bool) -> Option<String> {
        const SHELLS: [&str; 4] = ["bash.exe", "sh.exe", "pwsh.exe", "powershell.exe"];
        let ours = self.pids();
        let (all, server) = (processes(), std::process::id());
        // The process starts a moment before its tool call is reported.
        let first = first - 1000;
        ours.iter()
            .find_map(|id| match all.iter().find(|p| p.0 == *id) {
                Some((_, parent, name)) => ((shells
                    && SHELLS.iter().any(|s| s.eq_ignore_ascii_case(name))
                    || (*parent != server && !ours.contains(parent)))
                    && started(*id).is_none_or(|at| at >= first))
                .then(|| name.clone()),
                // The list of processes could not be read: better a kept agent than a lost server.
                None => all.is_empty().then(|| "a process".to_owned()),
            })
    }

    /// The same for the child's process group.
    #[cfg(unix)]
    #[allow(clippy::disallowed_methods)]
    pub fn left_program(&self, first: i64, shells: bool) -> Option<String> {
        const SHELLS: [&str; 4] = ["bash", "dash", "sh", "zsh"];
        let fields = ["pid=", "ppid=", "pgid=", "etime=", "comm="];
        let list = std::process::Command::new("ps")
            .arg("-A")
            .args(fields.iter().flat_map(|f| ["-o", f]))
            .output();
        let (Ok(list), Some(group)) = (list, self.group) else {
            // Better a kept agent than a lost server.
            return Some("a process".to_owned());
        };
        let list = String::from_utf8_lossy(&list.stdout);
        let ours: Vec<_> = list
            .lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                let mut id = || f.next()?.parse::<u32>().ok();
                let (id, parent, of) = (id()?, id()?, id()?);
                let age = f.next()?;
                let name = f.next()?.rsplit('/').next()?;
                (of == group).then_some((id, parent, age, name))
            })
            .collect();
        let server = std::process::id();
        // `ps` counts whole seconds.
        let first = first - 2000;
        ours.iter().find_map(|(_, parent, age, name)| {
            ((shells && SHELLS.contains(name)
                || (*parent != server && !ours.iter().any(|p| p.0 == *parent)))
                && age_ms(age).is_none_or(|age| now_ms() - age >= first))
            .then(|| (*name).to_owned())
        })
    }

    #[cfg(windows)]
    fn pids(&self) -> Vec<u32> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicProcessIdList, QueryInformationJobObject,
        };
        /// `JOBOBJECT_BASIC_PROCESS_ID_LIST`, with room for more than one id.
        #[repr(C)]
        struct List {
            assigned: u32,
            listed: u32,
            ids: [usize; 1024],
        }
        let mut list = List {
            assigned: 0,
            listed: 0,
            ids: [0; 1024],
        };
        // SAFETY: our own job handle; `list` has the size given and outlives the call.
        unsafe {
            QueryInformationJobObject(
                self.job,
                JobObjectBasicProcessIdList,
                (&raw mut list).cast(),
                size_of::<List>() as u32,
                std::ptr::null_mut(),
            )
        };
        let ids = list.ids.iter().take(list.listed as usize);
        ids.map(|id| *id as u32).collect()
    }
}

/// `ps`' `[[days-]hours:]minutes:seconds` in milliseconds.
#[cfg(unix)]
fn age_ms(age: &str) -> Option<i64> {
    let (days, clock) = age.split_once('-').unwrap_or(("0", age));
    let secs = clock
        .split(':')
        .try_fold(0, |secs, part| Some(secs * 60 + part.parse::<i64>().ok()?))?;
    Some((days.parse::<i64>().ok()? * 86_400 + secs) * 1000)
}

/// Every process on this machine: its id, its parent's id and its file name.
#[cfg(windows)]
fn processes() -> Vec<(u32, u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    // SAFETY: plain Win32 calls on a handle we own; `entry` carries its size.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if list == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(list, &mut entry);
        while more != 0 {
            let name = entry.szExeFile.split(|c| *c == 0).next().unwrap_or(&[]);
            let name = String::from_utf16_lossy(name);
            out.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
            more = Process32NextW(list, &mut entry);
        }
        CloseHandle(list);
    }
    out
}

/// End the programs that `parents` (each a process id and when it started) have started, and what
/// those have. Most were in the job and are gone; what a program from the Microsoft Store starts is
/// not in it, and PowerShell can be one.
#[cfg(windows)]
fn end_below(mut parents: Vec<(u32, i64)>) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    let all = processes();
    while let Some((parent, since)) = parents.pop() {
        for (id, ..) in all.iter().filter(|p| p.1 == parent) {
            // An older one had another parent, whose number was given out again.
            let Some(at) = started(*id).filter(|at| *at >= since) else {
                continue;
            };
            parents.push((*id, at));
            // SAFETY: plain Win32 calls on a handle we own.
            unsafe {
                let process = OpenProcess(PROCESS_TERMINATE, 0, *id);
                if !process.is_null() {
                    TerminateProcess(process, 1);
                    CloseHandle(process);
                }
            }
        }
    }
}

/// When the process `id` started, in Unix milliseconds.
#[cfg(windows)]
fn started(id: u32) -> Option<i64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: plain Win32 calls on a handle we own; the times outlive the call.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return None;
        }
        let mut t: [FILETIME; 4] = std::mem::zeroed();
        let [at, end, kernel, user] = &mut t;
        let ok = GetProcessTimes(process, at, end, kernel, user);
        CloseHandle(process);
        // 100 ns steps since 1601.
        let steps = (i64::from(at.dwHighDateTime) << 32) | i64::from(at.dwLowDateTime);
        (ok != 0).then_some(steps / 10_000 - 11_644_473_600_000)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.job.is_null() {
            // SAFETY: closing our own handle; with KILL_ON_JOB_CLOSE this ends the tree.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.job) };
        }
        #[cfg(unix)]
        if !self.keep {
            self.kill();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use tokio::io::{AsyncBufReadExt as _, BufReader};

    use crate::store::now_ms;

    /// Runs `script`, which prints the id of the process it is about.
    async fn start(script: &str) -> (super::Tree, tokio::process::Child, i32) {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", script])
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true);
        super::prepare(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let tree = super::contain(&child);
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let id = lines.next_line().await.unwrap().unwrap();
        (tree, child, id.parse().unwrap())
    }

    /// Whether the process still runs a second from now at the latest.
    async fn runs(id: i32) -> bool {
        for _ in 0..20 {
            // SAFETY: signal 0 only asks whether the process is there.
            if unsafe { libc::kill(id, 0) } != 0 {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        true
    }

    #[tokio::test]
    async fn what_an_agent_started_ends_with_it() {
        let (tree, mut child, id) = start("sleep 60 >/dev/null & echo $!; wait").await;
        tree.kill();
        child.wait().await.unwrap();
        assert!(!runs(id).await);
        // The agent ended by itself, and only its tree is dropped.
        let (tree, mut child, id) = start("sleep 60 >/dev/null & echo $!").await;
        child.wait().await.unwrap();
        assert!(runs(id).await);
        drop(tree);
        assert!(!runs(id).await);
    }

    #[tokio::test]
    async fn sees_what_a_command_left_running() {
        let before = now_ms();
        let (helper, _a, _) = start("sleep 60 >/dev/null & echo $!; wait").await;
        let (left, _b, _) = start("(sleep 60 >/dev/null & echo $!); sleep 60").await;
        assert!(left.left_running(before, false) && !left.left_running(now_ms() + 5000, false));
        assert!(!helper.left_running(before, false) && helper.left_running(before, true));
    }

    #[test]
    fn reads_the_age_of_a_process() {
        let age = |s| super::age_ms(s).map(|ms| ms / 1000);
        assert_eq!((age("05"), age("01:05")), (Some(5), Some(65)));
        assert_eq!(age("2-03:00:01"), Some(2 * 86_400 + 3 * 3600 + 1));
        assert_eq!(age("?"), None);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::time::Duration;

    use bunshn_protocol::AgentPriority;

    use crate::store::now_ms;

    /// A shell a command left running counts, and so does a program without its parent. What
    /// was there before the first command does not.
    #[tokio::test]
    async fn sees_what_a_command_left_running() {
        let start = |line: &str| {
            let mut cmd = tokio::process::Command::new("cmd");
            cmd.args(["/c", line])
                .stdin(std::process::Stdio::piped())
                .kill_on_drop(true);
            let child = cmd.spawn().unwrap();
            (super::contain(&child), child)
        };
        let before = now_ms();
        let (helper, _a) = start("cmd /c pause >nul");
        let (shell, _b) = start("powershell -NoProfile -Command Start-Sleep 60");
        let (alone, mut c) = start("start /b cmd /c pause >nul");
        // `wait` closes the pipe, which `pause` reads.
        let _pipe = c.stdin.take();
        c.wait().await.unwrap();
        for _ in 0..100 {
            if shell.left_running(before, true) && helper.pids().len() > 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(shell.left_running(before, true) && alone.left_running(before, true));
        let name = shell.left_program(before, true).unwrap();
        assert!(name.eq_ignore_ascii_case("powershell.exe"), "{name}");
        assert!(!helper.left_running(before, true));
        assert!(!shell.left_running(before, false) && alone.left_running(before, false));
        let later = now_ms() + 5000;
        assert!(!shell.left_running(later, true) && !alone.left_running(later, true));
    }

    /// What a program from the Microsoft Store starts is not in the job. Neither is what a shell
    /// had started before it was put in one.
    #[tokio::test]
    async fn killing_the_tree_ends_what_is_outside_its_job() {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/c", "cmd /c pause >nul"])
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true);
        let child = cmd.spawn().unwrap();
        let shell = child.id().unwrap();
        let below = || {
            let is = |p: &(u32, u32, String)| p.1 == shell && p.2.eq_ignore_ascii_case("cmd.exe");
            super::processes().into_iter().find(is).map(|p| p.0)
        };
        let soon = async |done: &dyn Fn() -> bool| {
            for _ in 0..50 {
                if done() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            false
        };
        assert!(soon(&|| below().is_some()).await);
        let below = below().unwrap();
        let tree = super::contain(&child);
        assert_eq!(tree.pids(), [shell]);
        tree.kill();
        assert!(soon(&|| super::started(below).is_none()).await);
    }

    /// The priority classes of a shell in the tree `contain` makes and of what it starts.
    async fn classes(contain: fn(&tokio::process::Child) -> super::Tree) -> Vec<u32> {
        use tokio::io::AsyncWriteExt as _;
        // The line it waits for keeps the grandchild from starting before the tree is there.
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/c", "set /p go= & cmd /c pause >nul"])
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let tree = contain(&child);
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"go\r\n").await.unwrap();
        for _ in 0..600 {
            if tree.pids().len() > 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let pids = tree.pids();
        assert!(pids.len() > 1, "{pids:?}");
        pids.into_iter().map(class).collect()
    }

    fn class(id: u32) -> u32 {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: plain Win32 calls on a handle we own.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            let class = GetPriorityClass(process);
            CloseHandle(process);
            class
        }
    }

    /// End a shell on a terminal before the terminal closes: closing it on a shell that is still
    /// starting makes Windows show an error box (0xc0000142).
    fn end(child: &mut dyn portable_pty::Child) {
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// An agent and what it starts run at the priority chosen: at normal, the server's own. What
    /// the server or the user starts keeps the server's own priority.
    #[tokio::test]
    async fn only_agents_run_below_normal() {
        use windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS;
        // Normal, unless the tests themselves run in an agent's tree.
        let own = class(std::process::id());
        // Passed to `new`, not set: the setting is global, and tests run side by side.
        let below: fn(&tokio::process::Child) -> super::Tree =
            |c| super::new(c.raw_handle(), false, Some(AgentPriority::BelowNormal));
        for c in classes(below).await {
            assert_eq!(c, BELOW_NORMAL_PRIORITY_CLASS);
        }
        let normal: fn(&tokio::process::Child) -> super::Tree =
            |c| super::new(c.raw_handle(), false, Some(AgentPriority::Normal));
        for c in classes(normal).await {
            assert_eq!(c, own);
        }
        // A server's git call, and one that may leave something running.
        for c in classes(super::contain).await {
            assert_eq!(c, own);
        }
        let mut std = std::process::Command::new("cmd")
            .args(["/c", "pause"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let tree = super::contain_std(&std, false);
        assert_eq!(class(std.id()), own);
        drop(tree);
        std.wait().unwrap();
        // A terminal.
        let shell = portable_pty::CommandBuilder::new("cmd");
        let (_pty, mut child, _written) = crate::terminal::start(shell, 80, 24, |_| {}).unwrap();
        let _tree = super::contain_pty(&*child);
        assert_eq!(class(child.process_id().unwrap()), own);
        end(&mut *child);
    }

    /// A command an agent asked Bunshn to run is not held back like the agent, and may still
    /// lower its own priority.
    #[tokio::test]
    async fn a_command_run_for_an_agent_has_normal_priority() {
        use windows_sys::Win32::System::Threading::{
            IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_SET_INFORMATION,
            SetPriorityClass,
        };
        // As above: an outer job may hold the tests themselves below normal.
        let own = class(std::process::id());
        let shell = portable_pty::CommandBuilder::new("cmd");
        let (_pty, mut child, _written) = crate::terminal::start(shell, 80, 24, |_| {}).unwrap();
        let _tree = super::contain_pty_command(&*child);
        let id = child.process_id().unwrap();
        let given = class(id);
        assert!(given == NORMAL_PRIORITY_CLASS || given == own, "{given}");
        // SAFETY: plain Win32 calls on a handle we own.
        unsafe {
            let process = OpenProcess(PROCESS_SET_INFORMATION, 0, id);
            SetPriorityClass(process, IDLE_PRIORITY_CLASS);
            windows_sys::Win32::Foundation::CloseHandle(process);
        }
        assert_eq!(class(id), IDLE_PRIORITY_CLASS);
        end(&mut *child);
    }

    /// A grandchild started through `cmd.exe` dies with the tree.
    #[tokio::test]
    async fn killing_the_tree_ends_grandchildren() {
        use tokio::io::AsyncWriteExt as _;
        // The line it waits for keeps the grandchild from starting before the tree is there.
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/c", "set /p go= & ping -n 30 127.0.0.1 >nul"])
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let tree = super::contain(&child);
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"go\r\n").await.unwrap();
        // The ping of this tree, not any on the machine: other tests run theirs at the same time.
        let ping = || {
            let ids = tree.pids();
            super::processes()
                .into_iter()
                .find(|p| ids.contains(&p.0) && p.2.eq_ignore_ascii_case("PING.EXE"))
                .map(|p| p.0)
        };
        for _ in 0..600 {
            if ping().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let ping = ping().expect("no ping in the tree");
        let since = super::started(ping).expect("the ping has no start time");
        tree.kill();
        // Well before the ping ends by itself, so `cmd` is not waited for.
        // Its number may be given out again, to a process that started later.
        for _ in 0..50 {
            if super::started(ping) != Some(since) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the grandchild still runs");
    }
}

#[cfg(test)]
mod priority_tests {
    use bunshn_protocol::AgentPriority::{BelowNormal, Low, Normal};

    /// A child started as an agent is has the priority set, as the OS reports it.
    #[cfg(any(windows, unix))]
    #[tokio::test]
    async fn an_agent_is_started_at_the_priority_set() {
        const ALONE: &str = "BUNSHN_PRIORITY_TEST";
        // The setting is global, and other tests set it too: run in a process of its own.
        if std::env::var_os(ALONE).is_none() {
            let name = "job::priority_tests::an_agent_is_started_at_the_priority_set";
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && out.contains("1 passed"), "{out}");
            return;
        }
        let own = os_priority(std::process::id());
        for set in [Normal, BelowNormal, Low] {
            super::set_priority(set);
            #[cfg(windows)]
            let (mut cmd, want) = {
                use windows_sys::Win32::System::Threading::{
                    BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
                };
                let mut cmd = tokio::process::Command::new("cmd");
                cmd.args(["/c", "pause"]);
                let want = match set {
                    Normal => own,
                    BelowNormal => BELOW_NORMAL_PRIORITY_CLASS as i32,
                    Low => IDLE_PRIORITY_CLASS as i32,
                };
                (cmd, want)
            };
            // A nice value, added to the server's and at most 19.
            #[cfg(unix)]
            let (mut cmd, want) = {
                let mut cmd = tokio::process::Command::new("sleep");
                cmd.arg("30");
                let added = match set {
                    Normal => 0,
                    BelowNormal => 10,
                    Low => 19,
                };
                (cmd, (own + added).min(19))
            };
            cmd.stdin(std::process::Stdio::piped()).kill_on_drop(true);
            super::prepare_agent(&mut cmd);
            let child = cmd.spawn().unwrap();
            let _tree = super::contain_agent(&child);
            assert_eq!(os_priority(child.id().unwrap()), want, "{set:?}");
        }
    }

    #[cfg(windows)]
    fn os_priority(id: u32) -> i32 {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: plain Win32 calls on a handle we own.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            let class = GetPriorityClass(process);
            CloseHandle(process);
            class as i32
        }
    }

    #[cfg(unix)]
    fn os_priority(id: u32) -> i32 {
        // SAFETY: only reads the priority of a process.
        unsafe { libc::getpriority(libc::PRIO_PROCESS, id as _) }
    }

    #[test]
    fn each_priority_is_read_back_as_set() {
        for p in [Normal, BelowNormal, Low] {
            assert_eq!(super::from_u8(p as u8), p);
        }
    }
}
