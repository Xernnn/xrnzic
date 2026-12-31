//! What crosses the link and what becomes of it: `docs/xrnzic/for-you.md`, "Between linked devices".
//! No device state in here: [`take`] is a function of what is here, what came, the account and the
//! clock, and `docs/xrnzic/sync-sample.json` holds it and the phone's to the same answers.

use std::collections::BTreeMap;

use innertube::SongItem;
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use super::super::{play_from_wire, play_to_wire, video_id_ok};
use crate::listening::{Place, Places};

/// A message larger than this goes without its mixes.
const MOST_BYTES: usize = 200_000;
const MOST_IDS: usize = 500;
const MOST_SKIPS: usize = 1000;
const MOST_PLACES: usize = 300;
const MOST_LISTS: usize = 10;
const MOST_SONGS: usize = 100;
const MOST_TEXT: usize = 300;
const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taste {
    pub at_ms: i64,
    pub ids: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hiding {
    pub at_ms: i64,
    pub automatic: bool,
    pub liked: bool,
    /// Bare id and title.
    pub playlists: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct List {
    pub discover: bool,
    pub title: String,
    pub songs: Vec<SongItem>,
}

#[derive(Clone, Debug)]
pub struct Mixes {
    pub made_ms: i64,
    /// `2026-01-31`, the day they are for.
    pub day: String,
    pub account: String,
    pub lists: Vec<List>,
}

/// Everything two devices share here.
#[derive(Clone, Debug, Default)]
pub struct Shared {
    pub taste: Taste,
    pub hiding: Hiding,
    pub skips: BTreeMap<String, u32>,
    pub places: Places,
    pub mixes: Option<Mixes>,
}

/// Whose mixes these are, without saying who. `None`: signed in, and the channel is not known.
pub fn account(channel: Option<&str>) -> Option<String> {
    Some(match channel? {
        "" => String::new(),
        id => Sha256::digest(id.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect(),
    })
}

/// A YouTube playlist's bare id, whichever way it is written. `None` for one that lives on one
/// device only.
pub fn bare(id: &str) -> Option<&str> {
    let id = id.strip_prefix("VL").unwrap_or(id);
    let plain = id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    ((2..=128).contains(&id.len()) && plain && id != crate::state::ON_REPEAT_ID).then_some(id)
}

/// The stamp of a change made now: later than the last one, whatever the clock says.
pub fn stamp(last: i64, now: i64) -> i64 {
    now.max(last + 1)
}

/// A song as `sync_plays` writes it.
fn song_to_wire(song: &SongItem) -> Option<Value> {
    Some(play_to_wire(1, 0, &serde_json::to_string(song).ok()?)?["song"].take())
}

fn song_from_wire(song: &Value) -> Option<SongItem> {
    serde_json::from_str(&play_from_wire(&json!({ "played_at": 1, "song": song }))?.3).ok()
}

fn cut(s: &str) -> String {
    s.trim().chars().take(MOST_TEXT).collect()
}

impl Shared {
    fn parts(&self, mixes: bool) -> Map<String, Value> {
        let h = &self.hiding;
        let hidden: Vec<Value> =
            h.playlists.iter().map(|(id, title)| json!({ "id": id, "title": title })).collect();
        let mut m = Map::new();
        m.insert("taste".into(), json!({ "at_ms": self.taste.at_ms, "ids": self.taste.ids }));
        m.insert(
            "hiding".into(),
            json!({ "at_ms": h.at_ms, "automatic": h.automatic, "liked": h.liked,
                    "playlists": hidden }),
        );
        m.insert("skips".into(), json!(self.skips));
        // A file on this machine has no id the other devices know.
        let places: BTreeMap<_, _> = self.places.iter().filter(|(id, _)| video_id_ok(id)).collect();
        if !places.is_empty() {
            m.insert("places".into(), json!(places));
        }
        if let Some(x) = self.mixes.as_ref().filter(|_| mixes) {
            let list = |l: &List| {
                let songs: Vec<Value> = l.songs.iter().filter_map(song_to_wire).collect();
                json!({ "discover": l.discover, "title": l.title, "songs": songs })
            };
            let lists: Vec<Value> = x.lists.iter().map(list).collect();
            m.insert(
                "mixes".into(),
                json!({ "made_ms": x.made_ms, "day": x.day, "account": x.account,
                        "lists": lists }),
            );
        }
        m
    }

    /// The action to send, without the mixes when they are not wanted or make it too long.
    pub fn message(&self, mixes: bool) -> Value {
        let whole = |mixes| {
            let mut m = self.parts(mixes);
            m.insert("kind".into(), super::KIND.into());
            m.insert("v".into(), 1.into());
            Value::Object(m)
        };
        let msg = whole(mixes);
        if mixes && msg.to_string().len() > MOST_BYTES {
            return whole(false);
        }
        msg
    }
}

/// `mine` once `msg` is heard on a device signed in as `account` ([`account`]).
pub fn take(mine: &Shared, msg: &Value, account: Option<&str>, now: i64) -> Shared {
    let mut new = mine.clone();
    let time = |part: &Value, key: &str, last: i64| {
        part.get(key).and_then(Value::as_i64).filter(|at| *at > last && *at <= now + DAY_MS)
    };

    let t = &msg["taste"];
    if let (Some(at_ms), Some(ids)) = (time(t, "at_ms", mine.taste.at_ms), t["ids"].as_array()) {
        let mut kept: Vec<String> = Vec::new();
        for id in ids.iter().filter_map(|v| bare(v.as_str()?)).take(MOST_IDS) {
            if !kept.iter().any(|k| k == id) {
                kept.push(id.to_owned());
            }
        }
        new.taste = Taste { at_ms, ids: kept };
    }

    let h = &msg["hiding"];
    if let Some(at_ms) = time(h, "at_ms", mine.hiding.at_ms) {
        let was = &mine.hiding;
        let playlists = h["playlists"].as_array().map(|all| {
            let mut kept: Vec<(String, String)> = Vec::new();
            for p in all.iter().take(MOST_IDS) {
                let Some(id) = p["id"].as_str().and_then(bare) else { continue };
                if !kept.iter().any(|(k, _)| k == id) {
                    kept.push((id.to_owned(), cut(p["title"].as_str().unwrap_or(""))));
                }
            }
            kept
        });
        new.hiding = Hiding {
            at_ms,
            automatic: h["automatic"].as_bool().unwrap_or(was.automatic),
            liked: h["liked"].as_bool().unwrap_or(was.liked),
            playlists: playlists.unwrap_or_else(|| was.playlists.clone()),
        };
    }

    for (id, times) in msg["skips"].as_object().into_iter().flatten().take(MOST_SKIPS) {
        let times = times.as_u64().filter(|n| *n > 0).map(|n| n.min(1000) as u32);
        if let Some(times) = times.filter(|_| video_id_ok(id)) {
            let here = new.skips.entry(id.clone()).or_default();
            *here = times.max(*here);
        }
    }

    for (id, p) in msg["places"].as_object().into_iter().flatten().take(MOST_PLACES) {
        let last = mine.places.get(id).map_or(0, |here| here.at_ms);
        let (Some(at_ms), Some(s), Some(of)) =
            (time(p, "at_ms", last), p["s"].as_u64(), p["of"].as_u64())
        else {
            continue;
        };
        if video_id_ok(id) && s <= of && of <= 86_400 {
            new.places.insert(id.clone(), Place { at_ms, s: s as u32, of: of as u32 });
        }
    }

    let last = mine.mixes.as_ref().map_or(0, |m| m.made_ms);
    if let Some(mixes) = take_mixes(&msg["mixes"], account, |m| time(m, "made_ms", last)) {
        new.mixes = Some(mixes);
    }
    new
}

fn take_mixes(
    m: &Value,
    account: Option<&str>,
    time: impl Fn(&Value) -> Option<i64>,
) -> Option<Mixes> {
    let made_ms = time(m)?;
    let whose = m["account"].as_str().filter(|a| Some(*a) == account)?;
    let day = m["day"].as_str().filter(|d| day_number(d).is_some())?;
    let list = |l: &Value| {
        let mut songs = Vec::new();
        for s in l["songs"].as_array()?.iter().take(MOST_SONGS) {
            if let Some(mut song) = song_from_wire(s) {
                song.title = cut(&song.title);
                songs.push(song);
            }
        }
        let title = cut(l["title"].as_str().unwrap_or(""));
        let discover = l["discover"].as_bool().unwrap_or(false);
        (!songs.is_empty()).then_some(List { discover, title, songs })
    };
    let lists: Vec<List> =
        m["lists"].as_array()?.iter().take(MOST_LISTS).filter_map(list).collect();
    if lists.is_empty() {
        return None;
    }
    Some(Mixes { made_ms, day: day.to_owned(), account: whose.to_owned(), lists })
}

/// `2026-01-31` as For you counts days (from 1 January of the year 1), and back.
pub fn day_number(day: &str) -> Option<i64> {
    let parts: Vec<&str> = day.split('-').collect();
    let &[y, m, d] = parts.as_slice() else { return None };
    if (y.len(), m.len(), d.len()) != (4, 2, 2) {
        return None;
    }
    let (y, m, d) = (y.parse::<i64>().ok()?, m.parse::<i64>().ok()?, d.parse::<i64>().ok()?);
    // Howard Hinnant's days_from_civil, on a count that starts at the year 1.
    let shifted = if m <= 2 { y - 1 } else { y };
    let (era, month) = (shifted.div_euclid(400), (m + 9) % 12);
    let (yoe, doy) = (shifted.rem_euclid(400), (153 * month + 2) / 5 + d - 1);
    let n = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 305;
    (day_name(n) == day).then_some(n)
}

pub fn day_name(n: i64) -> String {
    let z = n + 305;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        serde_json::from_str(include_str!("../../../../../../docs/xrnzic/sync-sample.json"))
            .unwrap()
    }

    /// What a device that has `parts` holds: heard from scratch, long after.
    fn holding(parts: &Value) -> Shared {
        let whose = parts["mixes"]["account"].as_str();
        take(&Shared::default(), parts, whose, i64::MAX / 2)
    }

    #[test]
    fn the_sample_both_apps_are_held_to() {
        let all = sample();
        let now = all["now_ms"].as_i64().unwrap();
        let ours = account(all["channel"].as_str());
        assert_eq!(ours.as_deref(), all["account"].as_str());
        // Every field there is survives a round trip.
        assert_eq!(holding(&all["message"]).message(true), all["message"]);

        let mine = holding(&all["mine"]);
        assert_eq!(Value::Object(mine.parts(true)), all["mine"]);
        let cases = all["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 20);
        for case in cases {
            let whose = match case.get("account") {
                Some(a) => a.as_str().map(str::to_owned),
                None => ours.clone(),
            };
            let after = take(&mine, &case["message"], whose.as_deref(), now);
            assert_eq!(Value::Object(after.parts(true)), case["after"], "{}", case["name"]);
        }
    }

    #[test]
    fn whose_mixes() {
        assert_eq!(account(Some("")).as_deref(), Some(""), "signed out");
        assert_eq!(account(None), None, "signed in, channel unknown");
    }

    #[test]
    fn a_long_message_goes_without_its_mixes() {
        let mut all = holding(&sample()["mine"]);
        let lists = &mut all.mixes.as_mut().unwrap().lists;
        let song = SongItem { title: "x".repeat(1000), ..lists[0].songs[0].clone() };
        lists[0].songs = vec![song; 250];
        let msg = all.message(true);
        assert!(msg.get("mixes").is_none() && msg["taste"]["ids"].is_array());
    }

    #[test]
    fn what_arrives_is_capped() {
        let ids: Vec<String> = (0..2000).map(|i| format!("PLmany{i}")).collect();
        let song = json!({ "id": "aaaaaaaaaa1", "title": "t".repeat(5000) });
        let msg = json!({
            "taste": { "at_ms": 5, "ids": ids },
            "mixes": { "made_ms": 5, "day": "2026-01-31", "account": "",
                       "lists": vec![json!({ "songs": vec![song; 900] }); 40] },
        });
        let got = take(&Shared::default(), &msg, Some(""), 10);
        assert_eq!(got.taste.ids.len(), MOST_IDS);
        let mixes = got.mixes.unwrap();
        assert_eq!((mixes.lists.len(), mixes.lists[0].songs.len()), (MOST_LISTS, MOST_SONGS));
        assert_eq!(mixes.lists[0].songs[0].title.len(), MOST_TEXT);
    }

    #[test]
    fn only_youtubes_playlists_travel() {
        assert_eq!(bare("VLPLa"), Some("PLa"));
        assert_eq!(bare("VLLM"), Some("LM"));
        for id in ["LOCALPLAYLIST:3", crate::state::ON_REPEAT_ID, "LOCALFORYOU:0", "", "../x"] {
            assert_eq!(bare(id), None, "{id}");
        }
    }

    #[test]
    fn days_have_names() {
        // chrono's `num_days_from_ce`, which the window counts with.
        for (n, day) in [(1, "0001-01-01"), (719_163, "1970-01-01"), (739_647, "2026-01-31")] {
            assert_eq!((day_name(n).as_str(), day_number(day)), (day, Some(n)));
        }
        assert_eq!(day_number("2024-02-29").map(day_name).as_deref(), Some("2024-02-29"));
        for bad in ["2026-02-30", "2026-1-31", "soon", "2026-13-01", "-026-01-01"] {
            assert_eq!(day_number(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_change_is_always_later_than_the_last() {
        assert_eq!((stamp(5, 9), stamp(9, 5)), (9, 10));
    }
}
