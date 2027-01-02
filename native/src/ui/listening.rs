//! What the window adds for long listening (`docs/xrnzic/listening.md`): the skips in songs too,
//! the way back from a jump, and the start when something went on from where it stopped.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use gpui::{App, Entity};
use limusic_core::listening;

use super::widgets::clock;
use super::{engine, nav, toast};
use crate::i18n::{t, tf};
use crate::model::Playback;

/// A jump this long is worth a way back.
const JUMP: f64 = 60.;
/// How long the way back stands (the toast's own time): another jump meanwhile keeps it.
const STANDS: Duration = Duration::from_secs(5);

thread_local! {
    /// The song a way back is offered in, where to, and since when.
    static WAY: RefCell<Option<(String, f64, Instant)>> = const { RefCell::new(None) };
    /// The song the last notice was about: it goes when another one starts.
    static ABOUT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Whether the skips stand round play: always in an episode, in a song unless switched off.
pub(super) fn skips(pb: &Playback, cx: &App) -> bool {
    super::episode::playing(pb)
        || (pb.now.is_some()
            && !pb.live
            && nav::state(cx).db.get_setting(listening::SONG_SKIPS).as_deref() != Some("false"))
}

/// The seek bar was let go at `to`: from far away in something long, offer the way back.
pub(super) fn jumped(playback: &Entity<Playback>, to: f64, cx: &mut App) {
    let pb = playback.read(cx);
    let Some(id) = pb.now.as_ref().map(|s| s.video_id.clone()) else { return };
    if pb.live || !listening::is_long(super::episode::playing(pb), pb.duration) {
        return;
    }
    let from = WAY.with_borrow_mut(|way| {
        let kept = way.take().filter(|(i, _, at)| *i == id && at.elapsed() < STANDS);
        let from = kept.map_or(pb.song_secs(), |(_, from, _)| from);
        if (to - from).abs() < JUMP {
            return None;
        }
        *way = Some((id.clone(), from, Instant::now()));
        Some(from)
    });
    if let Some(from) = from {
        // As the bar tells it, at the chosen speed.
        let speed = pb.speed.max(0.01);
        let clock = |s: f64| clock(s / speed);
        let said = tf("listening.jumped", &[("time", &clock(to))]);
        offer(said, tf("listening.back", &[("time", &clock(from))]), id, from, cx);
    }
}

fn offer(said: String, label: String, id: String, to: f64, cx: &mut App) {
    ABOUT.set(Some(id.clone()));
    toast::offer(cx, said, label, move |cx| {
        WAY.set(None);
        let playback = cx.global::<nav::Ui>().playback.clone();
        // The next thing may have begun while the toast stood.
        if playback.read(cx).now.as_ref().is_none_or(|s| s.video_id != id) {
            return;
        }
        seek(&playback, to, cx);
    });
}

pub(super) fn seek(playback: &Entity<Playback>, to: f64, cx: &mut App) {
    playback.update(cx, |p, cx| {
        p.position = to;
        p.position_at = Instant::now();
        cx.notify();
    });
    engine(&nav::state(cx), move |st| {
        Box::pin(async move {
            let _ = st.user_seek(to).await;
        })
    });
}

/// Whether `now`, the song that just started, leaves a notice about `about` with nothing to do.
fn stale(about: Option<&str>, now: Option<&str>) -> bool {
    about.is_some() && about != now
}

pub(super) fn on_event(name: &str, v: &serde_json::Value, cx: &mut App) {
    if name == "now-playing" {
        if ABOUT.with_borrow(|about| stale(about.as_deref(), v["videoId"].as_str())) {
            ABOUT.set(None);
            toast::withdraw(cx);
        }
        return;
    }
    if name != listening::WENT_ON {
        return;
    }
    let (Some(secs), Some(id)) = (v["secs"].as_f64(), v["id"].as_str()) else { return };
    // As the bar tells it, at the chosen speed.
    let speed = cx.global::<nav::Ui>().playback.read(cx).speed.max(0.01);
    let said = tf("listening.went_on", &[("time", &clock(secs / speed))]);
    let from = v["from"].as_f64();
    let back = |at: f64| tf("listening.back", &[("time", &clock(at / speed))]);
    let label = from.map_or_else(|| t("listening.start_over"), back);
    offer(said, label, id.to_owned(), from.unwrap_or(0.), cx);
}

#[cfg(test)]
mod tests {
    use super::stale;

    /// "Start over" about the episode before stood over the song that followed it.
    #[test]
    fn a_notice_goes_with_its_song() {
        assert!(stale(Some("a"), Some("b")));
        assert!(stale(Some("a"), None));
        assert!(!stale(Some("a"), Some("a")));
        assert!(!stale(None, Some("b")));
    }
}
