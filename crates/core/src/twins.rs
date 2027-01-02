//! A song and its music video hold the same words at other moments: the video has an intro, a break,
//! or is another performance. YouTube rarely says where, so the app listens to both once, keeps
//! what it finds and times the lyrics by it. `docs/xrnzic/twins.md` has the rules, which the phone
//! app follows too.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use innertube::{Segment, SongItem};
use serde::{Deserialize, Serialize};

use crate::db::now_secs;
use crate::lyrics::Lyrics;
use crate::orchestrator::PlaybackData;
use crate::rt;
use crate::state::AppState;

pub mod align;

/// Raised when [`align`] finds other moments than it did: everything is listened to again.
const VERSION: u32 = 1;
const KEPT: usize = 300;
/// A video longer than this is not its song.
const LONGEST_SECS: usize = 15 * 60;
/// After either could not be had.
const AGAIN_SECS: i64 = 10 * 60;
const PATIENCE: Duration = Duration::from_secs(90);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Pair {
    song: String,
    video: String,
    /// Each a start in the song, one in the video and a length, in milliseconds. `None`: the video
    /// plays something else.
    map: Option<Vec<(i64, i64, i64)>>,
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    version: u32,
    /// The last one learnt is at the end.
    pairs: Vec<Pair>,
}

#[derive(Default)]
struct Board {
    /// `None` until the file is read.
    known: Option<Vec<Pair>>,
    /// The song and the video to listen to next. Only the last one asked for is still played.
    waiting: Option<(String, String)>,
    working: bool,
    failed: HashMap<(String, String), i64>,
}

static BOARD: Mutex<Option<Board>> = Mutex::new(None);

fn board<T>(st: &AppState, f: impl FnOnce(&mut Board) -> T) -> T {
    let mut b = BOARD.lock().unwrap_or_else(|e| e.into_inner());
    let b = b.get_or_insert_with(Board::default);
    if b.known.is_none() {
        b.known = Some(read(file(st)));
    }
    f(b)
}

impl Board {
    fn pair(&self, song: &str, video: &str) -> Option<&Pair> {
        self.known.iter().flatten().find(|p| p.song == song && p.video == video)
    }

    /// Put what was learnt in a row that came without it. True when it is there now.
    fn fill(&self, row: &mut SongItem) -> bool {
        if !row.counterpart_segments.is_empty() {
            return true;
        }
        let Some((song, video)) = ids(row) else { return false };
        let Some(map) = self.pair(&song, &video).and_then(|p| p.map.as_ref()) else { return false };
        row.counterpart_segments = map
            .iter()
            .map(|&(song, video, duration_ms)| {
                let (start_ms, twin_start_ms) =
                    if row.is_video { (video, song) } else { (song, video) };
                Segment { start_ms, twin_start_ms, duration_ms }
            })
            .collect();
        row.counterpart_segments.sort_by_key(|s| s.start_ms);
        true
    }

    /// Have the two listened to, unless that was done or just failed. True when somebody has to
    /// start.
    fn want(&mut self, song: &str, video: &str, now: i64) -> bool {
        let pair = (song.to_owned(), video.to_owned());
        let rests = self.failed.get(&pair).is_some_and(|at| now < at + AGAIN_SECS);
        if rests || self.pair(song, video).is_some() {
            return false;
        }
        self.waiting = Some(pair);
        !std::mem::replace(&mut self.working, true)
    }

    fn next(&mut self) -> Option<(String, String)> {
        // Asked for again while it was being listened to.
        let next = self.waiting.take().filter(|(s, v)| self.pair(s, v).is_none());
        self.working = next.is_some();
        next
    }

    fn learn(&mut self, pair: Pair) {
        let known = self.known.get_or_insert_default();
        known.retain(|p| (&p.song, &p.video) != (&pair.song, &pair.video));
        known.push(pair);
        let over = known.len().saturating_sub(KEPT);
        known.drain(..over);
    }
}

/// The song's id and the video's.
fn ids(row: &SongItem) -> Option<(String, String)> {
    let (own, other) = (row.video_id.clone(), row.counterpart.clone()?);
    Some(if row.is_video { (other, own) } else { (own, other) })
}

/// Give a row whose two versions YouTube pairs without saying where they meet what was learnt.
pub fn fill(st: &AppState, row: &mut SongItem) -> bool {
    row.counterpart.is_some() && board(st, |b| b.fill(row))
}

/// The same, and have it learnt when it is not known yet.
pub fn fill_or_ask(st: &AppState, row: &mut SongItem) {
    if let Some((song, video)) = ids(row).filter(|_| !fill(st, row)) {
        ask(st, &song, &video);
    }
}

/// Listen to both, once. `lyrics-updated` follows for the video when its lyrics can be timed.
pub fn ask(st: &AppState, song: &str, video: &str) {
    if [song, video].iter().any(|id| id.is_empty() || crate::local::is_local_song(id)) {
        return;
    }
    if board(st, |b| b.want(song, video, now_secs())) {
        let app = st.app.clone();
        rt::spawn(async move {
            let Some(st) = app.try_state() else { return };
            while let Some((song, video)) = board(&st, Board::next) {
                work(&st, song, video).await;
            }
        });
    }
}

async fn work(st: &AppState, song: String, video: String) {
    match listen(st, &song, &video).await {
        Ok(map) => {
            tracing::debug!(%song, %video, stretches = ?map.as_ref().map(Vec::len), "twins: listened");
            let timed = map.is_some();
            let map = map
                .map(|m| m.iter().map(|s| (s.start_ms, s.twin_start_ms, s.duration_ms)).collect());
            board(st, |b| b.learn(Pair { song, video: video.clone(), map }));
            save(st);
            if timed {
                let _ = st.app.emit("lyrics-updated", &video);
            }
        }
        Err(e) => {
            tracing::debug!(%song, %video, "twins: {e}");
            board(st, |b| b.failed.insert((song, video), now_secs()));
        }
    }
}

async fn listen(st: &AppState, song: &str, video: &str) -> Result<Option<Vec<Segment>>, String> {
    let (song, video) = (sound(st, song).await?, sound(st, video).await?);
    if song.len().max(video.len()) >= LONGEST_SECS * align::RATE {
        return Ok(None);
    }
    rt::spawn_blocking(move || align::align(&song, &video)).await.map_err(|e| e.to_string())
}

async fn sound(st: &AppState, id: &str) -> Result<Vec<f32>, String> {
    let data = st.resolve(id, false, 0).await.map_err(|e| e.to_string())?;
    hear(data, file(st).with_extension("sound")).await
}

async fn hear(data: PlaybackData, part: PathBuf) -> Result<Vec<f32>, String> {
    if data.live {
        return Err("still live".into());
    }
    let from = crate::state::mpv_stream_url(&data);
    let read = move || {
        let (rate, secs) = (align::RATE as u32, LONGEST_SECS as f64);
        player::samples(&from, &data.headers, rate, secs, PATIENCE, &part)
    };
    let sound = rt::spawn_blocking(read).await.map_err(|e| e.to_string())?;
    sound.map_err(|e| e.to_string())
}

/// Lyrics without their times, for as long as nobody knows when this version sings them.
pub fn plain(mut l: Lyrics) -> Lyrics {
    l.synced = false;
    for line in &mut l.lines {
        (line.time_ms, line.end_time_ms, line.words, line.romanized_words) =
            (None, None, None, None);
    }
    l
}

fn file(st: &AppState) -> PathBuf {
    st.cache_dir.with_file_name("twins.json")
}

fn read(path: PathBuf) -> Vec<Pair> {
    let kept = std::fs::read(path).ok().and_then(|f| serde_json::from_slice::<Kept>(&f).ok());
    kept.filter(|k| k.version == VERSION).map(|k| k.pairs).unwrap_or_default()
}

fn save(st: &AppState) {
    let pairs = board(st, |b| b.known.clone().unwrap_or_default());
    write(file(st), &Kept { version: VERSION, pairs });
}

fn write(path: PathBuf, kept: &Kept) {
    let Ok(json) = serde_json::to_vec(kept) else { return };
    let part = path.with_extension("part");
    if let Err(e) = std::fs::write(&part, json).and_then(|()| std::fs::rename(&part, &path)) {
        tracing::debug!("twins: not kept: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn learnt(map: Option<Vec<(i64, i64, i64)>>) -> Board {
        let mut b = Board { known: Some(Vec::new()), ..Board::default() };
        b.learn(Pair { song: "song".into(), video: "video".into(), map });
        b
    }

    fn row(id: &str, other: &str, is_video: bool) -> SongItem {
        SongItem {
            video_id: id.into(),
            counterpart: Some(other.into()),
            is_video,
            ..Default::default()
        }
    }

    #[test]
    fn either_version_is_given_the_way_to_the_other() {
        let b = learnt(Some(vec![(0, 5000, 20_000), (20_000, 31_000, 9000)]));
        let seg =
            |start_ms, twin_start_ms, duration_ms| Segment { start_ms, twin_start_ms, duration_ms };
        let (mut song, mut video) = (row("song", "video", false), row("video", "song", true));
        assert!(b.fill(&mut song) && b.fill(&mut video));
        assert_eq!(song.counterpart_segments, [seg(0, 5000, 20_000), seg(20_000, 31_000, 9000)]);
        assert_eq!(video.counterpart_segments, [seg(5000, 0, 20_000), seg(31_000, 20_000, 9000)]);

        // What YouTube says stands, and what plays something else has no moments.
        let mut told = row("song", "video", false);
        told.counterpart_segments = vec![seg(0, 1, 2)];
        assert!(b.fill(&mut told));
        assert_eq!(told.counterpart_segments, [seg(0, 1, 2)]);
        let mut other = row("song", "video", false);
        assert!(!learnt(None).fill(&mut other) && other.counterpart_segments.is_empty());
    }

    #[test]
    fn a_pair_is_listened_to_once_and_only_the_last_one_waits() {
        let mut b = learnt(None);
        assert!(!b.want("song", "video", 0), "known to be something else");
        assert!(b.want("a", "b", 0));
        assert!(!b.want("c", "d", 0), "somebody is at it");
        assert_eq!(b.next(), Some(("c".into(), "d".into())), "a and b were skipped");
        b.want("c", "d", 0);
        b.learn(Pair { song: "c".into(), video: "d".into(), map: None });
        assert_eq!(b.next(), None);
        b.failed.insert(("a".into(), "b".into()), 100);
        assert!(!b.want("a", "b", 100 + AGAIN_SECS - 1));
        assert!(b.want("a", "b", 100 + AGAIN_SECS));
    }

    #[test]
    fn what_was_learnt_is_kept() {
        let dir = std::env::temp_dir().join(format!("xrnzic-twins-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("twins.json");
        assert!(read(path.clone()).is_empty());
        let mut b = learnt(Some(vec![(0, 1, 2)]));
        for i in 0..KEPT - 1 {
            b.learn(Pair { song: format!("{i}"), video: "v".into(), map: None });
        }
        let pairs = b.known.clone().unwrap();
        assert_eq!((pairs.len(), pairs[0].song.as_str()), (KEPT, "song"));
        write(path.clone(), &Kept { version: VERSION, pairs: pairs.clone() });
        assert_eq!(read(path.clone()), pairs);
        b.learn(Pair { song: "one more".into(), video: "v".into(), map: None });
        assert!(b.pair("song", "video").is_none() && b.pair("one more", "v").is_some());
        write(path.clone(), &Kept { version: VERSION + 1, pairs });
        assert!(read(path).is_empty(), "found by another way of listening");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Live: two songs and their videos, whose moments YouTube does say, listened to as the app does.
///
///   cargo test --lib -p limusic-core the_moments_are_those_youtube_says -- --ignored --nocapture
#[cfg(test)]
mod live {
    use std::collections::HashSet;
    use std::sync::Arc;

    use innertube::{AudioQuality, Clients, InnerTube, Segment, Session};

    use crate::cipher::{CipherDeobfuscator, PlayerConfigStore, V8Js};
    use crate::orchestrator::Orchestrator;
    use crate::potoken::PoTokenGenerator;

    const PAIRS: [(&str, &str, &[(i64, i64)]); 2] = [
        ("59nAgJZ5IoE", "uuZE_IRwLNI", &[(0, 5477)]),
        ("wTR_tymnbac", "6GUm5g8SG4o", &[(0, 22_698), (86_439, 123_644)]),
    ];

    #[tokio::test]
    #[ignore = "hits live YouTube"]
    async fn the_moments_are_those_youtube_says() {
        let dir = std::env::temp_dir().join(format!("xrnzic-twins-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::audioproxy::start();
        let vd = InnerTube::new(Session::default(), None).unwrap().fetch_visitor_data().await;
        let session =
            Session { visitor_data: Some(vd.expect("visitorData")), ..Session::default() };
        let config = Arc::new(PlayerConfigStore::new(&dir));
        config.refresh_rate_limited().await;
        let cipher = Arc::new(CipherDeobfuscator::new(Arc::new(V8Js), &dir, config));
        let db = Arc::new(crate::db::Db::open(std::path::Path::new(":memory:")).unwrap());
        let it = InnerTube::new(session, None).unwrap();
        let orch =
            Orchestrator::new(it, Clients::bundled(), cipher, Arc::new(PoTokenGenerator::new(db)));
        for (song, video, says) in PAIRS {
            let mut both = Vec::new();
            for id in [song, video] {
                let begun = std::time::Instant::now();
                let got = orch.resolve(id, false, AudioQuality::High, &HashSet::new()).await;
                let found = begun.elapsed();
                let sound = super::hear(got.expect("resolve"), dir.join("part")).await.unwrap();
                let secs = sound.len() / super::align::RATE;
                println!(
                    "{id}: {secs} s of sound, {found:?} to find, {:?} in all",
                    begun.elapsed()
                );
                both.push(sound);
            }
            let begun = std::time::Instant::now();
            let map: Vec<Segment> = super::align::align(&both[0], &both[1]).expect("one song");
            println!("{map:?} in {:?}", begun.elapsed());
            assert_eq!(map.len(), says.len());
            for (s, (start, twin)) in map.iter().zip(says) {
                let off = (s.twin_start_ms - s.start_ms) - (twin - start);
                assert!(off.abs() <= 30 && (s.start_ms - start).abs() < 1000, "{off} ms off");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
