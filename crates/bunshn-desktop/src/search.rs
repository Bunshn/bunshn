//! The search over the messages of every thread, on every connected computer
//! (`Request::Search`), as the palette and the sidebar show it: by thread, each with the lines
//! that match.

use std::cmp::Reverse;
use std::collections::HashSet;

use bunshn_protocol::{
    Request, Response, Role, SearchResults, Snippet, Thread, ThreadHits, ThreadId, ThreadPart,
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::theme::Palette;

/// Who shows the results.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Palette,
    Sidebar,
}

#[derive(Default)]
pub(crate) struct Lookup {
    pub(crate) query: String,
    /// Grows with every change of the query.
    no: u64,
    /// What was found. Until the first answer to a new query, what the last one found.
    found: SearchResults,
    stale: bool,
    /// The computers that have not answered, or 1 while typing goes on.
    waiting: usize,
}

impl Lookup {
    pub(crate) fn waiting(&self) -> bool {
        self.waiting > 0
    }

    /// What there is to say about results that are not complete.
    pub(crate) fn note(&self) -> Option<&'static str> {
        match &self.found {
            f if f.indexing => Some("Still indexing older messages"),
            f if f.more => Some("Only the newest matches"),
            _ => None,
        }
    }
}

/// One line of a thread in the results: where it leads and what it says.
pub(crate) struct Line<'a> {
    /// The message to go to; none for the thread itself.
    pub(crate) message: Option<i64>,
    pub(crate) glyph: &'static str,
    pub(crate) snippet: &'a Snippet,
    pub(crate) at: Option<i64>,
}

/// Its lines; the title is not one, as it heads them.
pub(crate) fn lines(hits: &ThreadHits) -> impl Iterator<Item = Line<'_>> {
    let about = hits.about.iter().filter_map(|a| {
        let glyph = match a.part {
            ThreadPart::Title => return None,
            ThreadPart::PullRequest => "git-pull-request",
            ThreadPart::Branch => "git-branch",
            ThreadPart::Project => "folder-git-2",
        };
        Some(Line {
            message: None,
            glyph,
            snippet: &a.snippet,
            at: None,
        })
    });
    about.chain(hits.messages.iter().map(|m| Line {
        message: Some(m.id),
        glyph: if m.role == Role::User { "user" } else { "bot" },
        snippet: &m.snippet,
        at: Some(m.created_at),
    }))
}

/// A single letter finds too much, unless it is a whole word, as in Chinese or Japanese.
fn enough(query: &str) -> bool {
    query.chars().count() > 1 || !query.is_ascii()
}

/// A snippet that has its first match within `lead` characters, for a narrow place.
pub(crate) fn near(s: &Snippet, lead: usize) -> Snippet {
    let first = s.marks.first().map_or(0, |m| m.0 as usize);
    let from = s.text[..first].char_indices().rev().take(lead).last();
    let from = from.map_or(first, |(i, _)| i);
    if from <= '…'.len_utf8() {
        return s.clone();
    }
    // From the start of a word, if one starts there.
    let from = s.text[from..first].find(' ').map_or(from, |i| from + i + 1);
    let by = |at: u32| at - from as u32 + '…'.len_utf8() as u32;
    Snippet {
        text: format!("…{}", &s.text[from..]),
        marks: s.marks.iter().map(|&(a, b)| (by(a), by(b))).collect(),
    }
}

/// A snippet with its matches in the colour that the palette marks them with.
pub(crate) fn marked(pal: &Palette, s: &Snippet) -> StyledText {
    let style = HighlightStyle {
        color: Some(pal.primary),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let marks = s
        .marks
        .iter()
        .map(|&(a, b)| (a as usize..b as usize, style));
    StyledText::new(s.text.clone()).with_highlights(marks)
}

impl BunshnApp {
    pub(crate) fn lookup(&self, place: Place) -> &Lookup {
        &self.lookups[place as usize]
    }

    /// Search for what is typed, once typing pauses.
    pub(crate) fn look_up(&mut self, place: Place, query: &str, cx: &mut Context<Self>) {
        let query = query.trim();
        let l = &mut self.lookups[place as usize];
        if l.query == query {
            return;
        }
        l.query = query.to_owned();
        l.no += 1;
        let no = l.no;
        if !enough(query) {
            l.found = SearchResults::default();
            l.waiting = 0;
            return cx.notify();
        }
        l.waiting = 1;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::find::PAUSE).await;
            this.update(cx, |app, cx| app.ask_all(place, no, cx)).ok();
        })
        .detach();
    }

    fn ask_all(&mut self, place: Place, no: u64, cx: &mut Context<Self>) {
        let l = &mut self.lookups[place as usize];
        if l.no != no {
            return;
        }
        let ask = Request::Search {
            query: l.query.clone(),
        };
        let envs = self.envs.iter().filter(|e| e.connected());
        let answers: Vec<_> = envs.filter_map(|e| e.dispatch(ask.clone())).collect();
        l.waiting = answers.len();
        l.stale = true;
        if answers.is_empty() {
            l.found = SearchResults::default();
        }
        for rx in answers {
            cx.spawn(async move |this, cx| {
                let reply = rx.recv().await;
                this.update(cx, |app, cx| {
                    if app.lookup(place).no != no {
                        return;
                    }
                    let found = match reply {
                        Ok(Ok(Response::Search(found))) => found,
                        Ok(Err(e)) => {
                            app.error = Some(e);
                            SearchResults::default()
                        }
                        _ => SearchResults::default(),
                    };
                    app.found(place, found);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Put what one computer found with what the others did.
    fn found(&mut self, place: Place, new: SearchResults) {
        let l = &mut self.lookups[place as usize];
        l.waiting = l.waiting.saturating_sub(1);
        if std::mem::take(&mut l.stale) {
            l.found = SearchResults::default();
        }
        l.found.more |= new.more;
        l.found.indexing |= new.indexing;
        l.found.threads.extend(new.threads);
    }

    /// The threads found, without those that `listed` shows already for no more than their title.
    pub(crate) fn finds(
        &self,
        place: Place,
        listed: &HashSet<ThreadId>,
    ) -> Vec<(&Thread, &ThreadHits)> {
        let found = &self.lookup(place).found.threads;
        let known = found.iter().filter_map(|hits| {
            let t = self.threads.iter().find(|t| t.id == hits.thread_id)?;
            (lines(hits).next().is_some() || !listed.contains(&t.id)).then_some((t, hits))
        });
        let mut all: Vec<_> = known.collect();
        // What a thread is called first, then the newest message; the name of a project last, as
        // all its threads have it.
        all.sort_by_key(|(t, hits)| {
            let newest = hits.messages.iter().map(|m| m.created_at).max();
            let rank = match &hits.about {
                Some(a) if a.part != ThreadPart::Project => 0,
                _ if newest.is_some() => 1,
                _ => 2,
            };
            (rank, Reverse(newest.unwrap_or(t.updated_at)))
        });
        all
    }

    /// The project of a thread, and its computer when there are several, as the sidebar has them.
    pub(crate) fn home_of(&self, t: &Thread) -> (Option<&str>, Option<&str>) {
        let project = self.project(&t.project_id);
        let named = project.filter(|p| p.main_thread().is_some());
        let env = (self.envs.len() > 1).then(|| self.env_of_project(&t.project_id));
        (
            named.map(|p| p.name.as_str()),
            env.map(|e| e.cfg.name.as_str()),
        )
    }
}

#[cfg(test)]
mod tests {
    // The one that `gpui_kit::test` writes, not itself.
    use core::prelude::v1::test;

    use super::*;
    use bunshn_client::find;
    use bunshn_protocol::{AboutHit, MessageHit};
    use gpui_kit::TestAppContext;

    #[test]
    fn a_narrow_place_starts_close_to_the_match() {
        let long = "one two three four five six seven needle and more";
        let s = find::snippet(long, &find::terms("needle"));
        let short = near(&s, 12);
        assert_eq!(short.text, "…six seven needle and more");
        let (a, b) = short.marks[0];
        assert_eq!(&short.text[a as usize..b as usize], "needle");
        assert_eq!(near(&s, 200), s);
        assert!(enough("ab") && enough("検") && !enough("a"));
    }

    fn hits(id: &str, at: Option<i64>, about: Option<ThreadPart>) -> ThreadHits {
        let snippet = Snippet {
            text: "needle".into(),
            marks: vec![(0, 6)],
        };
        let message = |created_at| MessageHit {
            id: created_at,
            role: Role::User,
            created_at,
            snippet: snippet.clone(),
        };
        ThreadHits {
            thread_id: ThreadId(id.into()),
            about: about.map(|part| AboutHit {
                part,
                snippet: snippet.clone(),
            }),
            messages: at.map(message).into_iter().collect(),
        }
    }

    #[gpui_kit::test]
    fn what_every_computer_found_is_one_list(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        app.update(cx, |app, _| {
            app.threads = (1..6).map(crate::drawn::working).collect();
            let l = &mut app.lookups[Place::Palette as usize];
            (l.waiting, l.stale) = (2, true);
            l.found.threads = vec![hits("t5", Some(9), None)];
            let here = vec![
                hits("t1", Some(10), None),
                hits("t2", None, Some(ThreadPart::Project)),
                hits("t3", None, Some(ThreadPart::Title)),
            ];
            let there = vec![
                hits("t4", Some(20), None),
                hits("t5", None, Some(ThreadPart::Branch)),
                hits("gone", Some(30), None),
            ];
            for (threads, more) in [(here, true), (there, false)] {
                let new = SearchResults {
                    threads,
                    more,
                    indexing: false,
                };
                app.found(Place::Palette, new);
            }
            let ids = |listed: &[&str]| {
                let listed = listed.iter().map(|id| ThreadId((*id).into())).collect();
                let all = app.finds(Place::Palette, &listed);
                let ids: Vec<_> = all.iter().map(|(t, _)| t.id.0.as_str()).collect();
                ids.join(" ")
            };
            // Names first, then the newest message, the project's name last.
            assert_eq!(ids(&[]), "t5 t3 t4 t1 t2");
            // One that the list of titles has already is not there twice.
            assert_eq!(ids(&["t3", "t4"]), "t5 t4 t1 t2");
            let l = app.lookup(Place::Palette);
            assert!(!l.waiting() && l.note().is_some());
        });
    }
}
