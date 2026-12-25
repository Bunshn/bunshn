//! What the desktop and the phone show about updating another computer's server, from its
//! answers to `ClientMsg::Update`, so both say the same.

use std::time::Duration;

use bunshn_protocol::{PROTOCOL_VERSION, UpdateAsk, UpdateState, UpdateStep};

/// What is known of a server's updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Known {
    /// Its last answer.
    Answer(UpdateState),
    /// Released before `ClientMsg::Update`.
    TooOld,
    /// The last ask did not get through.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Ask(UpdateAsk),
    /// The release's page, for who updates it by hand.
    Open(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: &'static str,
    pub act: Act,
    /// What the user has to agree to first.
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub text: String,
    pub choices: Vec<Choice>,
}

/// A server's words are shown, not trusted: at most this much of them.
const WORDS: usize = 300;

/// The release page of a version that a server named, if it is one.
fn page(next: &str) -> Option<String> {
    let plain = |b: u8| b.is_ascii_digit() || b".-dev".contains(&b);
    (next.len() < 32 && next.bytes().all(plain))
        .then(|| format!("https://github.com/Bunshn/bunshn/releases/tag/v{next}"))
}

/// When to ask again, while the server is at it.
pub fn again(known: &Known) -> Option<Duration> {
    let Known::Answer(state) = known else {
        return None;
    };
    match state.step {
        UpdateStep::Downloading | UpdateStep::Restarting => Some(Duration::from_secs(2)),
        UpdateStep::Waiting => Some(Duration::from_secs(10)),
        _ => None,
    }
}

/// How many asks in a row may go unanswered while a server restarts.
const TRIES: u32 = 90;

/// Take in what an ask got. Gone for a while is what a restart looks like: what was known stays,
/// and `missed` counts. Returns when to ask again.
pub fn heard(kept: &mut Option<Known>, answer: Known, missed: &mut u32) -> Option<Duration> {
    let restarting = matches!(answer, Known::Failed(_))
        && kept.as_ref().and_then(again).is_some()
        && *missed < TRIES;
    if restarting {
        *missed += 1;
    } else {
        *missed = 0;
        *kept = Some(answer);
    }
    kept.as_ref().and_then(again)
}

/// `app` is what to call this client: "this app", "this phone". `None`: nothing to say.
pub fn view(known: &Known, app: &str) -> Option<View> {
    let say = |text: String| {
        Some(View {
            text,
            choices: Vec::new(),
        })
    };
    let state = match known {
        Known::Answer(state) => state,
        Known::TooOld => {
            return say("Too old to update from here: update it on that computer".into());
        }
        Known::Failed(why) => return say(format!("Could not ask it to update: {why}")),
    };
    let words: String = state.words.chars().take(WORDS).collect();
    let next: String = state.next.iter().flat_map(|n| n.chars().take(32)).collect();
    let behind = state
        .next_protocol
        .is_some_and(|p| p > PROTOCOL_VERSION)
        .then(|| format!("{app} must update too, or it cannot connect afterwards"));
    let out = match &behind {
        Some(behind) => format!("{next} is out · {behind}"),
        None => format!("{next} is out"),
    };
    let ask = |label, ask, confirm| Choice {
        label,
        act: Act::Ask(ask),
        confirm,
    };
    let now_confirm = [
        (!words.is_empty()).then(|| format!("This stops what is at work there: {words}.")),
        behind.as_ref().map(|b| format!("Afterwards {b}.")),
    ];
    let now_confirm: Vec<String> = now_confirm.into_iter().flatten().collect();
    let now_confirm = (!now_confirm.is_empty()).then(|| now_confirm.join(" "));
    let warned = behind.as_ref().map(|b| format!("After this update {b}."));
    let (text, choices) = match state.step {
        // Its newest is still too old for this client: only another line helps.
        UpdateStep::Newest if state.protocol < PROTOCOL_VERSION => {
            return say(
                "Nothing newer on its release line: install the other line on that computer".into(),
            );
        }
        UpdateStep::Newest => return None,
        UpdateStep::Available => (out, vec![ask("Update server", UpdateAsk::WhenIdle, warned)]),
        UpdateStep::Waiting => (
            format!("Waits until this ends: {words}"),
            vec![
                ask("Update now", UpdateAsk::Now, now_confirm),
                ask("Cancel", UpdateAsk::Cancel, None),
            ],
        ),
        UpdateStep::Downloading => (
            format!("Downloading {next}…"),
            vec![ask("Cancel", UpdateAsk::Cancel, None)],
        ),
        UpdateStep::Restarting => return say("Restarting…".into()),
        UpdateStep::ByHand => {
            let lead = if state.next.is_some() {
                out
            } else if state.protocol < PROTOCOL_VERSION {
                "It is too old for this version".into()
            } else {
                // Nothing to do there.
                return None;
            };
            let open = page(&next).map(|url| Choice {
                label: "Open its page",
                act: Act::Open(url),
                confirm: None,
            });
            (
                format!("{lead}. Update it on that computer: {words}"),
                open.into_iter().collect(),
            )
        }
        UpdateStep::Failed => (words, vec![ask("Try again", UpdateAsk::WhenIdle, warned)]),
    };
    Some(View { text, choices })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(step: UpdateStep) -> UpdateState {
        UpdateState {
            version: "0.5.0".into(),
            protocol: PROTOCOL_VERSION,
            next: Some("0.6.0".into()),
            next_protocol: Some(PROTOCOL_VERSION),
            step,
            words: "1 agent is working".into(),
        }
    }

    fn labels(v: &View) -> Vec<&str> {
        v.choices.iter().map(|c| c.label).collect()
    }

    #[test]
    fn warns_before_an_update_that_would_leave_this_app_behind() {
        let mut s = state(UpdateStep::Available);
        let v = view(&Known::Answer(s.clone()), "this app").unwrap();
        assert_eq!(
            (v.text.as_str(), v.choices[0].confirm.clone()),
            ("0.6.0 is out", None)
        );
        s.next_protocol = Some(PROTOCOL_VERSION + 1);
        let v = view(&Known::Answer(s), "this phone").unwrap();
        assert!(v.text.contains("this phone must update too"), "{}", v.text);
        assert!(v.choices[0].confirm.is_some());
    }

    #[test]
    fn update_now_names_what_it_stops() {
        let v = view(&Known::Answer(state(UpdateStep::Waiting)), "this app").unwrap();
        assert_eq!(labels(&v), ["Update now", "Cancel"]);
        let confirm = v.choices[0].confirm.as_deref().unwrap();
        assert!(confirm.contains("1 agent is working"), "{confirm}");
    }

    #[test]
    fn a_restart_that_is_silent_for_a_while_is_waited_out() {
        let mut kept = None;
        let mut missed = 0;
        let gone = || Known::Failed("gone".into());
        let restarting = Known::Answer(state(UpdateStep::Restarting));
        assert!(heard(&mut kept, restarting.clone(), &mut missed).is_some());
        for _ in 0..TRIES {
            assert!(heard(&mut kept, gone(), &mut missed).is_some());
            assert_eq!(kept.as_ref(), Some(&restarting));
        }
        assert_eq!(heard(&mut kept, gone(), &mut missed), None);
        assert_eq!(kept, Some(gone()));
    }

    #[test]
    fn says_nothing_when_up_to_date_and_never_opens_an_odd_link() {
        let mut s = state(UpdateStep::Newest);
        assert_eq!(view(&Known::Answer(s.clone()), "this app"), None);
        s.protocol = PROTOCOL_VERSION - 1;
        assert!(
            view(&Known::Answer(s), "this app")
                .unwrap()
                .text
                .contains("other line")
        );
        let mut s = state(UpdateStep::ByHand);
        let v = view(&Known::Answer(s.clone()), "this app").unwrap();
        assert_eq!(labels(&v), ["Open its page"]);
        s.next = Some("../../evil".into());
        let v = view(&Known::Answer(s), "this app").unwrap();
        assert!(v.choices.is_empty());
        let old = view(&Known::TooOld, "this app").unwrap();
        assert!(old.text.starts_with("Too old"));
    }
}
