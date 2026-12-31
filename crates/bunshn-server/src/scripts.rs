//! A script of the chat that the user pressed play on (`Runs::begin_script`): which program runs
//! it, and how it gets it. The script is written to a file of its own, so that no command line is
//! made from its text and no quoting can change it.

use std::{
    ffi::OsString,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use bunshn_protocol::ScriptShell;
use portable_pty::CommandBuilder;

/// Holds the script's path for PowerShell.
const PATH_VAR: &str = "BUNSHN_SCRIPT";

pub struct Script {
    pub shell: ScriptShell,
    /// The full path of the shell (`find`).
    pub program: PathBuf,
}

/// The file of a script, removed when dropped.
pub struct File(PathBuf);

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Script {
    /// What runs `text`, with the file it reads, which must live as long as it does.
    #[allow(clippy::disallowed_methods)]
    pub fn command(&self, text: &str) -> anyhow::Result<(CommandBuilder, File)> {
        let (ext, body) = match self.shell {
            ScriptShell::Bash | ScriptShell::Sh | ScriptShell::Zsh => ("sh", format!("{text}\n")),
            ScriptShell::PowerShell => {
                let exit = crate::runs::POWERSHELL_EXIT;
                ("ps1", format!("{text}\n{exit}\n"))
            }
            // Batch files want CRLF: with LF alone, labels are missed.
            ScriptShell::Cmd => ("cmd", format!("{}\r\n", text.replace('\n', "\r\n"))),
        };
        // The space makes the path quoted, which `cmd` needs for one with `&` in it.
        let name = format!("bunshn script {}.{ext}", uuid::Uuid::new_v4().simple());
        let path = std::env::temp_dir().join(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut out = options.open(&path).context("writing the script")?;
        let file = File(path);
        out.write_all(body.as_bytes())
            .context("writing the script")?;
        let mut cmd = CommandBuilder::new(&self.program);
        match self.shell {
            ScriptShell::Bash | ScriptShell::Sh | ScriptShell::Zsh => cmd.arg(&file.0),
            // Not `-File`, which the execution policy of Windows forbids by default.
            ScriptShell::PowerShell => {
                cmd.env(PATH_VAR, &file.0);
                let read =
                    format!("& ([scriptblock]::Create([IO.File]::ReadAllText($env:{PATH_VAR})))");
                cmd.args(["-NoLogo", "-NoProfile", "-Command", &read]);
            }
            // The file is UTF-8.
            ScriptShell::Cmd => {
                // By its full path: `cmd` looks in the thread's folder first.
                let chcp = "%SystemRoot%\\System32\\chcp.com";
                cmd.args(["/d", "/c", chcp, "65001", ">nul", "&", "call"]);
                cmd.arg(&file.0);
            }
        }
        Ok((cmd, file))
    }
}

/// The program of this kind of shell on this computer, or why there is none. Never one of another
/// kind.
pub fn find(shell: ScriptShell) -> Result<PathBuf, String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = if cfg!(windows) {
        let windows = std::env::var_os("SystemRoot").map(PathBuf::from);
        let system = |file: &str| {
            let at = windows.as_ref().map(|w| w.join("System32").join(file));
            at.filter(|p| p.is_file())
        };
        match shell {
            // Git Bash. Never `bash.exe` from `PATH`, which may be WSL's.
            ScriptShell::Bash | ScriptShell::Zsh => git_shell("bash.exe", &path),
            ScriptShell::Sh => git_shell("sh.exe", &path),
            ScriptShell::PowerShell => on_path("pwsh.exe", &path)
                .or_else(|| system("WindowsPowerShell\\v1.0\\powershell.exe")),
            ScriptShell::Cmd => system("cmd.exe"),
        }
    } else {
        match shell {
            ScriptShell::Bash => on_path("bash", &path),
            ScriptShell::Sh => on_path("sh", &path),
            ScriptShell::Zsh => on_path("zsh", &path),
            ScriptShell::PowerShell => on_path("pwsh", &path),
            ScriptShell::Cmd => None,
        }
    };
    found.ok_or_else(|| {
        let name = match shell {
            ScriptShell::Bash | ScriptShell::Sh | ScriptShell::Zsh if cfg!(windows) => "Git Bash",
            ScriptShell::Bash => "bash",
            ScriptShell::Sh => "sh",
            ScriptShell::Zsh => "zsh",
            ScriptShell::PowerShell => "PowerShell",
            ScriptShell::Cmd => "cmd",
        };
        format!("{name} is not installed on the computer this thread runs on")
    })
}

/// The first `file` in a full folder of `path`: one in the thread's folder is never taken.
fn on_path(file: &str, path: &OsString) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(file))
        .find(|p| p.is_file())
}

/// `file` of Git for Windows: from where `git.exe` is, else where its installer puts it.
fn git_shell(file: &str, path: &OsString) -> Option<PathBuf> {
    let installed = [
        ("ProgramFiles", "Git"),
        ("ProgramFiles(x86)", "Git"),
        ("LOCALAPPDATA", "Programs\\Git"),
    ];
    let installed = installed
        .iter()
        .filter_map(|(var, dir)| Some(PathBuf::from(std::env::var_os(var)?).join(dir)));
    // `git.exe` is in `cmd`, `bin` or `mingw64\bin` of its folder.
    let by_git = on_path("git.exe", path);
    let by_git = by_git
        .iter()
        .flat_map(|git| git.ancestors().skip(2).take(2));
    by_git
        .map(Path::to_owned)
        .chain(installed)
        .filter(|root| root.join("cmd\\git.exe").is_file())
        .map(|root| root.join("bin").join(file))
        .find(|p| p.is_file())
}
