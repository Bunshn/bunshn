//! Comments on lines of code, and what is said about something else on the screen. They travel in
//! the text of a message as `bunshn_client::review` writes them, and are kept and synced with it:
//! a comment made here is there on the computer too.

use bunshn_client::review::{Comment, join, split};
use bunshn_protocol::{MessageTo, ThreadId};

use crate::model::State;
use crate::{Core, CoreError, ELSEWHERE, Inner, Polish, attach, failed, lock, waiting};

/// A comment, as it is drawn.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Remark {
    /// "sync.rs:12", or the address of a web page that printed `code`.
    pub place: String,
    pub code: Vec<String>,
    pub text: String,
}

/// What is on the screen while the user speaks.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum About {
    /// A line of a file that was changed.
    Line {
        path: String,
        number: u32,
        /// It went out: the number is of the file before.
        old: bool,
        /// With its ` `, `+` or `-`.
        code: String,
    },
    /// Something else, in words: "the command “npm run dev”".
    Thing { what: String },
}

fn remark(c: Comment) -> Remark {
    let name = c.path.rsplit('/').next().unwrap_or_default();
    Remark {
        place: match c.page {
            true => c.path.clone(),
            false => format!("{name}:{}", c.lines()),
        },
        code: c.code,
        text: c.text,
    }
}

/// What was typed of a message, and its comments to draw.
pub fn apart(text: &str) -> (String, Vec<Remark>) {
    let (typed, comments) = split(text);
    (typed, comments.into_iter().map(remark).collect())
}

/// `typed` in place of what was typed in `whole`, whose comments stay.
pub fn retyped(whole: &str, typed: &str) -> String {
    join(typed, &split(whole).1)
}

/// `words` behind what is typed in `whole`.
pub fn and_said(whole: &str, words: &str) -> String {
    let (typed, comments) = split(whole);
    let typed = match typed.trim_end() {
        "" => words.to_owned(),
        typed => format!("{typed} {words}"),
    };
    join(&typed, &comments)
}

/// Nothing is typed in `whole`; it may have comments.
pub fn untyped(whole: &str) -> bool {
    split(whole).0.trim().is_empty()
}

impl State {
    /// The comments in the message box of `to`.
    pub fn remarks(&self, to: &MessageTo) -> Vec<Remark> {
        apart(&self.typed(to).text).1
    }
}

impl Inner {
    /// The words about something on the screen are there. A comment waits in the message box for
    /// the others and for the user to send them; the rest goes as what is said in the chat does.
    fn said_about(&mut self, to: &MessageTo, about: About, words: &str, send: bool, cut: u64) {
        if words.is_empty() {
            return;
        }
        match about {
            About::Thing { what } => self.said(to, &format!("About {what}: {words}"), send, cut),
            About::Line {
                path,
                number,
                old,
                code,
            } => {
                let now = self.state.typed(to);
                let (typed, mut comments) = split(&now.text);
                comments.push(Comment {
                    text: words.to_owned(),
                    ..Comment::new(&path, number..=number, old, vec![code])
                });
                // It does not go by itself any more.
                self.state.waits.remove(to);
                self.rewrite(to, join(&typed, &comments));
            }
        }
    }

    /// The message box of `to` gets another text, which was not typed in it.
    fn rewrite(&mut self, to: &MessageTo, text: String) {
        let now = self.state.typed(to);
        let setup = self.state.setup_to_keep(to);
        self.state
            .put(bunshn_protocol::Unsent { text, setup, ..now });
        self.save();
    }
}

#[uniffi::export]
impl Core {
    /// Write down what was said in the thread `thread_id` about something on the screen. With
    /// `send` it is sent at once as in `dictate`, unless it is a comment.
    pub async fn dictate_about(
        &self,
        thread_id: String,
        about: About,
        pcm: Vec<u8>,
        polish: Polish,
        custom: String,
        send: bool,
    ) -> Result<(), CoreError> {
        let to = MessageTo::Thread(ThreadId(thread_id));
        let (on, provider, cut) = {
            let me = lock(&self.inner);
            (me.computer.clone(), me.state.provider(&to), attach::tick())
        };
        let said = self.transcribe(provider, &on, pcm, polish, &custom).await?;
        {
            let mut me = lock(&self.inner);
            if me.computer != on {
                return Err(failed(ELSEWHERE));
            }
            me.said_about(&to, about, said.trim(), send, cut);
            waiting::push(&self.inner, &mut me);
        }
        self.listener.changed();
        Ok(())
    }

    /// Take a comment out of the open chat's message box, by its place in `Chat::remarks`.
    pub fn drop_remark(&self, at: u32) {
        let mut me = lock(&self.inner);
        let Some(to) = me.state.open.clone() else {
            return;
        };
        let (typed, mut comments) = split(&me.state.typed(&to).text);
        if (at as usize) < comments.len() {
            comments.remove(at as usize);
            me.rewrite(&to, join(&typed, &comments));
        }
        drop(me);
        self.listener.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Item;
    use crate::tests::Phone;

    fn line(number: u32) -> About {
        About::Line {
            path: "src/sync.rs".into(),
            number,
            old: false,
            code: "+let a = 1;".into(),
        }
    }

    fn say(phone: &Phone, about: About, words: &str, send: bool) {
        let to = MessageTo::Thread(ThreadId("a".into()));
        lock(&phone.core.inner).said_about(&to, about, words, send, attach::tick());
    }

    #[test]
    fn a_comment_waits_in_the_message_box_beside_what_is_typed() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.core.typed("Look at these".into());
        say(&phone, line(12), "Why one?", true);
        say(&phone, line(14), "And this?", true);
        let places = |phone: &Phone| {
            let all = phone.chat().remarks.into_iter();
            all.map(|r| (r.place, r.text)).collect::<Vec<_>>()
        };
        let both = [("sync.rs:12", "Why one?"), ("sync.rs:14", "And this?")];
        let both = both.map(|(a, b)| (a.to_owned(), b.to_owned()));
        assert_eq!(places(&phone), both);
        // The box has only what is typed, and typing keeps them.
        assert_eq!(phone.core.text(), "Look at these");
        phone.core.typed("Look".into());
        assert_eq!(places(&phone), both);
        phone.core.drop_remark(0);
        assert_eq!(places(&phone), both[1..]);
        assert_eq!(phone.core.text(), "Look");
        phone.core.drop_remark(7);
        assert_eq!(places(&phone).len(), 1);
    }

    #[test]
    fn what_is_said_then_goes_with_the_comments() {
        let whole = and_said(
            &join("", &[Comment::new("a.rs", 1..=1, false, vec![])]),
            "Fix it",
        );
        assert!(whole.starts_with("Fix it\n\n<review-comments>"));
        assert_eq!(apart(&and_said(&whole, "now")).0, "Fix it now");
        assert!(untyped(&retyped(&whole, " ")));
    }

    #[test]
    fn a_sent_comment_is_drawn_as_one() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let c = Comment {
            text: "Why?".into(),
            ..Comment::new("src/a.rs", 3..=4, false, vec!["+x".into()])
        };
        phone.user_says("a", &join("Fix these", &[c]));
        let items = phone.items();
        let Some(Item::User { text, remarks, .. }) = items.last() else {
            panic!("{items:?}")
        };
        assert_eq!(text, "Fix these");
        assert_eq!(remarks[0].place, "a.rs:3-4");
        assert_eq!(remarks[0].code, ["+x"]);
    }

    #[test]
    fn what_is_said_about_something_else_names_it() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let what = "the command “npm run dev”".to_owned();
        say(&phone, About::Thing { what }, "why does it stop?", false);
        let want = "About the command “npm run dev”: why does it stop?";
        assert_eq!(phone.core.text(), want);
    }
}
