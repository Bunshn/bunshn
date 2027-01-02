//! What the open thread has used, in the words of the computer's Usage card (`bunshn-desktop`
//! `context.rs`).

use bunshn_client::words::{cost, tokens};

use crate::log::Log;

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Used {
    /// How full the model's context is after the last turn, if its harness says.
    pub context: Option<Context>,
    /// "$0.42"; "" if the harness names no price.
    pub cost: String,
    /// "18.9k", all turns together, what was read from the cache included.
    pub input: String,
    pub output: String,
    /// How many turns that is.
    pub turns: u32,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Context {
    /// "48.2k of 200k".
    pub words: String,
    /// From 0 to 100.
    pub percent: u32,
}

impl Log {
    /// `None` until a turn has ended that says what it used.
    pub fn used(&self) -> Option<Used> {
        let last = self.usages().next_back()?;
        let (mut input, mut output, mut usd, mut turns) = (0u64, 0u64, 0., 0);
        for u in self.usages() {
            input = input.saturating_add(u.input_tokens);
            output = output.saturating_add(u.output_tokens);
            usd += u.cost_usd;
            turns += 1;
        }
        let window = last.context_window.filter(|w| *w > 0);
        let context = last.context_used.zip(window).filter(|_| !self.cleared());
        let context = context.map(|(used, window)| Context {
            words: format!("{} of {}", tokens(used), tokens(window)),
            percent: (used as f64 / window as f64 * 100.).clamp(0., 100.).round() as u32,
        });
        Some(Used {
            context,
            cost: if usd > 0. { cost(usd) } else { String::new() },
            input: tokens(input),
            output: tokens(output),
            turns,
        })
    }
}
