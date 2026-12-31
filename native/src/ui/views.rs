//! How often things were played (`docs/xrnzic/views.md`): the figure in a list's Plays column, on a
//! row, and beside the artist in the player.

use gpui::prelude::*;
use gpui::{div, App, Div};
use innertube::{BrowseItem, SongItem};
use limusic_core::views;

use super::nav;
use crate::i18n::tf;

/// Whether a list with `song` in it has a Plays column to fill.
pub(super) fn shown(song: &SongItem) -> bool {
    song.play_count.is_some() || views::countable(song)
}

/// "42M", once it is known.
pub(super) fn of(song: &SongItem, cx: &App) -> Option<String> {
    Some(views::of(&nav::state(cx), song)?.figure)
}

/// "42M plays", or "1.8B views" of a video or an episode.
pub(super) fn said(song: &SongItem, cx: &App) -> Option<String> {
    let count = views::of(&nav::state(cx), song)?;
    let key = if count.plays { "library.play_count" } else { "views.count" };
    Some(tf(key, &[("count", &count.figure)]))
}

/// A card's second line, with the count of a song or a video at its end. On a narrow card it is the
/// name that is cut short: half a figure is another figure.
pub(super) fn line(card: &BrowseItem, cx: &App) -> Option<Div> {
    let sub = card.subtitle.as_deref().unwrap_or("");
    let (name, told) = if card.kind == "song" { apart(sub) } else { (sub, None) };
    // An episode's card came with its views. Any other's own figure is a song's plays.
    let own = card.play_count.as_deref().filter(|_| card.kind == "song").map(|n| match n {
        n if n.contains(char::is_whitespace) => n.to_owned(),
        n => tf("library.play_count", &[("count", n)]),
    });
    let ask = card.kind == "song" && own.is_none() && told.is_none();
    let song = || SongItem { is_video: card.is_video, ..super::cards::as_song(card) };
    let count = told.map(str::to_owned).or(own);
    let count = count.or_else(|| ask.then(|| said(&song(), cx)).flatten());
    let count = count.map(|n| if name.is_empty() { n } else { format!(" • {n}") });
    if name.is_empty() && count.is_none() {
        return None;
    }
    let name = div().min_w_0().truncate().child(name.to_owned());
    Some(div().min_w_0().flex().child(name).children(count.map(|n| div().flex_none().child(n))))
}

/// The name and the figure of a line YouTube sent with one ("Foo • 432M views"), in any language.
fn apart(sub: &str) -> (&str, Option<&str>) {
    let told = sub.rsplit_once(" • ").filter(|(_, last)| last.contains(char::is_numeric));
    told.map_or((sub, None), |(name, figure)| (name, Some(figure)))
}

pub(super) fn on_event(name: &str, cx: &mut App) {
    if name == views::LEARNT {
        cx.refresh_windows();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_figure_youtube_sent_is_known_from_the_name() {
        let band = "The Sample Band";
        assert_eq!(apart("The Sample Band • 432M views"), (band, Some("432M views")));
        assert_eq!(apart("The Sample Band • 4,3 億 回視聴"), (band, Some("4,3 億 回視聴")));
        for name in [band, "Alex Reed • Morning Light", "Band 4", ""] {
            assert_eq!(apart(name), (name, None));
        }
    }
}
