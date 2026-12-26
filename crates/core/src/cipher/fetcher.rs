//! `PlayerJsFetcher` (context/05 §1) — fetch and disk-cache YouTube's `player.js`.
//!
//! `iframe_api` → player hash → `base.js`, cached under `cipher_cache/` with a 6-hour TTL. The
//! hash pins the exact player we derive the STS from and decipher with (context/05 §3).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use regex::Regex;

// Desktop web UA: YouTube serves the web `player.js` to this (context/05). Sent per request rather
// than baked into a client, so it stays visible at the fetch whose answer it decides.
use crate::http::WEB_UA;

const IFRAME_API: &str = "https://www.youtube.com/iframe_api";
const CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not find player hash in iframe_api")]
    NoHash,
}

pub struct PlayerJs {
    pub js: String,
    pub hash: String,
}

pub struct PlayerJsFetcher {
    cache_dir: PathBuf,
    /// The player this process works with, and since when. YouTube hands out two at a time: asked
    /// again for the isolate, it could name another than the one the `/player` request's timestamp
    /// came from, and the signature then comes out wrong.
    pinned: Mutex<Option<(String, Instant)>>,
}

impl PlayerJsFetcher {
    pub fn new(app_data_dir: &Path) -> Self {
        let cache_dir = app_data_dir.join("cipher_cache");
        let _ = std::fs::create_dir_all(&cache_dir);
        PlayerJsFetcher { cache_dir, pinned: Mutex::new(None) }
    }

    /// Return the current `player.js` (cached if fresh, else fetched fresh and cached).
    /// The pinned one, straight from disk, once there is one.
    pub async fn fetch(&self) -> Result<PlayerJs, Error> {
        let pinned = self.pinned.lock().unwrap().as_ref().map(|(hash, _)| hash.clone());
        if let Some(hash) = pinned {
            let path = self.cache_dir.join(format!("player_{hash}.js"));
            if let Ok(js) = std::fs::read_to_string(path) {
                return Ok(PlayerJs { js, hash });
            }
        }
        let player = self.fetch_current().await?;
        *self.pinned.lock().unwrap() = Some((player.hash.clone(), Instant::now()));
        Ok(player)
    }

    /// Ask YouTube for its current player at the next [`fetch`](Self::fetch).
    pub fn unpin(&self) {
        *self.pinned.lock().unwrap() = None;
    }

    /// Whether the pinned player is old enough to ask again.
    pub fn stale(&self) -> bool {
        self.pinned.lock().unwrap().as_ref().is_some_and(|(_, at)| at.elapsed() >= CACHE_TTL)
    }

    async fn fetch_current(&self) -> Result<PlayerJs, Error> {
        let hash = self.current_hash().await?;
        let cached = self.cache_dir.join(format!("player_{hash}.js"));
        if let Some(js) = read_if_fresh(&cached) {
            tracing::debug!(hash, "player.js cache hit");
            return Ok(PlayerJs { js, hash });
        }
        let url =
            format!("https://www.youtube.com/s/player/{hash}/player_ias.vflset/en_GB/base.js");
        let js = get(&url).await?.error_for_status()?.text().await?;
        std::fs::write(&cached, &js)?;
        std::fs::write(self.cache_dir.join("current_hash.txt"), format!("{hash}\n{}", now_secs()))?;
        tracing::info!(hash, bytes = js.len(), "fetched fresh player.js");
        Ok(PlayerJs { js, hash })
    }

    /// Delete cached `player_*.js` + `current_hash.txt` (NOT the shared config files). context/05.
    /// Forces the next `fetch` to re-download — the self-heal path after a stale-signature 403.
    pub fn invalidate(&self) {
        self.unpin();
        if let Ok(entries) = std::fs::read_dir(&self.cache_dir) {
            for e in entries.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("player_") && name.ends_with(".js")
                    || name == "current_hash.txt"
                {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    async fn current_hash(&self) -> Result<String, Error> {
        let body = get(IFRAME_API).await?.error_for_status()?.text().await?;
        extract_hash(&body).ok_or(Error::NoHash)
    }
}

/// GET as the desktop web player. Both of this module's requests decide what YouTube hands
/// back based on the User-Agent, so neither may go out without it.
async fn get(url: &str) -> reqwest::Result<reqwest::Response> {
    crate::http::client().get(url).header("User-Agent", WEB_UA).send().await
}

/// Extract the player hash from `iframe_api`. The URL there has escaped slashes
/// (`...\/s\/player\/<hash>\/www-widgetapi...`), so the separators are optional-backslash.
fn extract_hash(iframe_api_js: &str) -> Option<String> {
    let re = Regex::new(r"player\\?/([0-9A-Za-z_-]+)\\?/").ok()?;
    re.captures(iframe_api_js)?.get(1).map(|m| m.as_str().to_owned())
}

fn read_if_fresh(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let age = meta.modified().ok()?.elapsed().unwrap_or(CACHE_TTL);
    if age < CACHE_TTL {
        std::fs::read_to_string(path).ok()
    } else {
        None
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_from_escaped_iframe_api() {
        let body = r#"var scriptUrl='https:\/\/www.youtube.com\/s\/player\/4918c89a\/www-widgetapi.vflset\/www-widgetapi.js';"#;
        assert_eq!(extract_hash(body).as_deref(), Some("4918c89a"));
    }

    /// Asked twice in a run, YouTube has named two different players: the second answer must not
    /// replace the one the signature timestamp was read from.
    #[tokio::test]
    async fn one_player_for_the_timestamp_and_the_isolate() {
        let dir = std::env::temp_dir().join(format!("xrnzic-pin-{}", std::process::id()));
        let f = PlayerJsFetcher::new(&dir);
        std::fs::write(dir.join("cipher_cache/player_aaaa1111.js"), "one").unwrap();
        std::fs::write(dir.join("cipher_cache/player_bbbb2222.js"), "two").unwrap();
        *f.pinned.lock().unwrap() = Some(("aaaa1111".into(), Instant::now()));
        // No network in this test: only the pinned file can answer.
        let got = f.fetch().await.unwrap();
        assert_eq!((got.hash.as_str(), got.js.as_str()), ("aaaa1111", "one"));
        assert!(!f.stale());
        f.invalidate();
        assert!(f.pinned.lock().unwrap().is_none(), "a self-heal asks YouTube again");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hash_from_plain_url() {
        assert_eq!(
            extract_hash("https://www.youtube.com/s/player/abcd1234/base.js").as_deref(),
            Some("abcd1234")
        );
    }
}
