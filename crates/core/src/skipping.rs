//! Jumping over what isn't music: talk, credits and adverts in a video, as SponsorBlock's
//! volunteers marked them. `docs/xrnzic/skipping.md` has the rules, which the phone app follows too.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::db::{now_secs, Db};
use crate::state::AppState;

/// On until switched off.
pub const KEY: &str = "xrnzic_skip_parts";
/// Told to the window after a jump: `{ "secs": 12.5 }`.
pub const SKIPPED: &str = "xrnzic-skipped";

const HOST: &str = "https://sponsor.ajay.app";
const CATEGORIES: [&str; 4] = ["music_offtopic", "sponsor", "selfpromo", "interaction"];
const KEPT_SECS: i64 = 7 * 86_400;
const NOTHING_SECS: i64 = 86_400;
/// So many answers are kept, the newest.
const KEPT: usize = 2_000;
/// How far before the end a part that runs to it lands: the song then ends by itself.
const TAIL: f64 = 0.2;
/// A tick further on than this was a seek.
const STEP: f64 = 3.;

/// One mark as the service sends it, and as a downloaded song keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub category: String,
    pub action_type: String,
    pub segment: (f64, f64),
    #[serde(default)]
    pub video_duration: f64,
}

/// The parts to jump in something `length` seconds long (0: not known), in order.
pub fn parts(marks: &[Mark], length: f64) -> Vec<(f64, f64)> {
    let fits = |m: &&Mark| {
        length <= 0. || m.video_duration <= 0. || (m.video_duration - length).abs() <= 2.
    };
    let mut all: Vec<(f64, f64)> = marks
        .iter()
        .filter(|m| m.action_type == "skip" && CATEGORIES.contains(&m.category.as_str()))
        .filter(|m| m.segment.0 >= 0. && m.segment.1 > m.segment.0 && m.segment.1.is_finite())
        .filter(fits)
        .map(|m| m.segment)
        .collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (from, to) in all {
        match out.last_mut() {
            Some(last) if from - last.1 < 1. => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out.retain(|p| p.1 - p.0 >= 1.);
    for p in &mut out {
        if p.0 < 0.5 {
            p.0 = 0.;
        }
        if length > 0. && p.1 > length - 1.5 {
            p.1 = length;
        }
    }
    let total: f64 = out.iter().map(|p| p.1 - p.0).sum();
    if length > 0. && total > length * 0.8 {
        out.clear();
    }
    out
}

/// The song playing, its marks, and which parts were jumped or are being played on purpose.
#[derive(Default)]
struct Now {
    id: String,
    marks: Vec<Mark>,
    last: Option<f64>,
    /// It faded in, so its first tick is seconds into it and still counts as played from the start.
    faded: bool,
    done: HashSet<usize>,
    /// The part a seek landed in: it plays until the position leaves it.
    sat: Option<usize>,
}

impl Now {
    /// Where to jump from `pos`, if anywhere.
    fn tick(&mut self, pos: f64, length: f64) -> Option<f64> {
        let again = pos < 0.5 && self.last.is_some_and(|l| l >= 0.5);
        if again {
            self.done.clear();
            self.sat = None;
        }
        let played = match self.last {
            None => pos < 1. || self.faded,
            Some(last) => again || (pos >= last && pos - last < STEP),
        };
        self.last = Some(pos);
        let parts = parts(&self.marks, length);
        let Some(i) = parts.iter().position(|p| pos >= p.0 && pos < p.1) else {
            self.sat = None;
            return None;
        };
        if !played {
            self.sat = Some(i);
        }
        if self.sat == Some(i) || self.done.contains(&i) {
            return None;
        }
        self.done.insert(i);
        let to = parts[i].1;
        let to = if length > 0. { to.min(length - TAIL) } else { to };
        (to > pos + 0.3).then_some(to)
    }
}

/// What mpv is on ([`AppState::playing_now`]).
pub(crate) struct Playing {
    pub id: String,
    pub length: f64,
    pub fading: bool,
    pub episode: bool,
    pub live: bool,
    pub paused: bool,
}

static FADED: AtomicBool = AtomicBool::new(false);
static NOW: Mutex<Option<Now>> = Mutex::new(None);
/// Answers by song, and when each came.
type Answers = HashMap<String, (i64, Vec<Mark>)>;
/// `None` until the file is read.
static ANSWERS: Mutex<Option<Answers>> = Mutex::new(None);

pub fn enabled(db: &Db) -> bool {
    db.get_setting(KEY).as_deref() != Some("false")
}

/// Every position mpv reports while music plays.
pub async fn tick(st: &AppState, pos: f64) {
    let Some(Playing { id, length, fading, live, .. }) = st.playing_now() else { return };
    if fading {
        // Two songs at once: whichever comes out of it is a new play.
        FADED.store(true, Ordering::Relaxed);
        *NOW.lock().unwrap() = None;
        return;
    }
    let to = {
        let mut now = NOW.lock().unwrap();
        if now.as_ref().map(|n| n.id.as_str()) != Some(id.as_str()) {
            let faded = FADED.swap(false, Ordering::Relaxed);
            *now = Some(Now { id: id.clone(), faded, ..Default::default() });
            if enabled(&st.db) && !live && askable(&id) {
                let file = file(st);
                crate::rt::spawn(async move { learn(id, &file).await });
            }
        }
        now.as_mut().and_then(|n| n.tick(pos, length))
    };
    let Some(to) = to.filter(|_| enabled(&st.db)) else { return };
    // Everyone in a room hears the same thing.
    if st.lt.in_room().await {
        return;
    }
    if st.user_seek(to).await.is_ok() {
        tracing::info!(from = pos, to, "skipped a part that isn't music");
        let _ = st.app.emit(SKIPPED, serde_json::json!({ "secs": to - pos }));
    }
}

/// YouTube's own ids only: a file or an upload is nothing the service knows.
fn askable(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

async fn learn(id: String, file: &Path) {
    let marks = marks(&id, file).await;
    if let Some(now) = NOW.lock().unwrap().as_mut().filter(|n| n.id == id) {
        now.marks = marks.unwrap_or_default();
    }
}

/// What is marked in `id`: with its download, from the last answer, or asked for. `None` when the
/// service could not say.
pub async fn marks(id: &str, file: &Path) -> Option<Vec<Mark>> {
    if let Some(marks) = crate::downloads::marks(id) {
        return Some(marks);
    }
    let now = now_secs();
    let known = ANSWERS.lock().unwrap().get_or_insert_with(|| kept(file, now)).get(id).cloned();
    if let Some(answer) = known.filter(|a| fresh(a, now)) {
        return Some(answer.1);
    }
    let marks = ask(id).await.map_err(|e| tracing::debug!("sponsorblock: {e}")).ok()?;
    keep(ANSWERS.lock().unwrap().get_or_insert_default(), id, (now, marks.clone()), file);
    Some(marks)
}

fn fresh((at, marks): &(i64, Vec<Mark>), now: i64) -> bool {
    (0..if marks.is_empty() { NOTHING_SECS } else { KEPT_SECS }).contains(&(now - at))
}

pub fn file(st: &AppState) -> PathBuf {
    st.cache_dir.with_file_name("parts.json")
}

/// The answers of earlier runs that still count.
fn kept(file: &Path, now: i64) -> Answers {
    let read = std::fs::read(file).ok().and_then(|f| serde_json::from_slice::<Answers>(&f).ok());
    let mut answers = read.unwrap_or_default();
    answers.retain(|_, a| fresh(a, now));
    answers
}

fn keep(answers: &mut Answers, id: &str, answer: (i64, Vec<Mark>), file: &Path) {
    answers.insert(id.to_owned(), answer);
    while answers.len() > KEPT {
        let oldest = answers.iter().min_by_key(|(_, (at, _))| *at).map(|(id, _)| id.clone());
        answers.remove(&oldest.unwrap_or_default());
    }
    let part = file.with_extension("part");
    let json = serde_json::to_vec(answers).unwrap_or_default();
    if let Err(e) = std::fs::write(&part, json).and_then(|()| std::fs::rename(&part, file)) {
        tracing::debug!("sponsorblock's answer not kept: {e}");
    }
}

/// The first four hex digits of the id's SHA-256: all the service is told.
fn prefix(id: &str) -> String {
    Sha256::digest(id).iter().take(2).map(|b| format!("{b:02x}")).collect()
}

fn url(id: &str) -> String {
    let list = |all: &[&str]| urlencoding::encode(&serde_json::json!(all).to_string()).into_owned();
    format!(
        "{HOST}/api/skipSegments/{}?categories={}&actionTypes={}",
        prefix(id),
        list(&CATEGORIES),
        list(&["skip"])
    )
}

/// The marks of `id` among the videos whose hash starts the same.
fn read(body: &[u8], id: &str) -> Result<Vec<Mark>, serde_json::Error> {
    #[derive(Deserialize)]
    struct Video {
        #[serde(rename = "videoID")]
        id: String,
        segments: Vec<Mark>,
    }
    let all: Vec<Video> = serde_json::from_slice(body)?;
    Ok(all.into_iter().filter(|v| v.id == id).flat_map(|v| v.segments).collect())
}

async fn ask(id: &str) -> Result<Vec<Mark>, String> {
    let request = crate::http::client().get(url(id)).timeout(Duration::from_secs(5));
    let answer = request.send().await.map_err(|e| e.without_url().to_string())?;
    if answer.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    if !answer.status().is_success() {
        return Err(answer.status().to_string());
    }
    let body = answer.bytes().await.map_err(|e| e.without_url().to_string())?;
    read(&body, id).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../../docs/xrnzic/skip-sample.json");

    fn mark(from: f64, to: f64) -> Mark {
        Mark {
            category: "music_offtopic".into(),
            action_type: "skip".into(),
            segment: (from, to),
            video_duration: 200.,
        }
    }

    fn playing(marks: Vec<Mark>) -> Now {
        Now { marks, ..Default::default() }
    }

    #[test]
    fn the_sample_both_apps_are_held_to() {
        let sample: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
        assert_eq!(prefix(sample["video"].as_str().unwrap()), sample["prefix"].as_str().unwrap());
        for case in sample["cases"].as_array().unwrap() {
            let marks: Vec<Mark> = serde_json::from_value(case["answer"].clone()).unwrap();
            let want: Vec<(f64, f64)> = serde_json::from_value(case["parts"].clone()).unwrap();
            assert_eq!(parts(&marks, case["length"].as_f64().unwrap()), want, "{}", case["name"]);
        }
    }

    /// They lived as long as the app ran, so each start asked about the same songs again.
    #[test]
    fn answers_outlive_the_app_for_a_week_and_nothing_for_a_day() {
        let dir = std::env::temp_dir().join(format!("xrnzic-parts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("parts.json");
        assert!(kept(&file, 0).is_empty());
        let mut answers = Answers::new();
        keep(&mut answers, "marked", (1_000, vec![mark(0., 10.)]), &file);
        keep(&mut answers, "nothing", (1_000, vec![]), &file);
        assert_eq!(kept(&file, 1_000), answers);
        let left = |now| kept(&file, now).into_keys().collect::<Vec<_>>();
        assert_eq!(left(1_000 + NOTHING_SECS), ["marked"]);
        assert!(left(1_000 + KEPT_SECS).is_empty());
        // Not for ever more of them either.
        let mut many: Answers = (0..KEPT as i64).map(|i| (i.to_string(), (i, vec![]))).collect();
        keep(&mut many, "new", (9_999, vec![]), &file);
        assert_eq!(kept(&file, 9_999).len(), KEPT);
        assert!(!many.contains_key("0") && many.contains_key("new"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_part_is_jumped_once_when_played_into() {
        let mut now = playing(vec![mark(0., 10.), mark(50., 60.)]);
        assert_eq!(now.tick(0.1, 200.), Some(10.));
        assert_eq!(now.tick(9.9, 200.), None, "a seek that landed short");
        assert_eq!(now.tick(10.1, 200.), None);
        assert_eq!(now.tick(49.9, 200.), None);
        assert_eq!(now.tick(50.1, 200.), Some(60.));
    }

    #[test]
    fn a_seek_into_a_part_plays_it() {
        let mut now = playing(vec![mark(50., 60.)]);
        now.tick(0.1, 200.);
        assert_eq!(now.tick(55., 200.), None);
        assert_eq!(now.tick(55.3, 200.), None);
        now.tick(40., 200.);
        now.tick(49.8, 200.);
        assert_eq!(now.tick(49.9, 200.), None);
        assert_eq!(now.tick(50.1, 200.), Some(60.), "left and come back to");
    }

    #[test]
    fn a_song_opened_midway_is_a_seek() {
        assert_eq!(playing(vec![mark(50., 60.)]).tick(55., 200.), None);
    }

    #[test]
    fn a_song_that_faded_in_was_played_from_its_start() {
        let mut now = Now { faded: true, ..playing(vec![mark(0., 10.)]) };
        assert_eq!(now.tick(6., 200.), Some(10.));
    }

    #[test]
    fn the_start_again_is_a_new_play() {
        let mut now = playing(vec![mark(0., 10.)]);
        assert_eq!(now.tick(0.1, 200.), Some(10.));
        now.tick(120., 200.);
        assert_eq!(now.tick(0.2, 200.), Some(10.));
    }

    #[test]
    fn marks_that_come_late_still_count() {
        let mut now = playing(vec![]);
        now.tick(0.1, 200.);
        now.tick(0.9, 200.);
        now.marks = vec![mark(0., 10.)];
        assert_eq!(now.tick(1.2, 200.), Some(10.));
    }

    #[test]
    fn the_end_is_left_to_the_player() {
        let mut now = playing(vec![mark(180., 200.)]);
        now.tick(179.9, 200.);
        assert_eq!(now.tick(180.1, 200.), Some(199.8));
    }

    #[test]
    fn only_the_hash_is_told() {
        let asked = url("9bZkp7q19f0");
        assert!(!asked.contains("9bZkp7q19f0"), "{asked}");
        assert!(asked.contains("music_offtopic"));
        assert!(!askable("LOCAL:/music/a.mp3") && askable("9bZkp7q19f0"));
        let body = br#"[{"videoID":"other","segments":[{"category":"sponsor","actionType":"skip","segment":[1,5]}]},
            {"videoID":"9bZkp7q19f0","segments":[{"category":"music_offtopic","actionType":"skip","segment":[0,4.013],"videoDuration":252.241}]}]"#;
        let marks = read(body, "9bZkp7q19f0").unwrap();
        assert_eq!((marks.len(), marks[0].segment), (1, (0., 4.013)));
    }
}
