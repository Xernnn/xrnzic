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
/// Told to the window when something went on from its place: `{ "id": "…", "secs": 754.0 }`, with
/// `"from": 300.0` when it stood there and another device had gone on with it.
pub const WENT_ON: &str = "xrnzic-went-on";

const SPEED: &str = "xrnzic_episode_speed";
const PLACES: &str = "xrnzic_places";
/// The last place written here, as `{ "id": "…", "at_ms": 0 }`: a newer one is another device's.
const MINE: &str = "xrnzic_place_mine";

const LONG: f64 = 20. * 60.;
const BEGUN: f64 = 30.;
const KEPT: usize = 300;
const WRITE_EVERY: Duration = Duration::from_secs(10);
/// A place this old, or a pause this long, goes on a little earlier.
const COLD_SECS: i64 = 60;
const BACK_SECS: u32 = 5;
/// Nearer than this, what another device heard meanwhile is not worth a jump.
const APART: f64 = 60.;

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
    /// Heard, or moved by hand, since it was last written. What only waited has nothing to say.
    heard: bool,
    /// Paused since it was last heard.
    rests: bool,
    /// Playing again, and nothing written since: another device's place may still come in.
    back: bool,
}

impl Now {
    /// mpv is at `pos`. Where to go on instead, when another device went on with it meanwhile.
    fn tick(&mut self, db: &Db, pos: f64, paused: bool) -> Option<f64> {
        let moved = (pos - self.at).abs();
        self.at = pos;
        if paused {
            // The step back after a minute's pause is ours, anything further the listener's.
            if moved > f64::from(BACK_SECS) + 1. {
                (self.heard, self.rests) = (true, false);
            }
            return None;
        }
        self.heard = true;
        let rested = std::mem::take(&mut self.rests);
        if rested {
            (self.back, self.written) = (true, Instant::now());
        }
        let due = self.written.elapsed() >= WRITE_EVERY;
        if !self.long || !(rested || due) {
            return None;
        }
        let there = if self.back { elsewhere(db, &self.id, pos) } else { None };
        if there.is_some() {
            (self.heard, self.back, self.written) = (false, false, Instant::now());
        } else if due {
            self.back = false;
            write(db, self);
        }
        there
    }
}

static NOW: Mutex<Option<Now>> = Mutex::new(None);
/// An episode's sound is on, and the songs' waits here.
static EPISODE: AtomicBool = AtomicBool::new(false);
static SONGS: Mutex<Option<(f64, i32, Reverb)>> = Mutex::new(None);
/// Counts the pauses, so the wait after one knows whether it is still the same one.
static PAUSES: AtomicU64 = AtomicU64::new(0);
/// The next to play stood where the app was closed: another device may have gone on with it.
static RESTORED: AtomicBool = AtomicBool::new(false);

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
    // Not heard since: another device may have gone on with it, and its place stands.
    if !std::mem::take(&mut now.heard) {
        return false;
    }
    let Some(s) = place(now.at, now.length).filter(|_| now.long) else { return false };
    let here = Place { at_ms: now_secs() * 1000, s, of: now.length as u32 };
    mine(db, &now.id, here.at_ms);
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

fn mine(db: &Db, id: &str, at_ms: i64) {
    db.set_setting(MINE, &serde_json::json!({ "id": id, "at_ms": at_ms }).to_string());
}

/// Where another device went on with `id` to, since this one stopped it `at` seconds in. Answered
/// once: going back from there stays there.
fn elsewhere(db: &Db, id: &str, at: f64) -> Option<f64> {
    let last: serde_json::Value = serde_json::from_str(&db.get_setting(MINE)?).ok()?;
    let there = places(db).get(id)?.at_ms;
    if last["id"] != id || there <= last["at_ms"].as_i64()? {
        return None;
    }
    let to = go_on(db, id).filter(|to| (to - at).abs() >= APART)?;
    mine(db, id, now_secs() * 1000);
    Some(to)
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
    // Asked by nobody but the last run, which wrote down where it closed.
    let closed = asked.filter(|at| place.is_some() && closed_at(&st.db) == Some(*at));
    RESTORED.store(closed.is_some(), Ordering::SeqCst);
    if let Some((at, secs)) = closed.and_then(|at| Some((at, elsewhere(&st.db, id, at)?))) {
        went_on(st, id, secs, Some(at));
        return Some(secs);
    }
    if let (None, Some(secs)) = (asked, place) {
        went_on(st, id, secs, None);
    }
    asked.or(place)
}

fn closed_at(db: &Db) -> Option<f64> {
    db.get_setting("queue_position")?.parse().ok()
}

fn went_on(st: &AppState, id: &str, secs: f64, from: Option<f64>) {
    let _ = st.app.emit(WENT_ON, serde_json::json!({ "id": id, "secs": secs, "from": from }));
}

/// Every position mpv reports while something plays.
pub async fn tick(st: &AppState, pos: f64) {
    let Some(p) = st.playing_now().filter(|p| !p.fading) else { return };
    let long = !p.live && is_long(p.episode, p.length);
    let there = NOW.lock().unwrap().as_mut().filter(|n| n.id == p.id).map(|n| {
        (n.long, n.length) = (long, p.length);
        n.tick(&st.db, pos, p.paused)
    });
    if let Some(there) = there {
        if let Some(secs) = there {
            if !st.lt.in_room().await && st.user_seek(secs).await.is_ok() {
                went_on(st, &p.id, secs, Some(pos));
            }
        }
        return;
    }
    leave(&st.db);
    *NOW.lock().unwrap() = Some(Now {
        id: p.id.clone(),
        long,
        at: pos,
        length: p.length,
        written: Instant::now(),
        heard: false,
        rests: false,
        back: RESTORED.swap(false, Ordering::SeqCst),
    });
    // The next in the queue came in by itself, with nobody to ask `starting`.
    sound_for(st, p.episode && !p.live).await;
    if long && pos < 1. && !st.lt.in_room().await {
        if let Some(secs) = go_on(&st.db, &p.id) {
            if st.user_seek(secs).await.is_ok() {
                went_on(st, &p.id, secs, None);
            }
        }
    }
}

/// Paused, or the app is closing. After a minute's pause a long thing waits a little earlier.
pub(crate) fn paused(st: &AppState) {
    let long = {
        let mut now = NOW.lock().unwrap();
        let Some(now) = now.as_mut().filter(|n| n.long) else { return };
        now.rests = true;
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
        // Another device plays now, and a seek would go to that one.
        if still && !st.showing_remote() && !st.lt.in_room().await {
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
        Now {
            id: "aaaaaaaaaa1".into(),
            long: true,
            at,
            length: 3600.,
            written: Instant::now(),
            heard: true,
            rests: false,
            back: false,
        }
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

    /// The phone went on with it to `s`, `after` seconds from now.
    fn elsewhere_to(d: &Db, s: u32, after: i64) {
        let there = Place { at_ms: (now_secs() + after) * 1000, s, of: 3600 };
        put(d, &Places::from([("aaaaaaaaaa1".into(), there)]));
    }

    /// Paused here at 20:00, gone on with on the phone to 45:00: a song played here next, or the
    /// app closed, wrote the 20:00 over it, and every device then went back to that.
    #[test]
    fn what_only_waited_here_leaves_another_devices_place_alone() {
        let d = db();
        let mut here = now(1200.);
        assert!(write(&d, &mut here), "paused");
        elsewhere_to(&d, 2700, 1);
        assert!(!write(&d, &mut here), "left for a song, or closed");
        assert_eq!(places(&d)["aaaaaaaaaa1"].s, 2700);
    }

    #[test]
    fn playing_on_it_goes_to_where_another_device_got() {
        let d = db();
        let mut here = now(1200.);
        write(&d, &mut here);
        here.rests = true;
        assert_eq!(here.tick(&d, 1195., true), None, "the step back while it waits");
        elsewhere_to(&d, 2700, 1);
        assert_eq!(here.tick(&d, 1195.2, false), Some(2700.));
        // Back to where it was here, if that is wanted: and there it stays.
        assert_eq!(here.tick(&d, 1195., false), None);
        here.written = Instant::now().checked_sub(WRITE_EVERY).unwrap();
        assert_eq!(here.tick(&d, 1205., false), None);
        assert_eq!(places(&d)["aaaaaaaaaa1"].s, 1205);
    }

    /// The laptop was just woken: the other device's place comes a moment after Play.
    #[test]
    fn a_place_that_comes_just_after_play_counts_too() {
        let d = db();
        let mut here = now(1200.);
        write(&d, &mut here);
        here.rests = true;
        assert_eq!(here.tick(&d, 1200., false), None);
        elsewhere_to(&d, 2700, 1);
        assert_eq!(here.tick(&d, 1204., false), None, "not looked for at every tick");
        here.written = Instant::now().checked_sub(WRITE_EVERY).unwrap();
        assert_eq!(here.tick(&d, 1210., false), Some(2700.));
    }

    #[test]
    fn it_stays_where_the_listener_put_it() {
        // Moved by hand while paused.
        let d = db();
        let mut here = now(1200.);
        write(&d, &mut here);
        here.rests = true;
        elsewhere_to(&d, 2700, 1);
        assert_eq!(here.tick(&d, 600., true), None);
        assert_eq!(here.tick(&d, 600.2, false), None);
        // Only a little further on the other one, heard to its end there, or left there before.
        for (s, after) in [(1230, 1), (0, 1), (2700, -5)] {
            let d = db();
            let mut here = now(1200.);
            write(&d, &mut here);
            here.rests = true;
            elsewhere_to(&d, s, after);
            assert_eq!(here.tick(&d, 1200., false), None, "{s} {after}");
        }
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
