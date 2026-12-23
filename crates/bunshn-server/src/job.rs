//! A child's whole process tree, so killing an agent kills what it started. On Windows npm
//! harnesses are `.cmd` files run through `cmd.exe`: killing the child alone ends only
//! `cmd.exe` and leaves node (and its tools) running. The tree is a Job Object that kills its
//! processes when it is closed, so dropping a `Tree` (or the server dying) ends them too.
//! Elsewhere it does nothing; the child's own kill is used.

use crate::store::now_ms;

pub struct Tree {
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
    /// When its child started, in Unix milliseconds.
    pub since: i64,
}

// The job handle is a kernel handle, usable from any thread.
unsafe impl Send for Tree {}
unsafe impl Sync for Tree {}

/// Put `child` (and so everything it starts after this) in a new tree.
pub fn contain(child: &tokio::process::Child) -> Tree {
    #[cfg(windows)]
    return new(child.raw_handle(), false);
    #[cfg(not(windows))]
    {
        let _ = child;
        Tree { since: now_ms() }
    }
}

/// [`contain`] for a `std` child. With `keep`, what it leaves running outlives the tree: only
/// [`Tree::kill`] ends that.
pub fn contain_std(child: &std::process::Child, keep: bool) -> Tree {
    #[cfg(windows)]
    return new(
        Some(std::os::windows::io::AsRawHandle::as_raw_handle(child)),
        keep,
    );
    #[cfg(not(windows))]
    {
        let _ = (child, keep);
        Tree { since: now_ms() }
    }
}

#[cfg(windows)]
fn new(child: Option<std::os::windows::io::RawHandle>, keep: bool) -> Tree {
    {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        let since = now_ms();
        // SAFETY: plain Win32 calls on handles we own; `info` outlives the call.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Tree { job, since };
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            if !keep {
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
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
            Tree { job, since }
        }
    }
}

impl Tree {
    /// End every process in the tree now.
    pub fn kill(&self) {
        #[cfg(windows)]
        if !self.job.is_null() {
            // SAFETY: a job handle we own.
            unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1) };
        }
    }

    /// Whether something still runs that a command left behind at `first` (Unix ms) or later,
    /// such as a development server: a process whose parent is gone (`&`, `Start-Process`) or,
    /// with `shells`, a shell. What the agent runs for itself is older or neither of the two.
    #[cfg(windows)]
    pub fn left_running(&self, first: i64, shells: bool) -> bool {
        const SHELLS: [&str; 4] = ["bash.exe", "sh.exe", "pwsh.exe", "powershell.exe"];
        let ours = self.pids();
        let (all, server) = (processes(), std::process::id());
        // The process starts a moment before its tool call is reported.
        let first = first - 1000;
        ours.iter().any(|id| match all.iter().find(|p| p.0 == *id) {
            Some((_, parent, name)) => {
                (shells && SHELLS.iter().any(|s| s.eq_ignore_ascii_case(name))
                    || (*parent != server && !ours.contains(parent)))
                    && started(*id).is_none_or(|at| at >= first)
            }
            // The list of processes could not be read: better a kept agent than a lost server.
            None => all.is_empty(),
        })
    }

    /// Off Windows the tree is not killed with the agent, so nothing is lost.
    #[cfg(not(windows))]
    pub fn left_running(&self, _first: i64, _shells: bool) -> bool {
        false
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
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::time::Duration;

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
        assert!(!helper.left_running(before, true));
        assert!(!shell.left_running(before, false) && alone.left_running(before, false));
        let later = now_ms() + 5000;
        assert!(!shell.left_running(later, true) && !alone.left_running(later, true));
    }

    /// A grandchild started through `cmd.exe` dies with the tree.
    #[tokio::test]
    async fn killing_the_tree_ends_grandchildren() {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let tree = super::contain(&child);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let pings = || {
            let out = std::process::Command::new("tasklist")
                .args(["/fi", "imagename eq PING.EXE"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout)
                .matches("PING.EXE")
                .count()
        };
        let before = pings();
        assert!(before >= 1);
        tree.kill();
        let _ = child.wait().await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(pings(), before - 1);
    }
}
