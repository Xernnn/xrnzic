//! Home's "For you": the cards of the mixes `limusic_core::foryou` makes from the listener's songs.

use chrono::Datelike as _;
use gpui::{div, prelude::*, px, AnyElement, Context, ScrollHandle, Window};
use gpui_component::ActiveTheme as _;
use innertube::{BrowseItem, Section};
use limusic_core::foryou;

use super::super::{cards, nav::fetch, widgets};
use super::{feed_key, HomePage, Own, Status};
use crate::i18n::{t, tf};
use crate::model::hidden;

/// Discover and the mixes as cards.
fn mix_cards() -> Vec<BrowseItem> {
    let card = |(place, mix): (usize, foryou::Mix)| BrowseItem {
        kind: "playlist",
        id: foryou::id(place),
        title: mix.name.unwrap_or_else(|| t("foryou.discover")),
        subtitle: Some(tf("library.songs_count", &[("count", &mix.songs.len().to_string())])),
        thumbnail: mix.songs.first().and_then(|s| s.thumbnail.clone()),
        ..super::super::detail::header_item()
    };
    foryou::mixes().into_iter().enumerate().map(card).collect()
}

/// Takes the hidden playlists out of `sections`, and a shelf they were all of.
pub(super) fn drop_hidden(sections: &mut Vec<Section>) {
    for s in sections.iter_mut() {
        s.items.retain(|i| !hidden(&i.id));
    }
    sections.retain(|s| !s.items.is_empty());
}

impl HomePage {
    /// Something was hidden or shown since the shelves were read: what is hidden goes at once, and
    /// a fresh feed behind it brings back what no longer is.
    pub(super) fn rehide(&mut self, cx: &mut Context<Self>) {
        let now = crate::hiding::changes();
        if std::mem::replace(&mut self.hiding, now) == now {
            return;
        }
        drop_hidden(&mut self.sections);
        self.kept.iter_mut().for_each(|(_, s)| s.items.retain(|i| !hidden(&i.id)));
        self.kept.retain(|(_, s)| !s.items.is_empty());
        let picks = std::mem::take(&mut self.picks).into_iter();
        let labels = std::mem::take(&mut self.labels);
        (self.picks, self.labels) = picks.zip(labels).filter(|(i, _)| !hidden(&i.id)).unzip();
        self.relayout();
        self.splice_own(Own::Picks);
        if self.selected.is_none() && matches!(self.status, Status::Ready) {
            self.fetch(None, true, cx);
        }
    }

    /// The last mixes at once, today's behind them. `again`: a new draw, asked for.
    pub(super) fn load_foryou(&mut self, again: bool, cx: &mut Context<Self>) {
        let who = feed_key(&self.state);
        if self.mixes_of != who {
            foryou::load(&self.state, &crate::data_dir(), &who);
            self.mixes_of.clone_from(&who);
        }
        self.take_mixes(cx);
        self.load_extra(cx);
        // Switched off in Edit Home, it asks nothing.
        if self.mixing || !self.layout.shows(foryou::home::KEY) {
            return;
        }
        self.mixing = true;
        let st = self.state.clone();
        let day = i64::from(chrono::Local::now().date_naive().num_days_from_ce());
        let job = async move { foryou::refresh(&st, &crate::data_dir(), &who, day, again).await };
        fetch(cx, job, move |this, made, cx| {
            this.mixing = false;
            match made {
                Ok(_) => {
                    this.take_mixes(cx);
                    this.load_extra(cx);
                }
                Err(e) => {
                    tracing::warn!("home: for you was not made: {e}");
                    if again {
                        super::super::toast::error(cx, t("foryou.failed"));
                    }
                }
            }
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn take_mixes(&mut self, cx: &mut Context<Self>) {
        let mixes = mix_cards();
        // A mix keeps its id from day to day: what the card shows says whether it is another.
        let face = |i: &BrowseItem| (i.id.clone(), i.title.clone(), i.thumbnail.clone());
        if mixes.iter().map(face).eq(self.mixes.iter().map(face)) {
            return;
        }
        self.mixes = mixes;
        self.mixes_scroll = ScrollHandle::new();
        self.splice_own(Own::ForYou);
        cx.notify();
    }

    pub(super) fn foryou_row(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let again = widgets::icon_button(
            "home-foryou-again",
            "Refresh01Icon",
            16.,
            t("common.refresh"),
            muted,
            cx,
            cx.listener(|this, _, _, cx| this.load_foryou(true, cx)),
        );
        let shelf = cards::shelf(
            "home-foryou",
            &t("foryou.title"),
            &self.mixes,
            cards::Shape::Mixes,
            None,
            &self.mixes_scroll.clone(),
            window,
            cx,
        );
        // Beside the heading: the shelf's arrows are at its far end.
        div()
            .pb_12()
            .relative()
            .child(shelf)
            .child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .left(px(96.))
                    .opacity(if self.mixing { 0.4 } else { 1. })
                    .child(again),
            )
            .into_any_element()
    }
}
