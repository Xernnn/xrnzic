//! Podcasts and long things: a speed of their own, and going on where they stopped.
//! `docs/xrnzic/listening.md` has the rules, which the phone app follows too.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use innertube::SongItem;
use player::Reverb;
use serde::{Deserialize, Serialize};

use crate::db::{now_secs, Db};
use crate::rt;
use crate::state::AppState;

/// The skips round play in songs too: on until switched off.
pub const SONG_SKIPS: &str = "xrnzic_song_skips";
/// Even voices in episodes: off until switched on.
pub const VOICES: &str = "xrnzic_even_voices";
/// Told to the window when something went on from its place: `{ "id": "…", "secs": 754.0 }`.
pub const WENT_ON: &str = "xrnzic-went-on";

const SPEED: &str = "xrnzic_episode_speed";
const PLACES: &str = "xrnzic_places";

const LONG: f64 = 20. * 60.;
const BEGUN: f64 = 30.;
const KEPT: usize = 300;
const WRITE_EVERY: Duration = Duration::from_secs(10);
/// A place this old, or a pause this long, goes on a little earlier.
const COLD_SECS: i64 = 60;
const BACK_SECS: u32 = 5;

/// Where something stopped. `s` 0: heard to its end.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub at_ms: i64,
    pub s: u32,
    pub of: u32,
}

pub type Places = BTreeMap<String, Place>;

pub fn is_long(episode: bool, length: f64) -> bool {
    episode || length >= LONG
}

/// Whether the uploader may have marked chapters: anything of ten minutes, and an episode or a video
/// from a minute on. A song's own audio track is described by its label, which marks none.
pub fn may_have_chapters(video: bool, episode: bool, length: f64) -> bool {
    length >= crate::chapters::LONG || (length >= 60. && (video || episode))
}

/// What to write down `at` seconds into something `length` long. `None`: nothing yet.
fn place(at: f64, length: f64) -> Option<u32> {
    if length <= 0. || at < BEGUN {
        return None;
    }
    let left = (length * 0.05).min(120.);
    Some(if length - at <= left { 0 } else { at as u32 })
}

/// Where to go on from a place `age` seconds old.
fn start(place: u32, age: i64) -> Option<u32> {
    (place > 0).then(|| if age >= COLD_SECS { place.saturating_sub(BACK_SECS) } else { place })
}

/// What is heard now, as far as this module follows it.
struct Now {
    id: String,
    long: bool,
    at: f64,
    length: f64,
    written: Instant,
}

static NOW: Mutex<Option<Now>> = Mutex::new(None);
/// An episode's sound is on, and the songs' waits here.
static EPISODE: AtomicBool = AtomicBool::new(false);
static SONGS: Mutex<Option<(f64, i32, Reverb)>> = Mutex::new(None);
/// Counts the pauses, so the wait after one knows whether it is still the same one.
static PAUSES: AtomicU64 = AtomicU64::new(0);

pub fn places(db: &Db) -> Places {
    read(db.get_setting(PLACES).as_deref())
}

fn read(stored: Option<&str>) -> Places {
    stored.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
}

/// Writes down `new`, each over what is here for it, and lets the oldest go.
pub(crate) fn put(db: &Db, new: &Places) {
    let kept = db.update_setting(PLACES, |stored| {
        let mut all = read(stored);
        all.extend(new.iter().map(|(id, p)| (id.clone(), *p)));
        while all.len() > KEPT {
            let oldest = all.iter().min_by_key(|(_, p)| p.at_ms).map(|(id, _)| id.clone())?;
            all.remove(&oldest);
        }
        serde_json::to_string(&all).ok()
    });
    if let Err(e) = kept {
        tracing::warn!("a place was not kept: {e}");
    }
}

/// Writes down where `now` is. Whether that says anything new.
fn write(db: &Db, now: &mut Now) -> bool {
    now.written = Instant::now();
    let Some(s) = place(now.at, now.length).filter(|_| now.long) else { return false };
    let here = Place { at_ms: now_secs() * 1000, s, of: now.length as u32 };
    let was = places(db).get(&now.id).copied();
    // Heard to its end with nothing written: nothing to take back either.
    if was.map_or(s == 0, |w| w.s == s) {
        return false;
    }
    put(db, &Places::from([(now.id.clone(), here)]));
    true
}

/// Whatever was heard is left: its last place is written.
fn leave(db: &Db) {
    if NOW.lock().unwrap().take().is_some_and(|mut now| write(db, &mut now)) {
        crate::devicelink::xrnzic::changed();
    }
}

fn go_on(db: &Db, id: &str) -> Option<f64> {
    let p = places(db).get(id).copied()?;
    start(p.s, now_secs() - p.at_ms / 1000).map(f64::from)
}

/// `item` is about to be loaded: the sound for what it is. Answers where it goes on, if it does.
pub(crate) async fn starting(
    st: &AppState,
    item: &SongItem,
    episode: Option<bool>,
    length: f64,
    live: bool,
) -> Option<f64> {
    leave(&st.db);
    let episode = !live && (item.is_episode || episode == Some(true));
    sound_for(st, episode).await;
    if live || !is_long(episode, length) || st.lt.in_room().await {
        return None;
    }
    go_on(&st.db, &item.video_id)
}

/// The start of a load: `asked` when something else said where, else the `place`.
pub(crate) fn from(st: &AppState, id: &str, asked: Option<f64>, place: Option<f64>) -> Option<f64> {
    if let (None, Some(secs)) = (asked, place) {
        let _ = st.app.emit(WENT_ON, serde_json::json!({ "id": id, "secs": secs }));
    }
    asked.or(place)
}

/// Every position mpv reports while something plays.
pub async fn tick(st: &AppState, pos: f64) {
    let Some(p) = st.playing_now().filter(|p| !p.fading) else { return };
    let long = !p.live && is_long(p.episode, p.length);
    let new = {
        let mut now = NOW.lock().unwrap();
        match now.as_mut().filter(|n| n.id == p.id) {
            Some(n) => {
                (n.long, n.at, n.length) = (long, pos, p.length);
                if !p.paused && n.written.elapsed() >= WRITE_EVERY {
                    write(&st.db, n);
                }
                false
            }
            None => true,
        }
    };
    if !new {
        return;
    }
    leave(&st.db);
    let written = Instant::now();
    *NOW.lock().unwrap() = Some(Now { id: p.id.clone(), long, at: pos, length: p.length, written });
    // The next in the queue came in by itself, with nobody to ask `starting`.
    sound_for(st, p.episode && !p.live).await;
    if long && pos < 1. && !st.lt.in_room().await {
        if let Some(secs) = go_on(&st.db, &p.id) {
            if st.user_seek(secs).await.is_ok() {
                let _ = st.app.emit(WENT_ON, serde_json::json!({ "id": p.id, "secs": secs }));
            }
        }
    }
}

/// Paused, or the app is closing. After a minute's pause a long thing waits a little earlier.
pub(crate) fn paused(st: &AppState) {
    let long = {
        let mut now = NOW.lock().unwrap();
        let Some(now) = now.as_mut().filter(|n| n.long) else { return };
        if write(&st.db, now) {
            crate::devicelink::xrnzic::changed();
        }
        now.id.clone()
    };
    let pause = PAUSES.fetch_add(1, Ordering::SeqCst) + 1;
    let Some(st) = st.app.try_state() else { return };
    crate::rt::spawn(async move {
        tokio::time::sleep(Duration::from_secs(COLD_SECS as u64)).await;
        let still = PAUSES.load(Ordering::SeqCst) == pause
            && st.playing_now().is_some_and(|p| p.paused && p.id == long);
        if still && !st.lt.in_room().await {
            let to = (st.current_position() - f64::from(BACK_SECS)).max(0.);
            let _ = st.user_seek(to).await;
        }
    });
}

/// An episode never fades into what follows it.
pub(crate) fn holds_fade() -> bool {
    EPISODE.load(Ordering::SeqCst)
}

/// The listener set the speed: an episode's is kept for the next one.
pub(crate) fn speed_set(db: &Db, speed: f64) {
    if EPISODE.load(Ordering::SeqCst) {
        db.set_setting(SPEED, &speed.to_string());
    }
}

fn speed(db: &Db) -> f64 {
    let kept = db.get_setting(SPEED).and_then(|s| s.parse().ok());
    kept.filter(|s| (0.5..=2.).contains(s)).unwrap_or(1.)
}

pub fn voices(db: &Db) -> bool {
    db.get_setting(VOICES).as_deref() == Some("true")
}

/// The switch was moved: written down at once, for the switch to draw, and heard a moment later.
pub fn set_voices(st: &Arc<AppState>, on: bool) {
    st.db.set_setting(VOICES, if on { "true" } else { "false" });
    let st = st.clone();
    rt::spawn_blocking(move || apply_voices(&st));
}

fn apply_voices(st: &AppState) {
    let on = EPISODE.load(Ordering::SeqCst) && voices(&st.db);
    if let Err(e) = st.player.set_voices(on) {
        tracing::warn!(error = %e, "even voices");
    }
}

/// Between a song and an episode, the sound changes: each has its own.
async fn sound_for(st: &AppState, episode: bool) {
    if EPISODE.swap(episode, Ordering::SeqCst) == episode {
        return;
    }
    let was = st.player.playback_params();
    let plain = Reverb { enabled: false, ..was.2 };
    let (speed, semitones, reverb) = if episode {
        *SONGS.lock().unwrap() = Some(was);
        (speed(&st.db), 0, plain)
    } else {
        SONGS.lock().unwrap().take().unwrap_or((1., 0, plain))
    };
    if (speed, semitones, reverb) != was {
        // A room keeps everyone at 1x, and refuses.
        if let Err(e) = st.set_playback_params(speed, semitones, reverb).await {
            tracing::debug!("the sound stays: {e}");
        }
    }
    apply_voices(st);
    let me: Option<Arc<AppState>> = st.app.try_state();
    if let Some(me) = me {
        me.apply_crossfade().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> serde_json::Value {
        serde_json::from_str(include_str!("../../../docs/xrnzic/listening-sample.json")).unwrap()
    }

    fn db() -> Db {
        Db::open(std::path::Path::new(":memory:")).unwrap()
    }

    fn now(at: f64) -> Now {
        Now { id: "aaaaaaaaaa1".into(), long: true, at, length: 3600., written: Instant::now() }
    }

    #[test]
    fn the_sample_both_apps_are_held_to() {
        let all = sample();
        let secs = |v: &serde_json::Value| v.as_u64().map(|n| n as u32);
        for c in all["long"].as_array().unwrap() {
            let got = is_long(c["episode"] == true, c["length"].as_f64().unwrap());
            assert_eq!(got, c["long"] == true, "{}", c["name"]);
        }
        for c in all["places"].as_array().unwrap() {
            let got = place(c["at"].as_f64().unwrap(), c["length"].as_f64().unwrap());
            assert_eq!(got, secs(&c["place"]), "{}", c["name"]);
        }
        for c in all["starts"].as_array().unwrap() {
            let got = start(secs(&c["place"]).unwrap(), c["age"].as_i64().unwrap());
            assert_eq!(got, secs(&c["start"]), "{}", c["name"]);
        }
    }

    #[test]
    fn a_place_is_kept_and_goes_at_the_end() {
        let d = db();
        assert!(!write(&d, &mut now(10.)), "just begun");
        assert_eq!(go_on(&d, "aaaaaaaaaa1"), None);
        assert!(write(&d, &mut now(754.)));
        assert_eq!(go_on(&d, "aaaaaaaaaa1"), Some(754.));
        assert!(!write(&d, &mut now(754.4)), "nothing new");
        assert!(!write(&d, &mut now(3.)), "started over by mistake");
        assert_eq!(go_on(&d, "aaaaaaaaaa1"), Some(754.));
        assert!(write(&d, &mut now(3590.)));
        assert_eq!(go_on(&d, "aaaaaaaaaa1"), None);
    }

    #[test]
    fn a_song_leaves_no_place() {
        let d = db();
        assert!(!write(&d, &mut Now { long: false, length: 240., ..now(100.) }));
        assert!(places(&d).is_empty());
    }

    #[test]
    fn something_heard_whole_in_one_go_writes_nothing() {
        let d = db();
        assert!(!write(&d, &mut now(3590.)));
        assert!(places(&d).is_empty());
    }

    #[test]
    fn the_oldest_places_go_first() {
        let d = db();
        let many = (0..KEPT as i64 + 5)
            .map(|i| (format!("{i:011}"), Place { at_ms: i, s: 60, of: 3600 }))
            .collect();
        put(&d, &many);
        let left = places(&d);
        assert_eq!(left.len(), KEPT);
        assert!(!left.contains_key("00000000004") && left.contains_key("00000000005"));
    }

    #[test]
    fn an_episodes_speed_is_checked() {
        let d = db();
        assert_eq!(speed(&d), 1.);
        for (kept, want) in [("1.5", 1.5), ("9", 1.), ("0", 1.), ("fast", 1.)] {
            d.set_setting(SPEED, kept);
            assert_eq!(speed(&d), want, "{kept}");
        }
    }

    #[test]
    fn chapters_are_asked_for_and_read_as_on_the_phone() {
        let sample = include_str!("../../../docs/xrnzic/chapters-sample.json");
        let sample: serde_json::Value = serde_json::from_str(sample).unwrap();
        for c in sample["asked"].as_array().unwrap() {
            let length = c["length"].as_f64().unwrap();
            let got = may_have_chapters(c["video"] == true, c["episode"] == true, length);
            assert_eq!(got, c["ask"], "{c}");
        }
        for c in sample["read"].as_array().unwrap() {
            let got =
                crate::chapters::parse(c["text"].as_str().unwrap(), c["length"].as_f64().unwrap());
            let got = got.iter().map(|c| (c.at, c.title.as_str())).collect::<Vec<_>>();
            let want = c["chapters"].as_array().unwrap().iter();
            let want = want.map(|c| (c["at"].as_f64().unwrap(), c["title"].as_str().unwrap()));
            assert_eq!(got, want.collect::<Vec<_>>(), "{c}");
        }
        for c in sample["times"].as_array().unwrap() {
            let text = c["text"].as_str().unwrap();
            let got = crate::chapters::timecodes(text, c["length"].as_f64().unwrap());
            let want = c["at"].as_array().unwrap().iter().map(|a| a.as_f64().unwrap());
            assert!(got.iter().map(|(_, at)| *at).eq(want), "{c}: {got:?}");
        }
    }
}
