//! Which code blocks of the chat the user can run, and what then runs, the same on the desktop and
//! the phone. The text of a block can come from a file or a web page that an agent read.

use bunshn_protocol::{Run, SCRIPT_MAX, ScriptShell};

/// What a press of play on a code block runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub shell: ScriptShell,
    pub text: String,
}

/// What a press on a block labelled `lang` runs. `None`: it gets no button.
pub fn script_of(lang: &str, code: &str) -> Option<Script> {
    let lang = lang.split_whitespace().next()?.to_ascii_lowercase();
    // A lone `\r` stays, to be asked about. The line breaks at the end are not seen, and the
    // desktop and the phone do not get the same number of them.
    let code = code.replace("\r\n", "\n");
    let code = code.trim_end_matches('\n').to_owned();
    let (shell, text) = match lang.as_str() {
        "bash" | "shell" => (ScriptShell::Bash, code),
        "sh" => (ScriptShell::Sh, code),
        "zsh" => (ScriptShell::Zsh, code),
        "powershell" | "pwsh" | "ps1" => (ScriptShell::PowerShell, code),
        "cmd" | "bat" => (ScriptShell::Cmd, code),
        "console" => prompted(&code)?,
        _ => return None,
    };
    let fits = !text.trim().is_empty() && text.len() <= SCRIPT_MAX && !text.contains('\0');
    fits.then_some(Script { shell, text })
}

/// The commands of a `console` block: the lines that begin with a prompt, without it. The rest is
/// what they printed. `None` without any, or with prompts of different shells.
fn prompted(code: &str) -> Option<(ScriptShell, String)> {
    let mut shell = None;
    let mut commands = Vec::new();
    let mut lines = code.split('\n').peekable();
    while let Some(line) = lines.next() {
        let Some((its, command)) = prompt(line) else {
            continue;
        };
        // A command that goes on in the next line would take another one as its end.
        let next = lines.peek().copied().unwrap_or_default();
        if goes_on(its, command, next) {
            return None;
        }
        if shell.is_some_and(|s| s != its) {
            return None;
        }
        shell = Some(its);
        if !command.trim().is_empty() {
            commands.push(command);
        }
    }
    let shell = shell.filter(|_| !commands.is_empty())?;
    Some((shell, commands.join("\n")))
}

/// The command of a prompt line is not all of it: `next` belongs to it.
fn goes_on(shell: ScriptShell, command: &str, next: &str) -> bool {
    let mark = match shell {
        ScriptShell::PowerShell => '`',
        ScriptShell::Cmd => '^',
        _ => '\\',
    };
    let heredoc = shell == ScriptShell::Bash && command.contains("<<") && !command.contains("<<<");
    command.trim_end().ends_with(mark)
        || heredoc
        || next == ">"
        || next.starts_with("> ")
        || next.starts_with(">> ")
}

/// What stands before the `>` of a prompt is a folder, not a line of output that has a `>`.
fn folder(path: &str) -> bool {
    !path.ends_with([' ', '-']) && !path.contains(['<', '|', '"']) && path.matches(':').count() <= 1
}

/// The shell whose prompt `line` begins with, and what follows it.
fn prompt(line: &str) -> Option<(ScriptShell, &str)> {
    let after = |rest: &'_ str| rest.strip_prefix(' ').unwrap_or(rest).to_owned().len();
    let cut = |rest| {
        let len = after(rest);
        &rest[rest.len() - len..]
    };
    if let Some(rest) = line.strip_prefix("$ ") {
        return Some((ScriptShell::Bash, rest));
    }
    if let Some(rest) = line.strip_prefix("PS>") {
        return Some((ScriptShell::PowerShell, cut(rest)));
    }
    if let Some(at) = line.strip_prefix("PS ") {
        let (path, rest) = at.split_once('>')?;
        if !folder(path) {
            return None;
        }
        return Some((ScriptShell::PowerShell, cut(rest)));
    }
    let drive = line.as_bytes();
    if drive.len() > 3 && drive[0].is_ascii_alphabetic() && &drive[1..3] == b":\\" {
        let (path, rest) = line.split_once('>')?;
        if !folder(path) {
            return None;
        }
        return Some((ScriptShell::Cmd, cut(rest)));
    }
    None
}

/// A character that changes what runs without being seen, or how the text around it reads.
fn hidden(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// A word in angle brackets, such as `<name>`, `<your key>` or `<user@host>`.
fn placeholder(text: &str) -> bool {
    text.split('<').skip(1).any(|after| {
        let Some((inside, _)) = after.split_once('>') else {
            return false;
        };
        inside.starts_with(|c: char| c.is_alphabetic())
            // `cmd <in >out` redirects.
            && !inside.ends_with(' ')
            && inside
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '/' | '@' | ':'))
    })
}

/// Whether the user is asked before it runs, also where one press is enough otherwise.
pub fn doubtful(text: &str) -> bool {
    text.chars().any(hidden) || placeholder(text)
}

/// `text` with every hidden character written out, to be shown before it runs.
pub fn revealed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match hidden(c) {
            true => out.push_str(&format!("\u{27e8}U+{:04X}\u{27e9}", u32::from(c))),
            false => out.push(c),
        }
    }
    out
}

/// The script that made `run`, to run it again; `None` for a command or an action.
pub fn script_of_run(run: &Run) -> Option<Script> {
    let name = run.action.as_deref()?;
    let shell = ScriptShell::ALL
        .into_iter()
        .find(|s| s.run_name() == name)?;
    let text = run.command.clone();
    Some(Script { shell, text })
}

/// How the last run of a script went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Running,
    Done,
    Failed(i32),
    /// Somebody stopped it.
    Stopped,
}

/// The last run of `script` among a thread's runs, and how it is.
pub fn run_of(runs: &[Run], script: &Script) -> Option<(u64, RunState)> {
    let name = Some(script.shell.run_name());
    let run = runs
        .iter()
        .rev()
        .find(|r| r.action.as_deref() == name && r.command == script.text)?;
    let state = match (run.ended_at, run.code) {
        (None, _) => RunState::Running,
        (_, Some(0)) => RunState::Done,
        (_, Some(code)) => RunState::Failed(code),
        (_, None) => RunState::Stopped,
    };
    Some((run.id, state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ScriptShell::*;

    #[test]
    fn a_block_gets_a_button_by_its_label() {
        for (lang, shell) in [
            ("bash", Bash),
            ("Shell", Bash),
            ("sh", Sh),
            ("zsh", Zsh),
            ("powershell", PowerShell),
            ("pwsh title=x", PowerShell),
            ("ps1", PowerShell),
            ("cmd", Cmd),
            ("bat", Cmd),
        ] {
            assert_eq!(
                script_of(lang, "echo hi").map(|s| s.shell),
                Some(shell),
                "{lang}"
            );
        }
        for lang in ["", "rust", "python", "text", "bashful"] {
            assert_eq!(script_of(lang, "echo hi"), None, "{lang}");
        }
        assert_eq!(script_of("bash", "  \n"), None);
        let text = "a 'b' \"$c\" \\\\ d\r\n\techo";
        assert_eq!(
            script_of("sh", text).unwrap().text,
            "a 'b' \"$c\" \\\\ d\n\techo"
        );
    }

    #[test]
    fn a_console_block_runs_only_its_prompted_lines() {
        let run = |code| script_of("console", code).map(|s| (s.shell, s.text));
        let bash = "$ echo $HOME\n/home/x\n$ ls\n a $ b\n\n> more";
        assert_eq!(run(bash), Some((Bash, "echo $HOME\nls".into())));
        let ps = "PS> dir\nPS C:\\a b> echo 1>2\noutput";
        assert_eq!(run(ps), Some((PowerShell, "dir\necho 1>2".into())));
        assert_eq!(run("C:\\a>dir /b\nfile"), Some((Cmd, "dir /b".into())));
        assert_eq!(run("total 4\ndrwx"), None, "no prompt");
        assert_eq!(run("$ a\nPS> b"), None, "two shells");
        assert_eq!(run("$ \nPS C:\\"), None);
        for code in [
            "$ rm -rf build \\\n> --dry-run\n$ ls",
            "$ rm -rf build \\\n  --dry-run",
            "$ echo 'a\n> b'",
            "$ cat <<EOF\nx\nEOF",
            "PS> rm a `\n>> -WhatIf",
            "C:\\a>del x ^\n/p",
            "C:\\src\\a.exe -> C:\\dst\\a.exe",
            "C:\\a.cpp(3): error: x > y",
        ] {
            assert_eq!(run(code), None, "{code}");
        }
    }

    #[test]
    fn hidden_characters_and_placeholders_are_asked_about() {
        for c in [
            '\r',
            '\u{1b}',
            '\u{200b}',
            '\u{202e}',
            '\u{2066}',
            '\u{feff}',
            '\u{fe0f}',
            '\u{e0041}',
        ] {
            let text = format!("echo a{c}b");
            assert!(doubtful(&text), "{c:?}");
            assert_eq!(
                revealed(&text),
                format!("echo a\u{27e8}U+{:04X}\u{27e9}b", u32::from(c))
            );
        }
        for text in [
            "git checkout <branch>",
            "curl -H <your key>",
            "cd <path-to.repo>",
            "cat <path/to/file>",
            "ssh <user@host>",
            "docker run <name:tag>",
        ] {
            assert!(doubtful(text), "{text}");
        }
        for text in [
            "a\n\tb",
            "sort < in > out",
            "cat <<EOF > f",
            "x <in >out",
            "[ 1 -lt 2 ]",
            "é 👍",
        ] {
            assert!(!doubtful(text), "{text}");
        }
    }

    #[test]
    fn the_button_says_how_the_last_run_went() {
        let script = script_of("bash", "make").unwrap();
        let run = |id, ended_at, code, action: &str| Run {
            id,
            command: "make".into(),
            started_at: 0,
            ended_at,
            code,
            last_line: String::new(),
            action: Some(action.into()),
            setup: false,
        };
        let mine = |id, at, code| run(id, at, code, "bash script");
        let of = |runs: &[Run]| run_of(runs, &script);
        assert_eq!(of(&[run(1, None, None, "sh script")]), None);
        assert_eq!(of(&[mine(1, None, None)]), Some((1, RunState::Running)));
        let both = [mine(1, Some(1), Some(0)), mine(2, Some(2), Some(3))];
        assert_eq!(of(&both), Some((2, RunState::Failed(3))));
        assert_eq!(of(&both[..1]), Some((1, RunState::Done)));
        assert_eq!(of(&[mine(1, Some(1), None)]), Some((1, RunState::Stopped)));
        assert_eq!(script_of_run(&mine(1, None, None)), Some(script.clone()));
        assert_eq!(script_of_run(&run(1, None, None, "Test")), None);
    }
}
