//! The rows for what xrnzic adds to Playback and Data: skipping the parts that aren't music, and
//! the songs kept on this machine.

use gpui::{div, prelude::*, AnyElement, Context};
use gpui_component::{ActiveTheme as _, Sizable as _};
use limusic_core::{downloads, listening, skipping};

use super::super::downloads::{asked, sure};
use super::rows::Row;
use super::{data, redraw, Settings};
use crate::i18n::t;

/// The switch, with the credit SponsorBlock's licence asks for.
pub(super) fn skip(s: &Settings, cx: &Context<Settings>) -> Row {
    Row::new("skip.title").desc("SponsorBlock").control(s.flag(
        skipping::KEY,
        true,
        cx,
        |_, _, _| {},
    ))
}

/// The seconds back and forward round play, in songs as in episodes.
pub(super) fn song_skips(s: &Settings, cx: &Context<Settings>) -> Row {
    Row::new("listening.song_skips")
        .control(s.flag(listening::SONG_SKIPS, true, cx, |_, _, cx| cx.refresh_windows()))
}

/// What the downloads take, and the button that removes them all.
pub(super) fn downloaded(s: &Settings, cx: &Context<Settings>) -> Row {
    const ALL: &str = "every download";
    let (have, left, bytes) = downloads::totals();
    let muted = cx.theme().muted_foreground;
    let mut row = Row::new("downloads.title")
        .control(div().text_xs().text_color(muted).child(data::size(bytes)));
    if have + left > 0 {
        let (st, view) = (s.state.clone(), cx.entity().downgrade());
        let label = t(if asked(ALL) { "downloads.sure" } else { "downloads.remove_all" });
        let remove: AnyElement = super::super::widgets::button("downloads-clear")
            .outline()
            .xsmall()
            .h_5()
            .px_2()
            .label(label)
            .on_click(move |_, _, cx| {
                if sure(ALL, cx) {
                    downloads::drop_all(&st);
                }
                redraw(&view, cx);
            })
            .into_any_element();
        row = row.extra(remove);
    }
    row
}
