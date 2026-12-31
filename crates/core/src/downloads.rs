//! Songs kept on this machine, so they play with no network: single ones, and whole playlists and
//! albums, which stay up to date. The songs are files in `downloads/`, what is known of them is in
//! `downloads/index.json`. `docs/xrnzic/downloads.md` has the rules.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use innertube::{AlbumPage, PlaylistPage, SongItem};
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;

use crate::audioproxy::no_stall;
use crate::db::now_secs;
use crate::orchestrator::PlaybackData;
use crate::skipping::Mark;
use crate::state::{parse_duration_ms, AppState};

/// The page of every downloaded song. It starts with `LOCAL` because no YouTube link leads to it.
pub const ID: &str = "LOCALDOWNLOADS";
/// What a downloaded song says served it.
pub const CLIENT: &str = "download";
/// Told to the window whenever something here changed.
pub const CHANGED: &str = "xrnzic-downloads";
/// Told to the window when a song asked for by itself can't be had, with why.
pub const FAILED: &str = "xrnzic-download-failed";

/// A whole song in a few requests, each bounded: an open one is served at playing speed
/// (`audioproxy`).
const CHUNK: u64 = 4 * 1024 * 1024;
/// Between two songs, so a long playlist doesn't look like an attack.
const PAUSE: Duration = Duration::from_millis(1500);
/// After YouTube refused.
const REFUSED: Duration = Duration::from_secs(3600);
/// This many songs that can't be had, one after another, are a refusal.
const IN_A_ROW: usize = 5;
const OFFLINE: Duration = Duration::from_secs(60);
const REREAD: Duration = Duration::from_secs(12 * 3600);

/// What a song's file needs to play as its stream would.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct File {
    itag: i64,
    loudness_db: Option<f64>,
    is_video: Option<bool>,
    is_episode: Option<bool>,
    bytes: u64,
    /// The parts that aren't music, to jump them offline too. `None`: the service didn't answer.
    marks: Option<Vec<Mark>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Song {
    song: SongItem,
    /// Asked for by itself, not only with a list.
    alone: bool,
    at: i64,
    file: Option<File>,
}

/// A playlist or album kept whole.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct List {
    pub id: String,
    pub album: bool,
    pub title: String,
    /// An album's artist.
    pub by: Option<String>,
    pub thumbnail: Option<String>,
    pub songs: Vec<SongItem>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    #[serde(deserialize_with = "readable")]
    songs: HashMap<String, Song>,
    lists: Vec<List>,
}

/// The songs that can be read: one that can't is left out, not the end of all the others.
fn readable<'de, D: serde::Deserializer<'de>>(d: D) -> Result<HashMap<String, Song>, D::Error> {
    let all = HashMap::<String, serde_json::Value>::deserialize(d)?;
    let read = |(id, v): (String, serde_json::Value)| match serde_json::from_value(v) {
        Ok(song) => Some((id, song)),
        Err(e) => {
            tracing::warn!("downloads: a song in the index can't be read: {e}");
            None
        }
    };
    Ok(all.into_iter().filter_map(read).collect())
}

/// How far one thing is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    No,
    Some(usize, usize),
    All,
}

struct Store {
    dir: PathBuf,
    index: Index,
    /// Songs that can't be had, until the next launch.
    failed: HashSet<String>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);
static WAKE: OnceLock<tokio::sync::Notify> = OnceLock::new();
/// Waiting out a refusal.
static HELD: AtomicBool = AtomicBool::new(false);

fn wake() -> &'static tokio::sync::Notify {
    WAKE.get_or_init(tokio::sync::Notify::new)
}

fn with<T>(f: impl FnOnce(&mut Store) -> T) -> Option<T> {
    STORE.lock().unwrap().as_mut().map(f)
}

/// Ids name files: YouTube's own have only these letters, and nothing else is downloaded.
fn askable(song: &SongItem) -> bool {
    let id = &song.video_id;
    let plain = id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    !id.is_empty() && id.len() <= 64 && plain
}

impl Index {
    fn wanted(&self, id: &str) -> bool {
        self.songs.get(id).is_some_and(|s| s.alone)
            || self.lists.iter().any(|l| l.songs.iter().any(|s| s.video_id == id))
    }

    /// Takes in the songs of `list`, over the same list as it was.
    fn put_list(&mut self, list: List) {
        for song in list.songs.iter().filter(|s| askable(s)) {
            self.songs.entry(song.video_id.clone()).or_insert_with(|| Song {
                song: crate::pages::shed_queue_context(song.clone()),
                at: now_secs(),
                ..Default::default()
            });
        }
        match self.lists.iter_mut().find(|l| l.id == list.id) {
            Some(old) => *old = list,
            None => self.lists.push(list),
        }
    }

    /// The songs nothing asks for any more, taken out.
    fn sweep(&mut self) -> Vec<String> {
        let gone: Vec<String> = self.songs.keys().filter(|id| !self.wanted(id)).cloned().collect();
        for id in &gone {
            self.songs.remove(id);
        }
        gone
    }
}

impl Store {
    /// `dir` with what it holds. An index that can't be read is set aside, never written over.
    fn open(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("index.json");
        let mut index = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!("downloads: the index can't be read: {e}");
                let _ = std::fs::rename(&path, dir.join(format!("index.bad-{}.json", now_secs())));
                Index::default()
            }),
            Err(_) => Index::default(),
        };
        // A file deleted by hand, or cut short, is fetched again.
        for (id, song) in &mut index.songs {
            let whole =
                |f: &File| std::fs::metadata(dir.join(id)).is_ok_and(|m| m.len() == f.bytes);
            if song.file.as_ref().is_some_and(|f| !whole(f)) {
                song.file = None;
            }
        }
        Store { dir, index, failed: HashSet::new() }
    }

    fn save(&self) {
        let write = || -> std::io::Result<()> {
            // In one piece: straight to the file, every quote and comma is a write of its own, and
            // the window waits for the lock this is under.
            let bytes = serde_json::to_vec(&self.index)?;
            let mut file = tempfile::NamedTempFile::new_in(&self.dir)?;
            std::io::Write::write_all(&mut file, &bytes)?;
            file.persist(self.dir.join("index.json"))?;
            Ok(())
        };
        if let Err(e) = write() {
            tracing::warn!("downloads: could not write the index: {e}");
        }
    }

    fn sweep(&mut self) {
        for id in self.index.sweep() {
            let _ = std::fs::remove_file(self.dir.join(id));
        }
        self.save();
    }

    /// A song that can't be had. One asked for by itself is let go, so it can be asked for again,
    /// and that answers true; in a list it waits for the next launch.
    fn give_up(&mut self, id: &str) -> bool {
        let alone = self.index.songs.get_mut(id).is_some_and(|k| std::mem::take(&mut k.alone));
        self.failed.insert(id.to_owned());
        self.sweep();
        alone
    }

    /// The next song to fetch, the one asked for first leading.
    fn next(&self) -> Option<SongItem> {
        let missing = |(id, s): &(&String, &Song)| s.file.is_none() && !self.failed.contains(*id);
        let first = self.index.songs.iter().filter(missing).min_by_key(|(id, s)| (s.at, *id));
        first.map(|(_, s)| s.song.clone())
    }

    fn kept(&self, ids: impl Iterator<Item = String>) -> Kept {
        let (mut have, mut all) = (0, 0);
        for id in ids.filter(|id| !self.failed.contains(id)) {
            all += 1;
            have += usize::from(self.index.songs.get(&id).is_some_and(|s| s.file.is_some()));
        }
        if have == all {
            Kept::All
        } else {
            Kept::Some(have, all)
        }
    }

    fn page(&self) -> Vec<SongItem> {
        let mut all: Vec<&Song> = self.index.songs.values().filter(|s| s.file.is_some()).collect();
        all.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.song.title.cmp(&b.song.title)));
        all.into_iter().map(|s| s.song.clone()).collect()
    }
}

/// The downloaded copy of `video_id`, when it is whole.
pub fn playback_data(video_id: &str) -> Option<PlaybackData> {
    let (path, file) = with(|s| {
        let file = s.index.songs.get(video_id)?.file.clone()?;
        Some((s.dir.join(video_id), file))
    })??;
    // Deleted by hand while the app runs: streamed now, fetched again behind it.
    let path = path.to_str().filter(|p| Path::new(p).is_file());
    let Some(path) = path else {
        lost(video_id);
        return None;
    };
    let data = crate::local::playback_data(video_id, path).ok()?;
    Some(PlaybackData {
        itag: file.itag,
        loudness_db: file.loudness_db,
        is_video: file.is_video,
        is_episode: file.is_episode,
        stream_client: CLIENT.into(),
        ..data
    })
}

/// The file of `video_id` is gone or doesn't play: it streams from now on, until it is back.
pub fn lost(video_id: &str) {
    let was = with(|s| {
        let had = s.index.songs.get_mut(video_id).and_then(|k| k.file.take()).is_some();
        if had {
            let _ = std::fs::remove_file(s.dir.join(video_id));
            s.save();
        }
        had
    });
    if was == Some(true) {
        wake().notify_one();
    }
}

pub fn marks(video_id: &str) -> Option<Vec<Mark>> {
    with(|s| s.index.songs.get(video_id)?.file.as_ref()?.marks.clone())?
}

pub fn has(video_id: &str) -> bool {
    with(|s| s.index.songs.get(video_id).is_some_and(|k| k.file.is_some())) == Some(true)
}

/// Whether it was asked for by itself, which is what its menu can take back.
pub fn alone(video_id: &str) -> bool {
    with(|s| s.index.songs.get(video_id).is_some_and(|k| k.alone)) == Some(true)
}

pub fn song(video_id: &str) -> Kept {
    with(|s| match s.index.songs.get(video_id) {
        Some(k) if k.file.is_some() => Kept::All,
        Some(_) => Kept::Some(0, 1),
        None => Kept::No,
    })
    .unwrap_or(Kept::No)
}

pub fn list(id: &str) -> Kept {
    with(|s| match s.index.lists.iter().find(|l| l.id == id) {
        Some(l) => s.kept(l.songs.iter().filter(|s| askable(s)).map(|s| s.video_id.clone())),
        None => Kept::No,
    })
    .unwrap_or(Kept::No)
}

/// How many songs are here, how many are still to come, and the bytes.
pub fn totals() -> (usize, usize, u64) {
    with(|s| {
        let files: Vec<&File> = s.index.songs.values().filter_map(|k| k.file.as_ref()).collect();
        let left = s.index.songs.len() - files.len();
        (files.len(), left, files.iter().map(|f| f.bytes).sum())
    })
    .unwrap_or_default()
}

pub fn can(song: &SongItem) -> bool {
    askable(song) && !song.is_upload
}

fn told(st: &AppState) {
    let _ = st.app.emit(CHANGED, serde_json::json!({}));
}

pub fn keep_songs(st: &AppState, songs: &[SongItem]) {
    with(|s| {
        for song in songs.iter().filter(|s| can(s)) {
            s.failed.remove(&song.video_id);
            let kept = s.index.songs.entry(song.video_id.clone()).or_insert_with(|| Song {
                song: crate::pages::shed_queue_context(song.clone()),
                at: now_secs(),
                ..Default::default()
            });
            kept.alone = true;
        }
        s.save();
    });
    wake().notify_one();
    told(st);
}

/// Takes back that `songs` were asked for by themselves. One in a kept list stays with it.
pub fn drop_songs(st: &AppState, songs: &[SongItem]) {
    with(|s| {
        for song in songs {
            if let Some(kept) = s.index.songs.get_mut(&song.video_id) {
                kept.alone = false;
            }
        }
        s.sweep();
    });
    told(st);
}

/// Keeps a playlist or album and its songs. Called again, it is brought up to date.
pub async fn keep_list(st: &Arc<AppState>, id: &str, album: bool) -> Result<(), String> {
    let list = read(st, id, album).await?;
    with(|s| {
        for song in &list.songs {
            s.failed.remove(&song.video_id);
        }
        s.index.put_list(list);
        s.sweep();
    });
    wake().notify_one();
    told(st);
    Ok(())
}

pub fn drop_list(st: &AppState, id: &str) {
    with(|s| {
        s.index.lists.retain(|l| l.id != id);
        s.sweep();
    });
    told(st);
}

pub fn drop_all(st: &AppState) {
    with(|s| {
        s.index.lists.clear();
        for song in s.index.songs.values_mut() {
            song.alone = false;
        }
        s.sweep();
    });
    told(st);
}

async fn read(st: &Arc<AppState>, id: &str, album: bool) -> Result<List, String> {
    let id = id.to_owned();
    if album {
        let page = crate::pages::album(st, id.clone()).await?;
        return Ok(List {
            id,
            album,
            title: page.title.unwrap_or_default(),
            by: page.artist,
            thumbnail: page.thumbnail,
            songs: page.items,
        });
    }
    let (title, songs) = crate::foryou::read(st, &id).await?;
    let thumbnail = songs.first().and_then(|s| s.thumbnail.clone());
    Ok(List { id, album, title, by: None, thumbnail, songs })
}

fn list_page(l: List) -> PlaylistPage {
    PlaylistPage {
        title: Some(l.title),
        subtitle: Some(format!("{} songs", l.songs.len())),
        thumbnail: l.thumbnail,
        description: None,
        privacy: None,
        cover: None,
        items: l.songs,
        continuation: None,
        owned: false,
        collaborative: false,
        contributor: false,
        sort_menu: None,
        suggestions: None,
        owner: None,
        owner_thumbnail: None,
    }
}

/// The page of every song here.
pub fn page() -> PlaylistPage {
    let songs = with(|s| s.page()).unwrap_or_default();
    let thumbnail = songs.first().and_then(|s| s.thumbnail.clone());
    list_page(List { title: "Downloads".into(), thumbnail, songs, ..Default::default() })
}

fn kept_list(id: &str) -> Option<List> {
    with(|s| s.index.lists.iter().find(|l| l.id == id).cloned())?
}

/// A kept playlist's page when YouTube can't be reached.
pub fn offline_playlist(id: &str) -> Option<PlaylistPage> {
    kept_list(id).filter(|l| !l.album).map(list_page)
}

pub fn offline_album(id: &str) -> Option<AlbumPage> {
    let l = kept_list(id).filter(|l| l.album)?;
    Some(AlbumPage {
        title: Some(l.title),
        artist: l.by,
        artist_id: None,
        artist_runs: Vec::new(),
        artist_thumbnail: None,
        subtitle: None,
        second_subtitle: None,
        description: None,
        thumbnail: l.thumbnail,
        items: l.songs,
        continuation: None,
        explicit: false,
        playlist_id: None,
        in_library: false,
        sections: Vec::new(),
        moved_to: None,
    })
}

enum Stop {
    /// This song can't be had; the next one may.
    Gone(String),
    Offline(String),
    Refused,
}

/// Opened at launch: before the queue comes back, so its songs play from here.
pub fn open(data_dir: &Path) {
    *STORE.lock().unwrap() = Some(Store::open(data_dir.join("downloads")));
}

/// Fetches what is missing, one song at a time, as long as the app runs.
pub async fn run(st: Arc<AppState>) {
    tokio::time::sleep(Duration::from_secs(20)).await;
    crate::rt::spawn(follow(st.clone()));
    let mut in_a_row = 0;
    loop {
        let Some(song) = with(|s| s.next()).flatten() else {
            wake().notified().await;
            continue;
        };
        let got = match fetch(&st, &song).await {
            // One after another isn't the songs: YouTube wants a rest.
            Err(Stop::Gone(_)) if in_a_row >= IN_A_ROW => Err(Stop::Refused),
            got => got,
        };
        in_a_row = if matches!(got, Err(Stop::Gone(_))) { in_a_row + 1 } else { 0 };
        let wait = match got {
            Ok(()) => PAUSE,
            Err(Stop::Gone(e)) => {
                tracing::info!("downloads: a song can't be had: {e}");
                if with(|s| s.give_up(&song.video_id)) == Some(true) {
                    let _ = st.app.emit(FAILED, serde_json::json!({ "why": e }));
                }
                PAUSE
            }
            Err(Stop::Offline(e)) => {
                tracing::debug!("downloads: waiting: {e}");
                OFFLINE
            }
            Err(Stop::Refused) => {
                tracing::warn!("downloads: YouTube refused, waiting an hour");
                HELD.store(true, Ordering::Relaxed);
                REFUSED
            }
        };
        told(&st);
        tokio::time::sleep(wait).await;
        HELD.store(false, Ordering::Relaxed);
    }
}

pub fn held() -> bool {
    HELD.load(Ordering::Relaxed)
}

/// Kept lists follow their playlists: new songs come, ones taken out go.
async fn follow(st: Arc<AppState>) {
    loop {
        let lists = with(|s| s.index.lists.clone()).unwrap_or_default();
        for old in lists {
            match read(&st, &old.id, old.album).await {
                // An empty answer is more likely YouTube's trouble than a playlist emptied.
                Ok(new) if !new.songs.is_empty() && new != old => {
                    with(|s| {
                        // Taken off this machine while it was being read.
                        if s.index.lists.iter().any(|l| l.id == new.id) {
                            s.index.put_list(new);
                            s.sweep();
                        }
                    });
                    wake().notify_one();
                    told(&st);
                }
                Ok(_) => {}
                Err(e) => tracing::debug!("downloads: a list was not read again: {e}"),
            }
            tokio::time::sleep(PAUSE).await;
        }
        tokio::time::sleep(REREAD).await;
    }
}

async fn fetch(st: &Arc<AppState>, song: &SongItem) -> Result<(), Stop> {
    let id = song.video_id.as_str();
    let Some(dir) = with(|s| s.dir.clone()) else { return Err(Stop::Gone("no folder".into())) };
    let part = dir.join(format!("{id}.part"));
    let secs = parse_duration_ms(song.duration.as_deref()) / 1000;
    let mut last = None;
    // A kept address may have died; the second one is new.
    for _ in 0..2 {
        let data = match st.resolve(id, song.is_upload, secs).await {
            Ok(d) if d.live || player::is_hls(&d.stream_url) => {
                return Err(Stop::Gone("on air, or in pieces".into()))
            }
            Ok(d) => d,
            Err(e) if crate::http::network_reachable().await => {
                return Err(Stop::Gone(e.to_string()))
            }
            Err(e) => return Err(Stop::Offline(e.to_string())),
        };
        match save(&data, &part).await {
            Ok(bytes) => {
                let marks = crate::skipping::marks(id, &crate::skipping::file(st)).await;
                let file = File {
                    itag: data.itag,
                    loudness_db: data.loudness_db,
                    is_video: data.is_video,
                    is_episode: data.is_episode,
                    bytes,
                    marks,
                };
                return landed(id, &part, file);
            }
            Err(Stop::Refused) => {
                // As when it fails to play: another client is asked the next time.
                st.db.evict_stream(id);
                if data.stream_client == innertube::MAIN_CLIENT {
                    st.orchestrator.mark_web_remix_failed(id).await;
                }
                last = Some(Stop::Refused);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                return Err(e);
            }
        }
    }
    let _ = std::fs::remove_file(&part);
    Err(last.unwrap_or(Stop::Refused))
}

/// The finished file takes its place, unless the song was let go meanwhile.
fn landed(id: &str, part: &Path, file: File) -> Result<(), Stop> {
    let done = with(|s| {
        if let Some(kept) = s.index.songs.get_mut(id) {
            std::fs::rename(part, s.dir.join(id))?;
            kept.file = Some(file);
            s.save();
        } else {
            std::fs::remove_file(part)?;
        }
        std::io::Result::Ok(())
    });
    match done {
        Some(Err(e)) => Err(Stop::Gone(e.to_string())),
        _ => Ok(()),
    }
}

fn total_of(range: &str) -> Option<u64> {
    range.rsplit('/').next()?.parse().ok()
}

/// The whole stream into `part`. Answers its length.
async fn save(data: &PlaybackData, part: &Path) -> Result<u64, Stop> {
    let offline = |e: reqwest::Error| Stop::Offline(e.without_url().to_string());
    let disk = |e: std::io::Error| Stop::Gone(e.to_string());
    let mut file = tokio::fs::File::create(part).await.map_err(disk)?;
    let (mut from, mut total) = (0u64, None);
    while total.is_none_or(|t| from < t) {
        let to = total.map_or(from + CHUNK, |t: u64| t.min(from + CHUNK)) - 1;
        let mut ask = crate::http::client().get(&data.stream_url);
        for (k, v) in &data.headers {
            ask = ask.header(k, v);
        }
        let ask = ask.header(RANGE, format!("bytes={from}-{to}")).send();
        let stalled = |e: std::io::Error| Stop::Offline(e.to_string());
        let mut answer = no_stall(ask).await.map_err(stalled)?.map_err(offline)?;
        match answer.status() {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => return Err(Stop::Refused),
            other => return Err(Stop::Gone(other.to_string())),
        }
        let range = answer.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok());
        total = Some(range.and_then(total_of).ok_or_else(|| Stop::Gone("no length".into()))?);
        let before = from;
        while let Some(bytes) = no_stall(answer.chunk()).await.map_err(stalled)?.map_err(offline)? {
            file.write_all(&bytes).await.map_err(disk)?;
            from += bytes.len() as u64;
        }
        if from == before {
            return Err(Stop::Offline("an empty answer".into()));
        }
    }
    file.flush().await.map_err(disk)?;
    file.sync_all().await.map_err(disk)?;
    Ok(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> SongItem {
        SongItem { video_id: id.into(), title: id.into(), ..Default::default() }
    }

    fn some(id: &str, songs: &[&str]) -> List {
        let songs = songs.iter().map(|s| track(s)).collect();
        List { id: id.into(), title: id.into(), songs, ..Default::default() }
    }

    /// Puts a file of `bytes` in for `id`.
    fn have(s: &mut Store, id: &str, bytes: &[u8]) {
        std::fs::write(s.dir.join(id), bytes).unwrap();
        s.index.songs.get_mut(id).unwrap().file =
            Some(File { bytes: bytes.len() as u64, ..Default::default() });
    }

    #[test]
    fn a_song_stays_while_anything_asks_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path().into());
        s.index.put_list(some("one", &["a", "b"]));
        s.index.put_list(some("two", &["b", "c"]));
        for id in ["a", "b", "c"] {
            have(&mut s, id, b"sound");
        }
        s.index.songs.get_mut("a").unwrap().alone = true;
        s.index.lists.retain(|l| l.id != "one");
        s.sweep();
        assert!(dir.path().join("a").is_file(), "asked for by itself");
        assert!(dir.path().join("b").is_file(), "in the other list");
        s.index.lists.clear();
        s.sweep();
        assert!(!dir.path().join("b").exists() && !dir.path().join("c").exists());
        assert_eq!(s.page().len(), 1);
    }

    #[test]
    fn a_list_read_again_brings_and_takes() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path().into());
        s.index.put_list(some("one", &["a", "b"]));
        have(&mut s, "a", b"sound");
        have(&mut s, "b", b"sound");
        s.index.put_list(some("one", &["b", "c"]));
        s.sweep();
        assert!(!dir.path().join("a").exists());
        assert_eq!(s.next().unwrap().video_id, "c");
        assert_eq!(s.kept(["b", "c"].map(String::from).into_iter()), Kept::Some(1, 2));
        s.failed.insert("c".into());
        assert!(s.next().is_none());
        assert_eq!(s.kept(["b", "c"].map(String::from).into_iter()), Kept::All);
    }

    #[test]
    fn what_is_kept_survives_a_launch_and_a_cut_file_is_fetched_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path().into());
        s.index.put_list(some("one", &["a", "b"]));
        have(&mut s, "a", b"sound");
        have(&mut s, "b", b"sound");
        s.save();
        std::fs::write(dir.path().join("b"), b"so").unwrap();
        let s = Store::open(dir.path().into());
        assert_eq!(s.index.lists.len(), 1);
        assert_eq!(s.page().iter().map(|s| &*s.video_id).collect::<Vec<_>>(), ["a"]);
        assert_eq!(s.next().unwrap().video_id, "b");
    }

    #[test]
    fn one_unreadable_song_does_not_take_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path().into());
        s.index.put_list(some("one", &["a"]));
        let mut index = serde_json::to_value(&s.index).unwrap();
        index["songs"]["b"] = serde_json::json!({ "song": { "title": 1 }, "alone": true });
        std::fs::write(dir.path().join("index.json"), index.to_string()).unwrap();
        let s = Store::open(dir.path().into());
        assert_eq!(s.index.songs.keys().collect::<Vec<_>>(), ["a"]);
        assert_eq!(s.index.lists.len(), 1);
    }

    #[test]
    fn a_song_that_cannot_be_had_can_be_asked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path().into());
        s.index.put_list(some("one", &["a"]));
        s.index
            .songs
            .insert("b".into(), Song { song: track("b"), alone: true, ..Default::default() });
        assert!(s.give_up("b"));
        assert!(!s.index.songs.contains_key("b"));
        assert!(!s.give_up("a"), "it came with a list");
        assert!(s.index.songs.contains_key("a") && s.next().is_none());
    }

    #[test]
    fn a_broken_index_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.json"), b"{ half").unwrap();
        assert!(Store::open(dir.path().into()).index.songs.is_empty());
        let names = std::fs::read_dir(dir.path()).unwrap().flatten();
        assert!(names.into_iter().any(|e| e.file_name().to_string_lossy().contains(".bad-")));
    }

    #[test]
    fn only_youtubes_ids_name_files() {
        assert!(askable(&track("9bZkp7q19f0")) && askable(&track("a-b_c")));
        for id in ["", "LOCAL:/music/a.mp3", "../../x", "a/b", "index.json"] {
            assert!(!askable(&track(id)), "{id}");
        }
        assert_eq!(total_of("bytes 0-1/3433"), Some(3433));
        assert_eq!(total_of("bytes 0-1/*"), None);
    }

    /// Serves `body` by ranges, `refuse` first answering 403.
    fn serve(body: Vec<u8>, refuse: bool) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/song", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut head = Vec::new();
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                    head.push(byte[0]);
                }
                if refuse {
                    let _ = stream.write_all(
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                let head = String::from_utf8(head).unwrap().to_lowercase();
                let range = head.split("bytes=").nth(1).unwrap().lines().next().unwrap();
                let (a, b) = range.trim().split_once('-').unwrap();
                let from: usize = a.parse().unwrap();
                let to = b.parse::<usize>().unwrap().min(body.len() - 1);
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes \
                     {from}-{to}/{}\r\nConnection: close\r\n\r\n",
                    to - from + 1,
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body[from..=to]);
            }
        });
        at
    }

    fn stream(url: String) -> PlaybackData {
        let here = std::env::current_exe().unwrap();
        let data = crate::local::playback_data("a", here.to_str().unwrap()).unwrap();
        PlaybackData { stream_url: url, ..data }
    }

    #[test]
    fn a_song_in_several_pieces_lands_whole() {
        let body: Vec<u8> = (0..CHUNK as usize * 2 + 77).map(|i| (i % 251) as u8).collect();
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        let data = stream(serve(body.clone(), false));
        let got = crate::rt::block_on(async { save(&data, &part).await });
        assert_eq!(got.ok(), Some(body.len() as u64));
        assert!(std::fs::read(&part).unwrap() == body);
        let data = stream(serve(body, true));
        let got = crate::rt::block_on(async { save(&data, &part).await });
        assert!(matches!(got, Err(Stop::Refused)));
    }
}
