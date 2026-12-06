//! A child's whole process tree, so killing an agent kills what it started. On Windows npm
//! harnesses are `.cmd` files run through `cmd.exe`: killing the child alone ends only
//! `cmd.exe` and leaves node (and its tools) running. The tree is a Job Object that kills its
//! processes when it is closed, so dropping a `Tree` (or the server dying) ends them too.
//! Elsewhere it does nothing; the child's own kill is used.

pub struct Tree {
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
}

// The job handle is a kernel handle, usable from any thread.
unsafe impl Send for Tree {}
unsafe impl Sync for Tree {}

/// Put `child` (and so everything it starts after this) in a new tree.
pub fn contain(child: &tokio::process::Child) -> Tree {
    #[cfg(windows)]
    return new(child.raw_handle());
    #[cfg(not(windows))]
    {
        let _ = child;
        Tree {}
    }
}

/// [`contain`] for a `std` child.
pub fn contain_std(child: &std::process::Child) -> Tree {
    #[cfg(windows)]
    return new(Some(std::os::windows::io::AsRawHandle::as_raw_handle(
        child,
    )));
    #[cfg(not(windows))]
    {
        let _ = child;
        Tree {}
    }
}

#[cfg(windows)]
fn new(child: Option<std::os::windows::io::RawHandle>) -> Tree {
    {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        // SAFETY: plain Win32 calls on handles we own; `info` outlives the call.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Tree { job };
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if let Some(h) = child {
                AssignProcessToJobObject(job, h);
            }
            Tree { job }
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
