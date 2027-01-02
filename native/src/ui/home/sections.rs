//! Home's two sections that wait to be asked for, Podcasts and Videos, and the days any section can
//! be shown or hidden for. The rules are in `docs/xrnzic/for-you.md`.

use std::time::Duration;

use gpui::{div, prelude::*, px, Anchor, AnyElement, App, Context, ScrollHandle, WeakEntity};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::ActiveTheme as _;
use innertube::BrowseItem;
use limusic_core::foryou::home::{self, DAYS, PODCASTS, VIDEOS};
use limusic_core::foryou::{self, shelves};

use super::super::nav::{self, fetch};
use super::super::toast;
use super::super::widgets::{button, ghost, icon};
use super::{feed_key, home_layout, same, song_card, HomePage, Own};
use crate::i18n::{t, tf};

/// Home can stay open for days.
const LOOK: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(super) struct Extra {
    pub podcasts: Vec<BrowseItem>,
    pub podcasts_scroll: ScrollHandle,
    pub videos: Vec<BrowseItem>,
    pub videos_scroll: ScrollHandle,
    reading: bool,
}

/// Look now and then whether a section's days are over.
pub(super) fn keep_time(cx: &mut Context<HomePage>) {
    cx.spawn(async move |this, cx| loop {
        cx.background_executor().timer(LOOK).await;
        if this.update(cx, |page, cx| page.settle(cx)).is_err() {
            return;
        }
    })
    .detach();
}

/// "Jan 9", the day `at` falls on here.
fn day(at: i64, cx: &App) -> String {
    use chrono::TimeZone as _;
    let lang = crate::i18n::current(nav::state(cx).db.get_setting("locale").as_deref());
    let day = chrono::Local.timestamp_opt(at, 0).single().unwrap_or_default().date_naive();
    super::super::stats::Dates::new(lang).day_short(day)
}

impl HomePage {
    /// The day `key` goes back to how it was, in words.
    pub(super) fn until(&self, key: &str, cx: &App) -> Option<String> {
        let at = *self.layout.until.get(key)?;
        Some(tf("sections.until", &[("day", &day(at, cx))]))
    }

    pub(super) fn settle(&mut self, cx: &mut Context<Self>) {
        if home::settle(&mut self.layout, limusic_core::db::now_secs()) {
            home_layout::save(&self.state.db, &self.layout);
            self.relayout();
            cx.notify();
        }
    }

    /// What Podcasts and Videos hold, as long as they are on.
    pub(super) fn load_extra(&mut self, cx: &mut Context<Self>) {
        self.settle(cx);
        let hidden = self.state.db.get_setting("hide_videos").as_deref() == Some("true");
        let videos = match self.layout.shows(VIDEOS) && !hidden {
            true => shelves::videos(&foryou::mixes()),
            false => Vec::new(),
        };
        let card = |s| BrowseItem { is_video: true, ..song_card(s) };
        let videos: Vec<BrowseItem> = videos.into_iter().map(card).collect();
        if !same(&videos, &self.extra.videos) {
            self.extra.videos = videos;
            self.extra.videos_scroll = ScrollHandle::new();
            self.splice_own(Own::Videos);
            cx.notify();
        }
        if !self.layout.shows(PODCASTS) {
            return;
        }
        let who = feed_key(&self.state);
        let (kept, fresh) = shelves::podcasts(&self.state, &who);
        self.take_podcasts(kept, cx);
        if fresh || std::mem::replace(&mut self.extra.reading, true) {
            return;
        }
        let st = self.state.clone();
        let job = async move { shelves::read_podcasts(&st, &who).await };
        fetch(cx, job, |this, got, cx| {
            this.extra.reading = false;
            match got {
                Ok(items) => this.take_podcasts(items, cx),
                Err(e) => tracing::warn!("home: no podcasts: {e}"),
            }
        });
    }

    fn take_podcasts(&mut self, items: Vec<BrowseItem>, cx: &mut Context<Self>) {
        if !same(&items, &self.extra.podcasts) {
            self.extra.podcasts = items;
            self.extra.podcasts_scroll = ScrollHandle::new();
            self.splice_own(Own::Podcasts);
            cx.notify();
        }
    }

    /// Shows or hides a section for some days: an undoable step in Edit Home, at once on the page.
    fn set_shown_for(&mut self, key: &str, on: bool, days: i64, cx: &mut Context<Self>) {
        let now = limusic_core::db::now_secs();
        if self.editing() {
            let key = key.to_owned();
            return self.change(cx, |layout, _| {
                home::set_shown_for(layout, &key, on, days, now);
                Some(key)
            });
        }
        let title = self.strip(key, cx).title;
        home::set_shown_for(&mut self.layout, key, on, days, now);
        home_layout::save(&self.state.db, &self.layout);
        self.relayout();
        let day = day(now + days * 86_400, cx);
        toast::info(cx, tf("sections.hidden", &[("title", &title), ("day", &day)]));
        cx.notify();
    }
}

/// "3 days", "7 days" and "30 days" in a menu, for the section `key` to go (`on` false) or come.
pub(super) fn days(menu: PopupMenu, page: &WeakEntity<HomePage>, key: &str, on: bool) -> PopupMenu {
    DAYS.into_iter().fold(menu, |menu, n| {
        let (page, key) = (page.clone(), key.to_owned());
        let label = tf("sections.days", &[("count", &n.to_string())]);
        menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = page.update(cx, |p, cx| p.set_shown_for(&key, on, n, cx));
        }))
    })
}

fn days_label(on: bool) -> String {
    t(if on { "sections.show_for" } else { "sections.hide_for" })
}

/// The same as a menu of its own in a section's menu.
pub(super) fn days_item(
    menu: PopupMenu,
    page: &WeakEntity<HomePage>,
    key: &str,
    on: bool,
    window: &mut gpui::Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (page, key) = (page.clone(), key.to_owned());
    let mark = gpui_component::Icon::new(super::super::tracks::Hi("Clock01Icon"));
    menu.submenu_with_icon(Some(mark), days_label(on), window, cx, move |menu, _, _| {
        days(menu, &page, &key, on)
    })
}

/// At the end of a section's strip in Edit Home: until when it is so, and the clock that says so.
pub(super) fn clock(
    key: &str,
    shown: bool,
    until: Option<String>,
    page: WeakEntity<HomePage>,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let key = key.to_owned();
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .children(until.map(|u| div().text_xs().text_color(muted).child(u)))
        .child(
            button(gpui::SharedString::from(format!("home-strip-days-{key}")))
                .custom(ghost(muted, cx))
                .size(px(32.))
                .tooltip(days_label(!shown))
                .child(icon("Clock01Icon").size(px(16.)).text_color(muted))
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    days(menu.label(days_label(!shown)), &page, &key, !shown)
                }),
        )
        .into_any_element()
}
