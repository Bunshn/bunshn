//! "What's new": the notice after an update, and the Settings page with the release notes. The
//! rules are `bunshn-changelog`'s; here they are fetched and drawn.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bunshn_changelog::{self as changelog, Entry, NOTHING, PAGES, Product, Tell, View};
use bunshn_update::{CURRENT, Limited, Source};
use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::prefs::{Page, card, heading};
use crate::sidebar::icon;
use crate::theme::{Palette, text};
use crate::windows::KeepWindow as _;
use gpui_kit::prelude::FluentBuilder as _;

/// Older versions that one press adds.
const MORE: usize = 10;

#[derive(Default)]
pub struct News {
    /// The version to say "Updated to" for.
    pub(crate) updated: Option<String>,
    /// "All changes" is unfolded.
    all: bool,
    /// How many older versions are on the page.
    older: usize,
    /// What is on the page, and for which offered update.
    view: Option<(Option<String>, View)>,
    /// The offered version that the notes were last looked for with.
    looked: Option<Option<String>>,
    fetching: Option<Task<()>>,
}

impl News {
    /// The page was left: it is read anew the next time.
    pub(crate) fn close(&mut self) {
        self.view = None;
        self.looked = None;
        self.all = false;
        self.older = 0;
    }
}

/// At the start, before anything writes the settings: note which version runs.
pub(crate) fn note_start(dir: &Path) {
    let ran_before = dir.join("desktop.json").exists();
    changelog::start(dir, Product::Desktop, CURRENT, ran_before);
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Ask GitHub and keep the answer. Nothing to tell if that fails: the page says what it lacks.
async fn fetch(source: Source, dir: PathBuf, offered: Option<String>) {
    let mut pages = Vec::new();
    for n in 1..=PAGES {
        match source.releases(n).await {
            Ok(page) => {
                let more = changelog::more(&dir, Product::Desktop, CURRENT, &page);
                pages.push(page);
                if !more {
                    break;
                }
            }
            Err(e) if e.is::<Limited>() => {
                return changelog::refused(&dir, CURRENT, offered.as_deref(), now());
            }
            Err(_) => return,
        }
    }
    let offered = offered.as_deref();
    let _ = changelog::store(&dir, Product::Desktop, CURRENT, offered, &pages, now());
}

impl BunshnApp {
    /// Decide on the notice after an update. It may take the release notes, which are then asked
    /// for while the app goes on.
    pub(crate) fn tell_updated(&mut self, cx: &mut Context<Self>) {
        let dir = self.data_dir.clone();
        match changelog::tell(&dir, Product::Desktop, CURRENT) {
            Tell::Yes => self.news.updated = Some(CURRENT.to_owned()),
            Tell::Ask if changelog::due(&dir, CURRENT, None, now()) => {
                let get = fetch(Source::real(), dir.clone(), None);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().spawn(get).await;
                    if changelog::tell(&dir, Product::Desktop, CURRENT) == Tell::Yes {
                        this.update(cx, |app, cx| {
                            app.news.updated = Some(CURRENT.to_owned());
                            cx.notify();
                        })
                        .ok();
                    }
                })
                .detach();
            }
            _ => {}
        }
    }

    pub(crate) fn open_whats_new(&mut self, cx: &mut Context<Self>) {
        self.news.close();
        self.open_settings(Page::WhatsNew, cx);
    }

    /// The one quiet notice after an update.
    pub(crate) fn say_updated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(version) = self.news.updated.take() else {
            return;
        };
        let app = cx.entity().downgrade();
        cx.defer_at(window, move |_, window, cx| {
            struct Updated;
            let note = Notification::info(format!("Updated to {version}"))
                .id::<Updated>()
                .action(move |_, _, cx| {
                    let app = app.clone();
                    Button::new("whats-new")
                        .label("What's new")
                        .small()
                        .on_click(cx.listener(move |note, _, window, cx| {
                            app.update(cx, |app, cx| app.open_whats_new(cx)).ok();
                            note.dismiss(window, cx);
                        }))
                });
            window.push_notification(note, cx);
        });
    }

    /// Read what is kept, and ask GitHub if it is time.
    fn read_notes(&mut self, offered: Option<String>, cx: &mut Context<Self>) {
        let dir = self.data_dir.clone();
        if self.news.looked.as_ref() != Some(&offered) && self.news.fetching.is_none() {
            self.news.looked = Some(offered.clone());
            if changelog::due(&dir, CURRENT, offered.as_deref(), now()) {
                let get = fetch(Source::real(), dir.clone(), offered.clone());
                self.news.fetching = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().spawn(get).await;
                    this.update(cx, |app, cx| {
                        app.news.fetching = None;
                        app.news.view = None;
                        cx.notify();
                    })
                    .ok();
                }));
            }
        }
        if !matches!(&self.news.view, Some((for_, _)) if *for_ == offered) {
            let older = self.news.older;
            let view = changelog::view(&dir, Product::Desktop, CURRENT, offered.as_deref(), older);
            self.news.view = Some((offered, view));
        }
    }

    pub(crate) fn page_whats_new(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let offered = self.updates.offered().map(|v| v.to_string());
        self.read_notes(offered.clone(), cx);
        let Some((_, view)) = &self.news.view else {
            return div().into_any_element();
        };
        let note = |t: String| {
            div()
                .mt(px(12.))
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
                .child(t)
        };
        let all = self.news.all;
        // What an offered update brings is not folded away.
        let message = view.message.clone().filter(|_| all || offered.is_some());
        let message = message.map(|m| match self.news.fetching {
            Some(_) => "Getting the notes from GitHub…".to_owned(),
            None => m,
        });
        let fresh = card(
            pal,
            vec![
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(16.))
                    .py(px(12.))
                    .children(view.fresh.iter().map(|line| bullet(line)))
                    .into_any_element(),
            ],
        );
        let entry = |(i, e): (usize, &Entry)| version(pal, i, e);
        let numbered = || view.entries.iter().enumerate();
        let fold = Button::new("all-changes")
            .label("All changes")
            .icon(icon(if all { "chevron-down" } else { "chevron-right" }))
            .ghost()
            .small()
            .on_click(cx.listener(|app, _, _, cx| {
                app.news.all = !app.news.all;
                cx.notify();
            }));
        let older = (all && view.older > 0).then(|| {
            div().mt(px(16.)).flex().child(
                Button::new("older-versions")
                    .label("Show older versions")
                    .small()
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.news.older += MORE;
                        app.news.view = None;
                        cx.notify();
                    })),
            )
        });
        div()
            .flex()
            .flex_col()
            .child(heading("New for you", pal))
            .child(fresh)
            .children(message.map(note))
            .children(numbered().filter(|(_, e)| e.coming).map(entry))
            .child(div().mt(px(22.)).flex().child(fold))
            .children(numbered().filter(|(_, e)| all && !e.coming).map(entry))
            .children(older)
            .into_any_element()
    }
}

fn bullet(line: &str) -> Div {
    div()
        .flex()
        .gap(px(8.))
        .text_size(px(text::MD))
        .child("•")
        .child(div().flex_1().min_w_0().child(line.to_owned()))
}

fn version(pal: &Palette, i: usize, entry: &Entry) -> Div {
    let small = |t: &str| {
        div()
            .text_size(px(text::SM))
            .text_color(pal.muted_fg)
            .child(t.to_owned())
    };
    let release = &entry.release;
    let title = div()
        .mt(px(22.))
        .mb(px(8.))
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x_3()
        .child(
            div()
                .text_size(px(text::LG))
                .font_weight(FontWeight::MEDIUM)
                .child(release.version.clone()),
        )
        .child(small(&release.date))
        .when(entry.coming, |d| d.child(small("Not installed yet")));
    let groups = release.groups().map(|(heading, lines)| {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(small(heading).font_weight(FontWeight::MEDIUM))
            .children(lines.iter().map(|line| bullet(line)))
            .into_any_element()
    });
    let mut body: Vec<AnyElement> = groups.collect();
    if release.is_empty() {
        body.push(small(NOTHING).into_any_element());
    }
    let url = entry.url.clone();
    let link = div().flex().child(
        Button::new(("release", i))
            .label("Full release on GitHub")
            .link()
            .xsmall()
            .on_click(move |_, _, cx| cx.open_url(&url)),
    );
    let inside = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .px(px(16.))
        .py(px(12.))
        .children(body)
        .child(link);
    div()
        .flex()
        .flex_col()
        .child(title)
        .child(card(pal, vec![inside.into_any_element()]))
}
