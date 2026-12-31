//! What song is that? A few seconds from the microphone, or of what this computer plays, become a
//! fingerprint (`fingerprint`), Shazam's service names it, and YouTube Music has the song.
//! `docs/xrnzic/recognising.md` has the rules, which the phone app follows too.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use innertube::SongItem;
use serde::Deserialize;
use tokio::sync::mpsc::{channel, Receiver, Sender};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

use crate::db::Db;
use crate::devicelink::now_ms;
use crate::state::AppState;

pub mod fingerprint;

use fingerprint::RATE;

/// The last songs found, newest first, as a JSON list.
const FOUND_KEY: &str = "xrnzic_recognised";
const FOUND: usize = 50;
/// When what was heard so far is asked about, in seconds.
const ASK_AT: [usize; 3] = [4, 8, 12];
/// Nothing louder than this is silence.
const SILENCE: i16 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Microphone,
    /// What this computer plays.
    Computer,
}

/// The song named, and what YouTube Music has for it: the best match first.
#[derive(Clone, Debug)]
pub struct Found {
    pub title: String,
    pub artist: String,
    pub cover: Option<String>,
    pub songs: Vec<SongItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// Stopped by the listener.
    Stopped,
    Unknown,
    /// Only silence came.
    Silent,
    /// Nothing on this computer can record.
    NoRecorder,
    /// The service refused or can't be reached.
    Unreachable,
}

/// Goes up with every start and stop: a listening that isn't the newest ends.
static TURN: AtomicU64 = AtomicU64::new(0);

pub fn stop() {
    TURN.fetch_add(1, Ordering::SeqCst);
}

/// The recorder and what it hears. It ends with whoever listens, also when it writes nothing.
struct Recorder {
    child: Child,
    heard: Receiver<Vec<i16>>,
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(mut command: Command, turn: u64) -> Option<Recorder> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let out = child.stdout.take()?;
    let (tx, heard) = channel(ASK_AT.len());
    crate::rt::spawn_blocking(move || record(out, turn, tx));
    Some(Recorder { child, heard })
}

/// PulseAudio's recorder, which PipeWire answers too, else PipeWire's own.
fn recorder(source: Source, turn: u64) -> Option<Recorder> {
    let device = match source {
        Source::Microphone => "@DEFAULT_SOURCE@",
        Source::Computer => "@DEFAULT_MONITOR@",
    };
    let mut pulse = Command::new("parec");
    pulse
        .args(["--raw", "--format=s16le", "--channels=1", "--latency-msec=100"])
        .arg(format!("--rate={RATE}"))
        .arg(format!("--device={device}"))
        .args(["--client-name=xrnzic", "--stream-name=xrnzic"]);
    let mut pipewire = Command::new("pw-record");
    pipewire.args(["--raw", "--format=s16", "--channels=1"]).arg(format!("--rate={RATE}"));
    if source == Source::Computer {
        pipewire.args(["-P", "{ stream.capture.sink = true }"]);
    }
    pipewire.arg("-");
    [pulse, pipewire].into_iter().find_map(|command| start(command, turn))
}

/// Reads the recorder until the last asking, sending what came at each. Ends early once `turn` is
/// over or nobody waits for more.
fn record(mut out: impl Read, turn: u64, tx: Sender<Vec<i16>>) {
    let mut heard: Vec<u8> = Vec::new();
    let mut buf = [0u8; 3200];
    for secs in ASK_AT {
        while heard.len() < secs * RATE * 2 {
            if TURN.load(Ordering::SeqCst) != turn || tx.is_closed() {
                return;
            }
            match out.read(&mut buf) {
                Ok(n) if n > 0 => heard.extend_from_slice(&buf[..n]),
                _ => return,
            }
        }
        let sound = heard[..secs * RATE * 2].chunks_exact(2);
        if tx.blocking_send(sound.map(|b| i16::from_le_bytes([b[0], b[1]])).collect()).is_err() {
            return;
        }
    }
}

fn silent(sound: &[i16]) -> bool {
    sound.iter().all(|s| s.unsigned_abs() < SILENCE.unsigned_abs())
}

/// Listens for up to twelve seconds and names the song.
pub async fn listen(st: &Arc<AppState>, source: Source) -> Result<Found, Trouble> {
    let turn = TURN.fetch_add(1, Ordering::SeqCst) + 1;
    let over = || TURN.load(Ordering::SeqCst) != turn;
    // Its own music would be all the microphone hears.
    if source == Source::Microphone {
        st.pause().await;
    }
    let mut from = recorder(source, turn).ok_or(Trouble::NoRecorder)?;
    // A recorder with nothing to record from writes nothing at all.
    let wait = Duration::from_secs(ASK_AT[2] as u64 + 5);
    let mut trouble = Trouble::NoRecorder;
    while let Ok(Some(sound)) = tokio::time::timeout(wait, from.heard.recv()).await {
        if over() {
            return Err(Trouble::Stopped);
        }
        if silent(&sound) {
            trouble = Trouble::Silent;
            continue;
        }
        match name(&sound).await {
            Ok(Some(track)) if !over() => {
                drop(from);
                return Ok(find(st, track).await);
            }
            Ok(None) => trouble = Trouble::Unknown,
            Err(e) => {
                tracing::warn!("recognising: {e}");
                trouble = Trouble::Unreachable;
            }
            _ => {}
        }
        if over() {
            return Err(Trouble::Stopped);
        }
    }
    Err(if over() { Trouble::Stopped } else { trouble })
}

#[derive(Deserialize)]
struct Answer {
    track: Option<Track>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Track {
    title: String,
    /// The artist.
    subtitle: String,
    images: Images,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Images {
    coverart: Option<String>,
}

fn uuid() -> String {
    let b: [u8; 16] = rand::random();
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    let variant = ["8", "9", "a", "b"][usize::from(b[8] >> 6)];
    format!(
        "{}-{}-4{}-{variant}{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..]
    )
}

/// Asks the service what `sound` is. `None`: it doesn't know.
async fn name(sound: &[i16]) -> Result<Option<Track>, String> {
    static BUSY: AtomicU64 = AtomicU64::new(0);
    let now = now_ms() as u64;
    if now < BUSY.load(Ordering::Relaxed) {
        return Err("asked to wait".into());
    }
    let print = fingerprint::of(sound);
    if print.bands.iter().all(Vec::is_empty) {
        return Ok(None);
    }
    let packed = base64::engine::general_purpose::STANDARD.encode(print.pack());
    let body = serde_json::json!({
        "signature": {
            "samplems": print.millis(),
            "timestamp": now,
            "uri": format!("data:audio/vnd.shazam.sig;base64,{packed}"),
        },
        "timestamp": now,
        "timezone": "UTC",
    });
    let url = format!(
        "https://amp.shazam.com/discovery/v5/en/US/android/-/tag/{}/{}?sync=true&webv3=true\
         &sampling=true&connected=&shazamapiversion=v3&sharehub=true&video=v3",
        uuid().to_uppercase(),
        uuid()
    );
    let ask = crate::http::client()
        .post(url)
        .header("Content-Type", "application/json")
        .header("Content-Language", "en_US")
        .header("User-Agent", "xrnzic")
        .timeout(Duration::from_secs(10))
        .body(body.to_string());
    let answer = ask.send().await.map_err(|e| e.without_url().to_string())?;
    if answer.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        BUSY.store(now + 60_000, Ordering::Relaxed);
    }
    if !answer.status().is_success() {
        return Err(answer.status().to_string());
    }
    let body = answer.bytes().await.map_err(|e| e.without_url().to_string())?;
    let answer: Answer = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(answer.track.filter(|t| !t.title.is_empty()))
}

/// Letters and digits only, small, without accents.
fn plain(s: &str) -> String {
    let letters = s.nfd().filter(|c| !is_combining_mark(*c) && c.is_alphanumeric());
    // Decomposing leaves the Vietnamese đ whole.
    letters.flat_map(char::to_lowercase).map(|c| if c == 'đ' { 'd' } else { c }).collect()
}

/// `title` without a bracket at its end that only says which cut it is.
fn bare(title: &str) -> &str {
    let Some((name, note)) = title.trim().strip_suffix(')').and_then(|t| t.rsplit_once('(')) else {
        return title.trim();
    };
    let note = note.to_lowercase();
    let cut = note.contains("remaster") || note.split_whitespace().any(|w| w == "live");
    if cut && !name.trim().is_empty() {
        name.trim()
    } else {
        title.trim()
    }
}

fn alike(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a.contains(b) || b.contains(a))
}

/// `songs` with the one that is `title` by `artist` first, when one of the first five is.
fn best_first(mut songs: Vec<SongItem>, title: &str, artist: &str) -> Vec<SongItem> {
    let (title, artist) = (plain(bare(title)), plain(artist));
    let is = |s: &SongItem| {
        let by = s.artist_runs.iter().map(|r| plain(&r.text)).chain([plain(&s.artists)]);
        alike(&plain(bare(&s.title)), &title) && by.into_iter().any(|b| alike(&b, &artist))
    };
    if let Some(i) = songs.iter().take(5).position(is) {
        let song = songs.remove(i);
        songs.insert(0, song);
    }
    songs
}

async fn find(st: &Arc<AppState>, track: Track) -> Found {
    let query = format!("{} {}", track.subtitle, bare(&track.title));
    let songs = match crate::pages::metadata_client(st) {
        Ok(client) => st.it.search_songs(client, query.trim(), false).await.map(|r| r.items),
        Err(_) => Ok(Vec::new()),
    };
    let songs = songs.unwrap_or_else(|e| {
        tracing::warn!("recognising: the search failed: {e}");
        Vec::new()
    });
    let songs = best_first(songs, &track.title, &track.subtitle);
    if let Some(song) = songs.first() {
        remember(&st.db, song);
    }
    Found { title: track.title, artist: track.subtitle, cover: track.images.coverart, songs }
}

pub fn found(db: &Db) -> Vec<SongItem> {
    db.get_setting(FOUND_KEY).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn remember(db: &Db, song: &SongItem) {
    let mut all = found(db);
    all.retain(|s| s.video_id != song.video_id);
    all.insert(0, song.clone());
    all.truncate(FOUND);
    if let Ok(json) = serde_json::to_string(&all) {
        db.set_setting(FOUND_KEY, &json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, title: &str, artists: &str) -> SongItem {
        SongItem {
            video_id: id.into(),
            title: title.into(),
            artists: artists.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_match_leads_and_the_rest_follow() {
        let songs = vec![
            song("a", "Lần Cuối (Karaoke)", "Somebody"),
            song("b", "LẦN CUỐI (đi bên em xót xa người ơi)", "Ngọt"),
            song("c", "Other", "Ngọt"),
        ];
        let ids = |s: Vec<SongItem>| s.into_iter().map(|s| s.video_id).collect::<Vec<_>>();
        assert_eq!(
            ids(best_first(songs.clone(), "Lan Cuoi (Remastered 2020)", "Ngot")),
            ["b", "a", "c"]
        );
        assert_eq!(ids(best_first(songs, "Nothing alike", "Nobody")), ["a", "b", "c"]);
    }

    #[test]
    fn only_a_note_about_the_cut_goes() {
        assert_eq!(bare("Never Gonna Give You Up (2022 Remaster)"), "Never Gonna Give You Up");
        assert_eq!(bare("Hello (Live at the Hall)"), "Hello");
        assert_eq!(bare("(I Can't Get No) Satisfaction"), "(I Can't Get No) Satisfaction");
        assert_eq!(bare("Alive (Deliverance)"), "Alive (Deliverance)");
        assert_eq!(plain("Đen Vâu"), "denvau");
    }

    #[test]
    fn the_service_is_understood() {
        let read = |s: &str| serde_json::from_str::<Answer>(s).unwrap().track;
        let t = read(
            r#"{"matches":[{}],"track":{"title":"A","subtitle":"B","images":{"coverart":"c"}}}"#,
        );
        assert_eq!(t.unwrap().images.coverart.as_deref(), Some("c"));
        assert!(read(r#"{"matches":[],"retryms":3000}"#).is_none());
        let id = uuid();
        assert_eq!((id.len(), &id[14..15]), (36, "4"), "{id}");
        assert!(silent(&[0, 49, -49]) && !silent(&[0, -50]));
    }

    /// One with nothing to record from writes nothing, and the thread reading it waited for ever:
    /// the recorder stayed, the microphone with it, until the app was closed.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_recorder_that_writes_nothing_ends_with_the_listening() {
        let mut silent = Command::new("sleep");
        silent.arg("60");
        let from = start(silent, TURN.load(Ordering::SeqCst)).unwrap();
        let process = std::path::PathBuf::from(format!("/proc/{}", from.child.id()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(process.exists());
        drop(from);
        assert!(!process.exists());
    }

    #[test]
    fn a_song_found_twice_is_listed_once() {
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        for id in ["a", "b", "a"] {
            remember(&db, &song(id, id, "x"));
        }
        assert_eq!(found(&db).iter().map(|s| &*s.video_id).collect::<Vec<_>>(), ["a", "b"]);
    }
}
