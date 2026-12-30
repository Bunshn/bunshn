//! Play on a shell block of a reply: the user's press runs it on a terminal of its own on the
//! computer (`Request::RunScript`). Which blocks and what runs is in `bunshn_client::script`; the
//! phone asks once before every run, showing the script.

use bunshn_client::script::{RunState, revealed, run_of, script_of};
use bunshn_protocol::{Request, Response, ThreadId};

use crate::{Core, CoreError, failed, lock};

/// The play button of a code block.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Play {
    /// What kind of script, such as "bash script".
    pub kind: String,
    /// What runs, with hidden characters written out: to be shown before it does.
    pub shown: String,
    pub state: PlayState,
}

/// How its last run went.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum PlayState {
    /// None is known, or it was stopped.
    Ready,
    Running {
        run: u64,
    },
    Done,
    Failed {
        code: i32,
    },
}

#[uniffi::export]
impl Core {
    /// The button of a block labelled `language` in the thread `thread_id`; `None`: it has none.
    pub fn play(&self, thread_id: String, language: String, code: String) -> Option<Play> {
        let script = script_of(&language, &code)?;
        let me = lock(&self.inner);
        if me.runs_scripts != Some(me.conn) {
            return None;
        }
        let runs = me.state.commands.of(&ThreadId(thread_id));
        let state = match run_of(runs, &script) {
            None | Some((_, RunState::Stopped)) => PlayState::Ready,
            Some((run, RunState::Running)) => PlayState::Running { run },
            Some((_, RunState::Done)) => PlayState::Done,
            Some((_, RunState::Failed(code))) => PlayState::Failed { code },
        };
        Some(Play {
            kind: script.shell.run_name().to_owned(),
            shown: revealed(&script.text),
            state,
        })
    }

    /// The user pressed play and said yes: run it, and give the number of its command.
    pub async fn run_script(
        &self,
        thread_id: String,
        language: String,
        code: String,
    ) -> Result<u64, CoreError> {
        let script = script_of(&language, &code).ok_or_else(|| failed("This cannot be run"))?;
        let thread = ThreadId(thread_id);
        let req = Request::RunScript {
            thread_id: thread.clone(),
            shell: script.shell,
            script: script.text,
        };
        let Response::Runs(runs) = self.ask(req).await? else {
            return Err(failed("Unexpected answer"));
        };
        let run = runs.into_iter().next();
        let run = run.ok_or_else(|| failed("Unexpected answer"))?;
        let id = run.id;
        lock(&self.inner).state.commands.started(&thread, run);
        Ok(id)
    }
}
