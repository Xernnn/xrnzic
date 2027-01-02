//! "For you": mixes made on this machine from the listener's own songs. `docs/xrnzic/for-you.md` has
//! the rules, which the phone app follows too; `mix` does their arithmetic, this asks YouTube and
//! keeps the answers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use futures_util::stream::{self, StreamExt};
use innertube::{BrowseItem, InnerTube, PlaylistPage, Session, SongItem};
use serde::{Deserialize, Serialize};

use crate::db::{now_secs, Db};
use crate::devicelink::xrnzic::{self, wire};
use crate::state::{is_local_playlist, AppState, ON_REPEAT_ID};
use crate::writes::{
    add_to_local_playlist, create_playlist, playlist_row, require_login, LIKED_MUSIC_ID,
};

pub mod home;
pub mod mix;
pub mod shelves;

/// A mix's page id: this and its place. It opens and plays like a playlist, and starts with `LOCAL`
/// because no YouTube link leads to it.
const PREFIX: &str = "LOCALFORYOU:";
/// The playlists picked as taste, as a JSON list of ids. Empty: every one the listener owns.
pub(crate) const TASTE_KEY: &str = "foryou_taste";
/// How often each song was skipped within `SKIP_SECS`, as a JSON list of `(id, times)`.
const SKIPS_KEY: &str = "foryou_skips";

const DAY: i64 = 86_400;
const PLAYS_DAYS: i64 = 90;
const RADIO_DAYS: i64 = 7;
const SKIP_SECS: f64 = 30.;
const SKIPS_KEPT: usize = 1000;
const AT_ONCE: usize = 3;
/// How long after a try that made nothing the next one waits.
const REST_SECS: i64 = 300;
/// How long none is made after YouTube refused.
const REFUSED_SECS: i64 = 3600;
/// The most songs read of one playlist.
const MOST_SONGS: usize = 5000;

/// The mixes on screen, by place.
static MIXES: RwLock<Vec<Mix>> = RwLock::new(Vec::new());
/// One at a time: a second page waits for the first one's answers instead of asking again.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static TRIED: AtomicI64 = AtomicI64::new(0);
/// A playlist was brought in since the mixes were made: they are drawn again at once.
static STALE: AtomicBool = AtomicBool::new(false);
/// `for-you.json` is read, changed and written under it.
static FILE: Mutex<()> = Mutex::new(());

/// A mix with its songs. Without a name it is Discover.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Mix {
    pub name: Option<String>,
    pub songs: Vec<SongItem>,
}

/// What `for-you.json` holds: the last mixes, and what they were made for. From another device
/// they name nobody in `who`, only the account both have.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Made {
    who: String,
    /// [`xrnzic::account`] when they were made.
    account: Option<String>,
    made_ms: i64,
    day: i64,
    /// How often the day's draw was made again.
    again: u64,
    taste: Vec<String>,
    mixes: Vec<Mix>,
}

impl Made {
    fn is_for(&self, who: &str, account: Option<&str>) -> bool {
        self.who == who
            || (self.who.is_empty() && self.account.is_some() && self.account.as_deref() == account)
    }
}

/// Each seed's answer and when it came.
type Radios = HashMap<String, (i64, Vec<SongItem>)>;

/// Whether plays are sent to the account's YouTube history. Off until switched on: "For you" learns
/// here, and an account whose history was stopped stays as its owner left it.
pub fn sends_history(db: &Db) -> bool {
    db.get_setting("enable_history").as_deref() == Some("true")
}

pub fn is_mix(id: &str) -> bool {
    id.starts_with(PREFIX)
}

pub fn mixes() -> Vec<Mix> {
    MIXES.read().unwrap().clone()
}

/// The page id of the mix at `place`.
pub fn id(place: usize) -> String {
    format!("{PREFIX}{place}")
}

fn at(id: &str) -> Option<Mix> {
    let place: usize = id.strip_prefix(PREFIX)?.parse().ok()?;
    MIXES.read().unwrap().get(place).cloned()
}

/// A mix as a playlist page. `None` when `id` names none.
pub fn page(id: &str) -> Option<PlaylistPage> {
    let mix = at(id)?;
    Some(PlaylistPage {
        title: Some(mix.name.unwrap_or_else(|| "Discover".into())),
        subtitle: Some(format!("{} songs", mix.songs.len())),
        thumbnail: mix.songs.first().and_then(|s| s.thumbnail.clone()),
        description: None,
        privacy: None,
        cover: None,
        items: mix.songs,
        continuation: None,
        owned: false,
        collaborative: false,
        contributor: false,
        sort_menu: None,
        suggestions: None,
        owner: None,
        owner_thumbnail: None,
    })
}

/// Whether the next [`refresh`] draws again by itself.
pub fn stale() -> bool {
    STALE.load(Ordering::Relaxed)
}

/// The playlists picked as taste; empty when none is.
pub fn taste(db: &Db) -> Vec<String> {
    db.get_setting(TASTE_KEY).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn set_taste(db: &Db, ids: &[String]) {
    put_taste(db, ids);
    xrnzic::taste_changed(db);
}

pub(crate) fn put_taste(db: &Db, ids: &[String]) {
    db.set_setting(TASTE_KEY, &serde_json::json!(ids).to_string());
    TRIED.store(0, Ordering::Relaxed);
}

/// Counts `id` too. With none picked it does already, being the listener's own.
fn also_taste(db: &Db, id: String) {
    let mut ids = taste(db);
    if !ids.is_empty() {
        ids.push(id);
        set_taste(db, &ids);
    }
}

/// Whether a playlist counts as taste when none is picked: the listener's own, on this machine or
/// the account's (`me`, whose name its line starts with), and liked songs.
pub fn is_own(item: &BrowseItem, me: &str) -> bool {
    if item.id == LIKED_MUSIC_ID || is_local_playlist(&item.id) {
        return true;
    }
    if item.id == ON_REPEAT_ID || item.kind != "playlist" || me.is_empty() {
        return false;
    }
    let line = item.subtitle.as_deref().unwrap_or_default().trim_start();
    line.strip_prefix(me)
        .map(str::trim_start)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('\u{2022}'))
}

/// The signed-in account's name, empty signed out.
pub fn me(state: &AppState) -> String {
    let name = state.account_snapshot()["name"].as_str().unwrap_or_default().trim().to_owned();
    if state.it.is_logged_in() {
        name
    } else {
        String::new()
    }
}

/// The song at hand was skipped after `heard` seconds.
pub(crate) fn skipped(db: &Db, video_id: &str, heard: f64) {
    if heard <= 0. || heard >= SKIP_SECS {
        return;
    }
    let kept = db.update_setting(SKIPS_KEY, |stored| {
        let mut all = parse_skips(stored);
        let times = match all.iter().position(|(id, _)| id == video_id) {
            Some(i) => all.remove(i).1 + 1,
            None => 1,
        };
        all.push((video_id.to_owned(), times));
        let over = all.len().saturating_sub(SKIPS_KEPT);
        all.drain(..over);
        serde_json::to_string(&all).ok()
    });
    if let Err(e) = kept {
        tracing::warn!("for you: could not note a skip: {e}");
    }
    xrnzic::changed();
}

/// Every song's skips, for the other devices.
pub(crate) fn skips(db: &Db) -> BTreeMap<String, u32> {
    parse_skips(db.get_setting(SKIPS_KEY).as_deref()).into_iter().collect()
}

/// Skips counted on another device: the larger number of each song is kept.
pub(crate) fn more_skips(db: &Db, more: &BTreeMap<&String, &u32>) {
    let kept = db.update_setting(SKIPS_KEY, |stored| {
        let mut all = parse_skips(stored);
        for (id, times) in more {
            match all.iter_mut().find(|(known, _)| known == *id) {
                Some((_, n)) => *n = (*n).max(**times),
                None => all.push(((*id).clone(), **times)),
            }
        }
        let over = all.len().saturating_sub(SKIPS_KEPT);
        all.drain(..over);
        serde_json::to_string(&all).ok()
    });
    if let Err(e) = kept {
        tracing::warn!("for you: could not note another device's skips: {e}");
    }
}

fn parse_skips(stored: Option<&str>) -> Vec<(String, u32)> {
    stored.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
}

fn skipped_twice(db: &Db) -> HashSet<String> {
    let all = parse_skips(db.get_setting(SKIPS_KEY).as_deref());
    all.into_iter().filter(|(_, n)| *n >= 2).map(|(id, _)| id).collect()
}

/// "3:45" or "1:02:03" in seconds.
fn length(text: &str) -> Option<i64> {
    text.split(':').try_fold(0, |sum, part| Some(sum * 60 + part.trim().parse::<i64>().ok()?))
}

/// A play counts when half the song was heard, or two minutes; never what counts as a skip.
fn counts(secs: i64, duration: Option<&str>) -> bool {
    let half = duration.and_then(length).filter(|d| *d > 0).is_some_and(|d| secs * 2 >= d);
    secs >= SKIP_SECS as i64 && (half || secs >= 120)
}

/// The songs played lately, here or on a linked device, newest first, each once.
fn plays(db: &Db, now: i64) -> Vec<SongItem> {
    let mut seen = HashSet::new();
    let all = db.listens_since(now - PLAYS_DAYS * DAY, 50_000);
    all.into_iter()
        .rev()
        .filter_map(|(_, secs, json)| Some((secs, serde_json::from_str::<SongItem>(&json).ok()?)))
        .filter(|(secs, s)| counts(*secs, s.duration.as_deref()) && askable(s))
        .filter(|(_, s)| seen.insert(s.video_id.clone()))
        .map(|(_, s)| s)
        .collect()
}

/// YouTube knows what goes with it: no file on this machine, no upload, no episode.
fn askable(s: &SongItem) -> bool {
    !s.video_id.is_empty()
        && !crate::local::is_local_song(&s.video_id)
        && !s.is_upload
        && !s.is_episode
}

fn track(s: &SongItem) -> mix::Track {
    // The runs hold the commas between the names too: those link nobody.
    let linked = s.artist_runs.iter().filter(|r| r.id.is_some()).map(|r| r.text.trim().to_owned());
    let mut artists: Vec<String> = linked.collect();
    if artists.is_empty() {
        artists.push(s.artists.trim().to_owned());
    }
    let links = s.artist_runs.iter().filter_map(|r| r.id.clone()).chain(s.artist_id.clone());
    mix::Track { id: s.video_id.clone(), title: s.title.clone(), artists, links: links.collect() }
}

/// Every song of a playlist, its name first.
pub(crate) async fn read(
    state: &Arc<AppState>,
    id: &str,
) -> Result<(String, Vec<SongItem>), String> {
    let page = crate::pages::playlist(state, id.to_owned(), None, None).await?;
    let (title, mut songs) = (page.title.unwrap_or_default(), page.items);
    let mut next = page.continuation;
    while let Some(token) = next.take().filter(|_| songs.len() < MOST_SONGS) {
        let client = crate::pages::metadata_client(state)?;
        let more = state.it.playlist_pages(client, &token, MOST_SONGS).await;
        let more = more.map_err(|e| e.to_string())?;
        if more.items.is_empty() {
            break;
        }
        songs.extend(more.items);
        next = more.continuation.filter(|t| *t != token);
    }
    Ok((title, songs))
}

/// The picked playlists that are still there, else all of the listener's own.
fn learnt_from(library: &[BrowseItem], picked: &[String], me: &str) -> Vec<String> {
    let those = |f: &dyn Fn(&BrowseItem) -> bool| -> Vec<String> {
        library.iter().filter(|p| f(p)).map(|p| p.id.clone()).collect()
    };
    let still = those(&|p| picked.contains(&p.id));
    if still.is_empty() {
        those(&|p| is_own(p, me))
    } else {
        still
    }
}

/// The songs of the taste playlists.
async fn taste_songs(state: &Arc<AppState>, picked: &[String]) -> Result<Vec<SongItem>, String> {
    let (me, all) = (me(state), crate::pages::library(state).await?);
    let ids = learnt_from(&all, picked, &me);
    let (mut songs, mut failed) = (Vec::new(), None);
    for id in &ids {
        match read(state, id).await {
            Ok((_, more)) => songs.extend(more.into_iter().filter(askable)),
            Err(e) => {
                tracing::warn!("for you: a taste playlist could not be read: {e}");
                failed = Some(e);
            }
        }
    }
    // All of it gone is no connection, not an empty taste.
    match failed {
        Some(e) if songs.is_empty() => Err(e),
        _ => Ok(songs),
    }
}

/// A connection with no account and no visitor id, for the questions: they neither read the
/// account's taste nor add to it.
fn stranger(state: &AppState) -> Result<InnerTube, String> {
    let proxy = crate::boot::proxy(&state.db);
    let it = InnerTube::new(Session::default(), proxy.as_deref()).map_err(|e| e.to_string())?;
    if let Some(hl) = state.db.get_setting("locale") {
        it.set_locale(&hl);
    }
    Ok(it)
}

/// Asks what goes with each of `ids` that `radios` has no answer for. Stops at the first refusal
/// and uses what came; the error is the last one, when nothing came.
async fn ask(
    state: &Arc<AppState>,
    ids: Vec<String>,
    radios: &mut Radios,
    now: i64,
) -> Result<(), String> {
    let missing: Vec<String> = ids.into_iter().filter(|id| !radios.contains_key(id)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let it = stranger(state)?;
    let mut answers = stream::iter(missing.into_iter().map(|id| {
        let (it, state) = (it.clone(), state.clone());
        async move {
            let Ok(client) = crate::pages::metadata_client(&state) else { return (id, None) };
            let radio = format!("RDAMVM{id}");
            let answer = it.next(client, Some(&id), Some(&radio)).await;
            (id, Some(answer))
        }
    }))
    .buffer_unordered(AT_ONCE);
    let (mut came, mut failed) = (false, None);
    while let Some((id, answer)) = answers.next().await {
        match answer {
            Some(Ok(next)) => {
                let mut songs = next.items;
                songs.retain(|s| s.video_id != id && askable(s));
                radios.insert(id, (now, songs.into_iter().map(playlist_row).collect()));
                came = true;
            }
            Some(Err(e)) => {
                let stop = refused(&e);
                tracing::warn!("for you: a radio failed: {e}");
                failed = Some(e.to_string());
                if stop {
                    TRIED.store(now + REFUSED_SECS - REST_SECS, Ordering::Relaxed);
                    break;
                }
            }
            None => {}
        }
    }
    match failed {
        Some(e) if !came => Err(e),
        _ => Ok(()),
    }
}

/// YouTube said to stop asking.
fn refused(e: &innertube::Error) -> bool {
    let status = match e {
        innertube::Error::Http(e) => e.status(),
        _ => None,
    };
    status.is_some_and(|s| matches!(s.as_u16(), 403 | 429))
}

/// The songs of `made`, read back from what they were made of.
fn dress(made: Vec<mix::Mix>, songs: &HashMap<&str, &SongItem>) -> Vec<Mix> {
    made.into_iter()
        .map(|m| Mix {
            name: m.name,
            songs: m
                .songs
                .iter()
                .filter_map(|id| songs.get(id.as_str()))
                .copied()
                .cloned()
                .collect(),
        })
        .filter(|m| !m.songs.is_empty())
        .collect()
}

fn read_file<T: Default + serde::de::DeserializeOwned>(path: &Path) -> T {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Written whole, then moved into place: a crash leaves the last good one.
fn write_file(path: &Path, value: &impl Serialize) {
    let tmp = path.with_extension("json.tmp");
    let written = serde_json::to_vec(value)
        .map_err(std::io::Error::other)
        .and_then(|bytes| std::fs::write(&tmp, bytes))
        .and_then(|_| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        tracing::warn!("for you: could not keep {}: {e}", path.display());
    }
}

/// Puts the last mixes made for `who` in place. Called as Home opens, before anything is asked.
pub fn load(state: &AppState, dir: &Path, who: &str) {
    let made: Made = read_file(&dir.join("for-you.json"));
    let theirs = made.is_for(who, xrnzic::account(state).as_deref());
    *MIXES.write().unwrap() = if theirs { made.mixes } else { Vec::new() };
}

/// The file the window's [`refresh`] writes, beside the database.
fn file(state: &AppState) -> std::path::PathBuf {
    state.covers_dir().with_file_name("for-you.json")
}

/// The last mixes, for the other devices of the account signed in now.
pub(crate) fn held(state: &AppState) -> Option<wire::Mixes> {
    let made: Made = read_file(&file(state));
    let account = xrnzic::account(state)?;
    if made.made_ms == 0 || made.mixes.is_empty() || made.account.as_ref() != Some(&account) {
        return None;
    }
    let list = |m: Mix| wire::List {
        discover: m.name.is_none(),
        title: m.name.unwrap_or_else(|| "Discover".into()),
        songs: m.songs,
    };
    let lists = made.mixes.into_iter().map(list).collect();
    Some(wire::Mixes { made_ms: made.made_ms, day: wire::day_name(made.day), account, lists })
}

/// Another device's mixes in place of the ones here, which are older.
pub(crate) fn arrived(state: &AppState, theirs: wire::Mixes) {
    let made = received(theirs, taste(&state.db));
    let _file = FILE.lock().unwrap();
    write_file(&file(state), &made);
    *MIXES.write().unwrap() = made.mixes;
}

fn received(theirs: wire::Mixes, taste: Vec<String>) -> Made {
    let mix = |l: wire::List| Mix {
        name: (!l.discover).then_some(l.title),
        songs: l.songs.into_iter().map(playlist_row).collect(),
    };
    Made {
        who: String::new(),
        account: Some(theirs.account),
        made_ms: theirs.made_ms,
        day: wire::day_number(&theirs.day).unwrap_or(0),
        // A new draw here must not be the one the other device just made.
        again: (theirs.made_ms & 0x7fff) as u64,
        taste,
        mixes: theirs.lists.into_iter().map(mix).collect(),
    }
}

/// The taste changed on another device, which draws again itself: the mixes here stay the day's.
pub(crate) fn taste_arrived(state: &AppState) {
    let _file = FILE.lock().unwrap();
    let mut made: Made = read_file(&file(state));
    if !made.mixes.is_empty() {
        made.taste = taste(&state.db);
        write_file(&file(state), &made);
    }
}

/// Makes the mixes of `day` for `who` (the account, or none) if they are not made yet, or draws
/// them again. True when they changed; on an error the last ones stay.
pub async fn refresh(
    state: &Arc<AppState>,
    dir: &Path,
    who: &str,
    day: i64,
    again: bool,
) -> Result<bool, String> {
    let _turn = TURN.lock().await;
    let (path, now) = (dir.join("for-you.json"), now_secs());
    let last: Made = read_file(&path);
    let taste = taste(&state.db);
    let again = again || STALE.swap(false, Ordering::Relaxed);
    let account = xrnzic::account(state);
    let same = last.is_for(who, account.as_deref()) && last.day == day && last.taste == taste;
    if !again && same && !last.mixes.is_empty() {
        return Ok(false);
    }
    if !again && now - TRIED.load(Ordering::Relaxed) < REST_SECS {
        return Ok(false);
    }
    TRIED.store(now, Ordering::Relaxed);
    let draw = if again && last.day == day { last.again + 1 } else { 0 };

    let own = taste_songs(state, &taste).await?;
    let plays = plays(&state.db, now);
    let blocked = crate::blocked::block_list(&state.db);
    let tracks = |songs: &[SongItem]| -> Vec<mix::Track> {
        songs.iter().filter(|s| !blocked.blocks_song(s)).map(track).collect()
    };
    let (own_tracks, play_tracks) = (tracks(&own), tracks(&plays));
    let skipped = skipped_twice(&state.db);
    let may = |songs: &[mix::Track]| -> Vec<mix::Track> {
        songs.iter().filter(|s| !skipped.contains(&s.id)).cloned().collect()
    };
    let draw_of = (day as u64) << 16 | (draw & 0xffff);
    let seeds = mix::seeds(&may(&own_tracks), &may(&play_tracks), draw_of);

    let kept = dir.join("for-you-radios.json");
    let mut radios: Radios = read_file(&kept);
    radios.retain(|_, (at, _)| now - *at < RADIO_DAYS * DAY);
    let asked = ask(state, seeds.iter().map(|s| s.id.clone()).collect(), &mut radios, now).await;
    write_file(&kept, &radios);

    // Read again here: the answers kept for a week were let in under older rules.
    let hide_videos = state.db.get_setting("hide_videos").as_deref() == Some("true");
    let welcome = |s: &&SongItem| {
        !blocked.blocks_song(s)
            && state.it.ai_song(s) != innertube::Ai::Hide
            && !(hide_videos && s.is_video)
    };
    let answers: Vec<mix::Radio> = seeds
        .into_iter()
        .filter_map(|seed| {
            let songs = radios.get(&seed.id)?.1.iter().filter(welcome).map(track).collect();
            Some(mix::Radio { seed, songs })
        })
        .collect();
    if answers.is_empty() {
        asked?;
    }
    let made = mix::build(
        &answers,
        &mix::Own { taste: &own_tracks, plays: &play_tracks, skipped: &skipped },
    );
    let heard = radios.values().flat_map(|(_, songs)| songs).chain(&plays).chain(&own);
    let songs: HashMap<&str, &SongItem> = heard.map(|s| (s.video_id.as_str(), s)).collect();
    let mut mixes = dress(made, &songs);
    for song in mixes.iter_mut().flat_map(|m| &mut m.songs) {
        *song = playlist_row(std::mem::take(song));
    }
    {
        let _file = FILE.lock().unwrap();
        let there: Made = read_file(&path);
        // Today's came from another device meanwhile, and are on screen.
        let came = there.made_ms > last.made_ms && there.day == day;
        if came && !again && there.is_for(who, account.as_deref()) {
            return Ok(true);
        }
        let made_ms = wire::stamp(there.made_ms, crate::devicelink::now_ms());
        let made = Made { who: who.to_owned(), account, made_ms, day, again: draw, taste, mixes };
        write_file(&path, &made);
        *MIXES.write().unwrap() = made.mixes;
    }
    xrnzic::changed();
    Ok(true)
}

/// A new playlist on this machine holding `songs`. Answers its id.
async fn keep(state: &Arc<AppState>, title: &str, songs: Vec<SongItem>) -> Result<String, String> {
    if songs.is_empty() {
        return Err("There are no songs in that.".into());
    }
    let id = create_playlist(state, title, true).await?;
    add_to_local_playlist(state, &id, songs)?;
    TRIED.store(0, Ordering::Relaxed);
    Ok(id)
}

/// A new private playlist in the account holding `songs`, so it is on every device. Answers its
/// page id.
async fn keep_in_account(
    state: &Arc<AppState>,
    title: &str,
    songs: &[SongItem],
) -> Result<String, String> {
    let ids: Vec<String> = songs.iter().map(|s| s.video_id.clone()).collect();
    if ids.is_empty() {
        return Err("There are no songs in that.".into());
    }
    let id = create_playlist(state, title, false).await?;
    let added = state.it.playlist_add_many(require_login(state)?, &id, &ids).await;
    if let Err(e) = added {
        // YouTube takes the songs whole or not at all: no empty playlist stays behind.
        if let Err(e) = state.it.delete_playlist(require_login(state)?, &id).await {
            tracing::warn!("for you: an empty playlist stayed in the account: {e}");
        }
        return Err(e.to_string());
    }
    TRIED.store(0, Ordering::Relaxed);
    Ok(if id.starts_with("VL") { id } else { format!("VL{id}") })
}

/// Copies the list at `id`, a mix or a YouTube playlist, whole: to the account, or signed out to
/// this machine. Answers the new playlist's id.
pub async fn copy(state: &Arc<AppState>, id: &str, title: &str) -> Result<String, String> {
    let (named, songs) = read(state, id).await?;
    let title = if title.trim().is_empty() { &named } else { title };
    if state.it.is_logged_in() {
        return keep_in_account(state, title, &songs).await;
    }
    keep(state, title, songs).await
}

/// Copies the playlist behind a pasted link to one kept on this machine, and counts it as taste.
pub async fn bring_in(state: &Arc<AppState>, link: &str) -> Result<(), String> {
    let link = crate::ytlink::parse(link).filter(|l| l.kind == "playlist");
    let link = link.ok_or("That isn't a playlist link.")?;
    let (title, songs) = read(state, &link.id).await?;
    let title = if title.trim().is_empty() { "Playlist".to_owned() } else { title };
    let id = keep(state, &title, songs).await?;
    also_taste(&state.db, id);
    STALE.store(true, Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        Db::open(Path::new(":memory:")).unwrap()
    }

    fn song(id: &str, duration: &str) -> SongItem {
        SongItem {
            video_id: id.into(),
            title: id.into(),
            duration: Some(duration.into()),
            ..Default::default()
        }
    }

    fn card(id: &str, subtitle: &str) -> BrowseItem {
        serde_json::from_value(serde_json::json!({
            "kind": "playlist", "id": id, "title": id, "subtitle": subtitle, "thumbnail": null,
            "duration": null, "albumId": null, "playCount": null,
        }))
        .unwrap()
    }

    #[test]
    fn half_a_song_or_two_minutes_is_a_play() {
        assert!(counts(90, Some("3:00")) && !counts(89, Some("3:00")));
        assert!(counts(120, Some("1:02:03")) && !counts(119, Some("1:02:03")));
        assert!(!counts(119, None) && counts(120, None) && !counts(10, Some("live")));
        assert!(!counts(29, Some("0:40")) && counts(30, Some("0:40")));
    }

    #[test]
    fn plays_are_the_last_ninety_days_each_song_once() {
        let (d, now) = (db(), 200 * DAY);
        let play = |id: &str, at: i64, secs: i64| {
            d.record_listen(id, &serde_json::to_string(&song(id, "3:00")).unwrap(), at, secs);
        };
        play("old", now - 91 * DAY, 180);
        play("a", now - 3 * DAY, 180);
        play("b", now - 2 * DAY, 100);
        play("a", now - DAY, 180);
        play("short", now - DAY, 40);
        play("LOCAL:file", now - DAY, 180);
        let ids: Vec<String> = plays(&d, now).into_iter().map(|s| s.video_id).collect();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn plays_from_a_linked_device_count() {
        let (d, now) = (db(), 200 * DAY);
        let json = serde_json::to_string(&song("theirs", "3:00")).unwrap();
        d.save_received_listens("phone", &[("theirs".into(), now - DAY, 180, json)]);
        assert_eq!(plays(&d, now)[0].video_id, "theirs");
        assert!(d.own_listens_since(0, 9).is_empty(), "and are never sent back as ours");
    }

    #[test]
    fn mixes_from_another_device_are_the_accounts() {
        let theirs = wire::Mixes {
            made_ms: 1_769_800_002_000,
            day: "2026-01-31".into(),
            account: "a7dec8dd287b4ae4".into(),
            lists: vec![
                wire::List {
                    discover: true,
                    title: "Discover".into(),
                    songs: vec![song("a", "1:00")],
                },
                wire::List {
                    discover: false,
                    title: "Both".into(),
                    songs: vec![song("b", "1:00")],
                },
            ],
        };
        let made = received(theirs, Vec::new());
        assert_eq!((made.day, made.mixes.len()), (739_647, 2));
        assert_eq!(
            (made.mixes[0].name.as_deref(), made.mixes[1].name.as_deref()),
            (None, Some("Both"))
        );
        assert!(made.is_for("UCme|en", Some("a7dec8dd287b4ae4")));
        assert!(!made.is_for("UCme|en", Some("")) && !made.is_for("UCme|en", None));
        // One made here is its maker's only.
        let own =
            Made { who: "UCme|en".into(), account: Some(String::new()), ..Default::default() };
        assert!(own.is_for("UCme|en", None) && !own.is_for("|en", Some("")));
    }

    #[test]
    fn two_quick_skips_take_a_song_out() {
        let d = db();
        skipped(&d, "once", 5.);
        skipped(&d, "twice", 5.);
        skipped(&d, "twice", 29.);
        skipped(&d, "late", 31.);
        skipped(&d, "late", 60.);
        // Never started.
        skipped(&d, "paused", 0.);
        skipped(&d, "paused", 0.);
        assert_eq!(skipped_twice(&d), HashSet::from(["twice".to_owned()]));
    }

    #[test]
    fn the_listeners_own_playlists_count() {
        for mine in [card("VLPLa", "Alex \u{2022} 9 tracks"), card("VLLM", "Auto playlist")] {
            assert!(is_own(&mine, "Alex"), "{}", mine.id);
        }
        assert!(is_own(&card("LOCALPLAYLIST:3", "9 songs"), ""));
        for other in [
            card("VLPLb", "Alexandra \u{2022} 9 tracks"),
            card("VLRDTMAK5uy_x", "YouTube Music"),
            card(ON_REPEAT_ID, "9 songs"),
            card("VLPLa", "Alex \u{2022} 9 tracks"),
        ] {
            assert!(!is_own(&other, if other.id == "VLPLa" { "" } else { "Alex" }), "{}", other.id);
        }
    }

    #[test]
    fn picks_that_are_gone_fall_back_to_all() {
        let library = [card("LOCALPLAYLIST:1", "2 songs"), card("VLPLsaved", "Someone")];
        let learnt = |picked: &str| learnt_from(&library, &[picked.to_owned()], "Alex");
        assert_eq!(learnt("VLPLsaved"), ["VLPLsaved"]);
        assert_eq!(learnt("VLPLgone"), ["LOCALPLAYLIST:1"]);
        assert_eq!(learnt_from(&library, &[], "Alex"), ["LOCALPLAYLIST:1"]);
    }

    #[test]
    fn a_picked_taste_is_kept() {
        let d = db();
        also_taste(&d, "LOCALPLAYLIST:1".into());
        assert!(taste(&d).is_empty(), "all of the listener's own count already");
        set_taste(&d, &["VLPLa".into()]);
        assert_eq!(taste(&d), ["VLPLa"]);
        also_taste(&d, "LOCALPLAYLIST:1".into());
        assert_eq!(taste(&d), ["VLPLa", "LOCALPLAYLIST:1"]);
    }

    #[test]
    fn plays_go_to_youtube_only_when_asked_to() {
        let d = db();
        assert!(!sends_history(&d));
        d.set_setting("enable_history", "true");
        assert!(sends_history(&d));
        d.set_setting("enable_history", "false");
        assert!(!sends_history(&d));
    }

    #[test]
    fn a_mix_is_no_playlist_of_the_machine_or_of_youtube() {
        assert!(is_mix(&id(0)) && !is_local_playlist(&id(0)));
        assert!(!is_mix("LOCALPLAYLIST:0") && !is_mix("VLRDMM"));
    }
}
