//! PoToken / BotGuard generator (context/04, context/13).
//!
//! Two tokens per session/video (context/04): a session token (minted from visitorData, cached in
//! Rust with its TTL — [`PoTokenGenerator::get_session_po_token`]) → the `/player` request body; a
//! per-video streaming token (minted from videoId, lazy —
//! [`PoTokenGenerator::get_streaming_po_token`]) → `&pot=` on the stream URL. Everything is wrapped
//! so a failure or timeout returns `None` and the orchestrator falls through to the non-PoToken
//! clients (graceful degradation — context/06 §5).
//!
//! BotGuard itself runs in [`botguard`], on `rustypipe-botguard` (deno_core + JSDOM), **not** in a
//! hidden webview. That is the 2026-08-25 fix for KI-1: googlevideo rejects every token a real
//! browser engine mints, whatever origin, engine, user agent or settings it is given, because
//! `/GenerateIT` hands that attestation an integrity token of the wrong class. See `botguard.rs`
//! and `progress/KNOWN-ISSUES.md` KI-1.

mod botguard;
mod keep;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::db::{now_secs, Db};
use crate::http::WEB_UA;
use keep::Miss;

/// Overall budget for one song's mint: at most a bootstrap that is already running and one of its
/// own (each a `/Create`, a VM run and a `/GenerateIT`, measured at ~1.2s). Hunting for the accepted
/// integrity-token class is [`PoTokenGenerator::warm`]'s, off the song's time.
const MINT_BUDGET: Duration = Duration::from_secs(20);
/// Budget for one mint on an already-bootstrapped runtime. Pure JS, no network.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// Safety margin before the integrity token's TTL (context/04 §GenerateIT).
const EXPIRY_MARGIN: Duration = Duration::from_secs(10 * 60);
/// A bootstrap that has nothing to show after this long and then fails, or is given up on, marks
/// BotGuard as stuck (see [`PoTokenGenerator::stuck`]). One that fails sooner (no network, a
/// refused connection) costs a track start next to nothing, so the next one simply tries again.
const STUCK_AFTER: Duration = Duration::from_secs(5);

struct Minter {
    session_id: String,
    expires_at: Instant,
    inner: botguard::Minter,
    last_used: Instant,
}

impl Minter {
    fn valid_for(&self, session_id: &str) -> bool {
        self.session_id == session_id && Instant::now() < self.expires_at
    }
}

/// Where the session token is persisted between runs. Internal: not in `UI_SETTINGS`, so the
/// webview can neither read nor write it.
const SESSION_TOKEN_KEY: &str = "potoken_session";
/// Where the [`Miss`] is.
const MISS_KEY: &str = "potoken_miss";

/// The running minter's class, in `PoTokenGenerator::live`.
const LIVE_NONE: u8 = 0;
const LIVE_REJECTED: u8 = 1;
const LIVE_ACCEPTED: u8 = 2;

/// Cached session token (context/04: minted from visitorData, ~12h TTL). Lives OUTSIDE the
/// [`Minter`] so the mint-and-drop idle teardown doesn't force a full BotGuard bootstrap on the
/// next track start just to re-learn a string we already had.
///
/// Also survives the process, in `settings`. Google's own `/GenerateIT` says how long it is good
/// for (43200s, ~12h), and re-minting means standing up a V8 isolate and solving BotGuard several
/// times over to re-learn a string we were told stays valid until tomorrow. `expires_at` is
/// therefore wall-clock, not an `Instant`, which cannot outlive the process.
#[derive(serde::Serialize, serde::Deserialize)]
struct SessionToken {
    session_id: String,
    token: String,
    expires_at: i64,
    /// From the accepted class. One that is not is good for this run's `/player` calls and is not
    /// kept: loading it at the next launch used to stand in for a bootstrap, which the first song
    /// then waited for. Absent on a token an older version kept without knowing.
    #[serde(default)]
    accepted: bool,
}

impl SessionToken {
    fn valid_for(&self, session_id: &str, now: i64) -> bool {
        self.session_id == session_id && now < self.expires_at
    }
}

pub struct PoTokenGenerator {
    db: Arc<Db>,
    minter: Mutex<Option<Minter>>,
    /// Session token cache — see [`SessionToken`].
    session_token: Mutex<Option<SessionToken>>,
    /// Latched once the JS runtime proves unusable — thereafter always degrade to the non-PoToken
    /// clients (context/04 §BadWebViewException).
    runtime_bad: AtomicBool,
    /// The running minter's class.
    live: AtomicU8,
    miss: std::sync::Mutex<Option<Miss>>,
    /// One [`Self::warm`] at a time.
    hunting: AtomicBool,
    /// The last bootstrap hung: some networks take the connection to `/Create` and never answer
    /// (#613). Until a token is minted again, nobody waits for one: every caller degrades at once
    /// and leaves a retry running behind it, so the track after the network recovers has a token.
    stuck: AtomicBool,
}

/// Marks BotGuard as stuck when a bootstrap ends without a result after [`STUCK_AFTER`]. A drop,
/// not a check on the result: a caller that runs out of `MINT_BUDGET` drops the bootstrap, and
/// the mark has to be there before the minter lock goes to whoever queued behind it.
struct Attempt<'a> {
    started: Instant,
    stuck: &'a AtomicBool,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if self.started.elapsed() >= STUCK_AFTER {
            self.stuck.store(true, Ordering::SeqCst);
        }
    }
}

impl PoTokenGenerator {
    pub fn new(db: Arc<Db>) -> Self {
        // A token stored by a previous run is as good as one minted now, right up to its expiry.
        // A wrong-session or expired one is simply never returned by `cached_session_token`, so it
        // costs nothing to load it optimistically and let the normal validity check reject it.
        let stored: Option<SessionToken> =
            db.get_setting(SESSION_TOKEN_KEY).and_then(|raw| serde_json::from_str(&raw).ok());
        let stored = stored.filter(|t| t.accepted);
        let miss = db.get_setting(MISS_KEY).and_then(|raw| serde_json::from_str(&raw).ok());
        if let Some(t) = &stored {
            tracing::debug!(
                expires_in = t.expires_at - now_secs(),
                "loaded stored PoToken session"
            );
        }
        PoTokenGenerator {
            db,
            minter: Mutex::new(None),
            session_token: Mutex::new(stored),
            runtime_bad: AtomicBool::new(false),
            live: AtomicU8::new(LIVE_NONE),
            miss: std::sync::Mutex::new(miss),
            hunting: AtomicBool::new(false),
            stuck: AtomicBool::new(false),
        }
    }

    /// Forget the session token, in memory and on disk.
    ///
    /// Called when a web-client stream is rejected (the orchestrator's off-hot-path self-heal).
    /// Without this a token that Google stopped honouring early would be replayed for the rest of
    /// its nominal 12 hours instead of only until the next launch.
    pub async fn invalidate_session_token(&self) {
        *self.session_token.lock().await = None;
        self.db.delete_setting(SESSION_TOKEN_KEY);
    }

    /// Session token for the `/player` request body (context/04). Cheap when cached; otherwise
    /// performs the full bootstrap (and leaves the minter warm for streaming-token mints).
    pub async fn get_session_po_token(self: &Arc<Self>, visitor_data: &str) -> Option<String> {
        if self.runtime_bad.load(Ordering::SeqCst) {
            return None;
        }
        if let Some(token) = self.cached_session_token(visitor_data).await {
            return Some(token);
        }
        if self.stuck.load(Ordering::SeqCst) {
            self.retry_in_background(visitor_data);
            return None;
        }
        match timeout(MINT_BUDGET, self.mint_session(visitor_data)).await {
            Ok(Ok(token)) => Some(token),
            Ok(Err(e)) => {
                self.on_failure("session", &e).await;
                None
            }
            Err(_) => {
                tracing::warn!("PoToken session mint timed out — degrading");
                self.teardown();
                None
            }
        }
    }

    /// The session token if there is one already, for a song that is not going to wait for it.
    pub async fn session_token_now(&self, visitor_data: &str) -> Option<String> {
        self.cached_session_token(visitor_data).await
    }

    /// Per-video streaming token for the `&pot=` URL param (context/04). Builds/reuses the
    /// minter; call ONLY when a web-client stream URL actually resolved (post-decipher).
    pub async fn get_streaming_po_token(
        self: &Arc<Self>,
        video_id: &str,
        visitor_data: &str,
    ) -> Option<String> {
        if self.runtime_bad.load(Ordering::SeqCst) {
            return None;
        }
        if self.stuck.load(Ordering::SeqCst) {
            self.retry_in_background(visitor_data);
            return None;
        }
        match timeout(MINT_BUDGET, self.mint_streaming(video_id, visitor_data)).await {
            Ok(Ok(pot)) => Some(pot),
            Ok(Err(e)) => {
                self.on_failure(video_id, &e).await;
                None
            }
            Err(_) => {
                tracing::warn!(video_id, "PoToken streaming mint timed out — degrading");
                self.teardown();
                None
            }
        }
    }

    async fn on_failure(&self, what: &str, e: &botguard::Error) {
        tracing::warn!(what, error = %e, "PoToken mint failed — degrading");
        if matches!(e, botguard::Error::Fatal(_)) {
            self.runtime_bad.store(true, Ordering::SeqCst);
        }
        self.teardown();
    }

    async fn cached_session_token(&self, visitor_data: &str) -> Option<String> {
        let now = now_secs();
        self.session_token
            .lock()
            .await
            .as_ref()
            .filter(|t| t.valid_for(visitor_data, now))
            .map(|t| t.token.clone())
    }

    /// Ensure `self.minter` holds a valid minter for `visitor_data`, (re)building it (which also
    /// refreshes the cached session token) if needed. Returns the locked guard so callers needing
    /// the minter (streaming mint) can keep using it without a re-lock race.
    async fn ensure_minter<'a>(
        &'a self,
        visitor_data: &str,
    ) -> Result<tokio::sync::MutexGuard<'a, Option<Minter>>, botguard::Error> {
        let mut guard = self.minter.lock().await;
        if !guard.as_ref().is_some_and(|m| m.valid_for(visitor_data)) {
            // Queued on the lock behind the bootstrap that hung: don't sit through another.
            if self.stuck.load(Ordering::SeqCst) {
                return Err(botguard::Error::Transient("the last bootstrap hung".into()));
            }
            *guard = Some(self.create_minter(visitor_data).await?);
        }
        Ok(guard)
    }

    /// Session token off a warm (or freshly built) minter.
    ///
    /// `create_minter` caches one on the way, but the orchestrator's self-heal drops the cached
    /// token and leaves the minter alive (`invalidate_session_token`, called from
    /// orchestrator.rs when a web-client stream fails HEAD validation). Minting here is what stops
    /// that from leaving the session with no session token until the idle teardown: while a queue
    /// keeps playing, `last_used` keeps refreshing and the minter never ages out.
    async fn mint_session(&self, visitor_data: &str) -> Result<String, botguard::Error> {
        let mut guard = self.ensure_minter(visitor_data).await?;
        if let Some(token) = self.cached_session_token(visitor_data).await {
            return Ok(token); // ensure_minter built one, which caches a token on the way
        }
        let minter = guard.as_mut().expect("minter present");
        minter.last_used = Instant::now();
        // The token is only good while the integrity token behind it is, which is what the
        // minter's own expiry tracks.
        let good_for = minter.expires_at.saturating_duration_since(Instant::now());
        let token = timeout(CALL_TIMEOUT, minter.inner.mint(visitor_data))
            .await
            .map_err(|_| botguard::Error::Transient("session mint timed out".into()))??;
        self.store_session_token(visitor_data, token.clone(), good_for).await;
        Ok(token)
    }

    /// Per-video token (identifier = videoId). One retry with a fresh minter on failure.
    async fn mint_streaming(
        &self,
        video_id: &str,
        visitor_data: &str,
    ) -> Result<String, botguard::Error> {
        let mut guard = self.ensure_minter(visitor_data).await?;
        let minter = guard.as_mut().expect("minter present");
        minter.last_used = Instant::now();
        match timeout(CALL_TIMEOUT, minter.inner.mint(video_id)).await {
            Ok(Ok(pot)) => Ok(pot),
            other => {
                let why = match other {
                    Ok(Err(e)) => e.to_string(),
                    _ => "mint timed out".to_owned(),
                };
                tracing::debug!(error = why, "per-video mint failed, rebuilding minter once");
                let fresh = self.create_minter(visitor_data).await?;
                let pot = timeout(CALL_TIMEOUT, fresh.inner.mint(video_id))
                    .await
                    .map_err(|_| botguard::Error::Transient("mint timed out".into()))??;
                *guard = Some(fresh);
                Ok(pot)
            }
        }
    }

    /// One bootstrap: a BotGuard runtime in whichever integrity-token class it landed, plus the
    /// session token it minted on the way (see [`botguard::Minter::spawn`]).
    async fn create_minter(&self, session_id: &str) -> Result<Minter, botguard::Error> {
        // The one it replaces is freed by the bootstrap itself.
        self.live.store(LIVE_NONE, Ordering::SeqCst);
        let attempt = Attempt { started: Instant::now(), stuck: &self.stuck };
        let b = botguard::Minter::spawn(WEB_UA.to_owned(), session_id.to_owned()).await?;
        // It worked, however long it took.
        std::mem::forget(attempt);
        // One lifetime, two clocks: the minter never outlives this process, so its expiry stays an
        // `Instant`, while the session token is written to disk and needs wall-clock.
        let good_for = Duration::from_secs(b.lifetime_secs).saturating_sub(EXPIRY_MARGIN);

        self.landed(b.accepted);
        self.store_session_token(session_id, b.session_token, good_for).await;

        Ok(Minter {
            session_id: session_id.to_owned(),
            expires_at: Instant::now() + good_for,
            inner: b.minter,
            last_used: Instant::now(),
        })
    }

    /// Cache a session token good for `good_for`, in memory and on disk.
    ///
    /// Locks `session_token` and nothing else: every caller already holds the `minter` lock, so
    /// the one lock order in this file is minter → session_token.
    async fn store_session_token(&self, session_id: &str, token: String, good_for: Duration) {
        self.stuck.store(false, Ordering::SeqCst); // a token was just minted: BotGuard answers
        let token = SessionToken {
            session_id: session_id.to_owned(),
            token,
            expires_at: now_secs() + good_for.as_secs() as i64,
            accepted: self.live.load(Ordering::SeqCst) == LIVE_ACCEPTED,
        };
        self.keep_token(&token);
        *self.session_token.lock().await = Some(token);
    }

    /// Between runs only an accepted-class token is worth keeping ([`SessionToken::accepted`]).
    fn keep_token(&self, token: &SessionToken) {
        match serde_json::to_string(token) {
            Ok(json) if token.accepted => {
                self.db.set_setting(SESSION_TOKEN_KEY, &json);
            }
            _ => {
                self.db.delete_setting(SESSION_TOKEN_KEY);
            }
        }
    }

    /// Have a minter ready for `visitor_data` before a stream has to be signed (context/04
    /// §startup): at launch, and as a song starts resolving. In the background, and only as many
    /// bootstraps as [`keep::due`] allows; between two of them a waiting song gets its turn.
    pub fn warm(self: &Arc<Self>, visitor_data: &str) {
        if self.runtime_bad.load(Ordering::SeqCst) || self.hunting.swap(true, Ordering::SeqCst) {
            return;
        }
        let (me, visitor) = (self.clone(), visitor_data.to_owned());
        crate::rt::spawn(async move {
            me.hunt(&visitor).await;
            me.hunting.store(false, Ordering::SeqCst);
        });
    }

    async fn hunt(&self, visitor_data: &str) {
        let session = self.cached_session_token(visitor_data).await.is_some();
        let live = self.live_class(visitor_data).await;
        let due = self.due(live, session);
        for attempt in 1..=due {
            let mut guard = self.minter.lock().await;
            // A song may have built one meanwhile. One left from before a bootstrap hung is not
            // good: nothing else would end `stuck`.
            let valid = !self.stuck.load(Ordering::SeqCst)
                && guard.as_ref().is_some_and(|m| m.valid_for(visitor_data));
            if valid && self.live.load(Ordering::SeqCst) == LIVE_ACCEPTED {
                return;
            }
            *guard = None;
            match timeout(CALL_TIMEOUT, self.create_minter(visitor_data)).await {
                Ok(Ok(m)) => *guard = Some(m),
                Ok(Err(e)) => return tracing::warn!(error = %e, "PoToken warm-up failed"),
                Err(_) => return tracing::warn!("PoToken warm-up timed out"),
            }
            if self.live.load(Ordering::SeqCst) == LIVE_ACCEPTED {
                return;
            }
            tracing::debug!(attempt, due, "BotGuard landed in the rejected class");
        }
    }

    /// [`keep::due`], and one at least after a bootstrap that hung: until one gets through, no song
    /// has a token.
    fn due(&self, live: Option<bool>, session: bool) -> usize {
        let due = keep::due(live, session, self.miss(), now_secs());
        due.max(usize::from(self.stuck.load(Ordering::SeqCst)))
    }

    /// The running minter's class, `None` when there is none for this session.
    async fn live_class(&self, visitor_data: &str) -> Option<bool> {
        let valid = self.minter.lock().await.as_ref().is_some_and(|m| m.valid_for(visitor_data));
        valid.then(|| self.live.load(Ordering::SeqCst) == LIVE_ACCEPTED)
    }

    fn miss(&self) -> Option<Miss> {
        *self.miss.lock().unwrap()
    }

    fn set_miss(&self, miss: Option<Miss>) {
        *self.miss.lock().unwrap() = miss;
        match miss.and_then(|m| serde_json::to_string(&m).ok()) {
            Some(json) => {
                self.db.set_setting(MISS_KEY, &json);
            }
            None => {
                self.db.delete_setting(MISS_KEY);
            }
        }
    }

    /// A bootstrap landed in this class.
    fn landed(&self, accepted: bool) {
        self.live.store(if accepted { LIVE_ACCEPTED } else { LIVE_REJECTED }, Ordering::SeqCst);
        self.set_miss((!accepted).then(|| Miss::again(self.miss(), now_secs())));
    }

    /// Whether a stream signed now is known to be refused, so the clients that need no token should
    /// go first.
    pub fn refused(&self) -> bool {
        self.live.load(Ordering::SeqCst) != LIVE_ACCEPTED
            && self.miss().is_some_and(|m| m.refused(now_secs()))
    }

    /// googlevideo served (or refused) a stream this minter signed. `true` when a refusal is the
    /// rejected class's doing, which nothing about the cipher or the player will cure.
    pub async fn judged(&self, served: bool) -> bool {
        if self.live.load(Ordering::SeqCst) != LIVE_REJECTED {
            return false;
        }
        if !served {
            if let Some(m) = self.miss().filter(|m| !m.refused) {
                self.set_miss(Some(Miss { refused: true, ..m }));
            }
            return true;
        }
        // The class arithmetic has drifted: this one is good after all, so it is kept as such.
        tracing::warn!(
            "a stream signed in the rejected class was served, ACCEPTED_MAX_IT is stale"
        );
        self.landed(true);
        if let Some(t) = self.session_token.lock().await.as_mut() {
            t.accepted = true;
            self.keep_token(t);
        }
        false
    }

    /// See [`PoTokenGenerator::stuck`]. One at a time, and only when a track asked for a token.
    fn retry_in_background(self: &Arc<Self>, visitor_data: &str) {
        self.warm(visitor_data);
    }

    /// Drop the runtime if it's been idle longer than `idle` — the mint-and-drop memory policy
    /// (Phase-0 decision): keep it warm while the queue mints, drop it when idle. Dropping the
    /// minter ends its thread and frees the V8 isolate.
    // ponytail: called from a periodic task in lib.rs; no self-spawned monitor.
    pub async fn teardown_if_idle(&self, idle: Duration) {
        let mut guard = self.minter.lock().await;
        if guard.as_ref().is_some_and(|m| m.last_used.elapsed() >= idle) {
            *guard = None;
            self.live.store(LIVE_NONE, Ordering::SeqCst);
            tracing::debug!("BotGuard runtime torn down (idle)");
        }
    }

    /// Drop the runtime after a failure. A held lock means someone is replacing it already, and
    /// waiting for them would hold a caller that is about to degrade for a whole bootstrap.
    fn teardown(&self) {
        if let Ok(mut guard) = self.minter.try_lock() {
            *guard = None;
            self.live.store(LIVE_NONE, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(session_id: &str, expires_at: i64) -> SessionToken {
        SessionToken {
            session_id: session_id.to_owned(),
            token: "tok".to_owned(),
            expires_at,
            accepted: true,
        }
    }

    /// The self-heal sequence: orchestrator.rs invalidates the session token while the minter is
    /// still alive, and something has to be able to put one back (before this, nothing but
    /// `create_minter` ever wrote one, so the session stayed tokenless until the idle teardown).
    /// The mint itself needs V8 and the network, so the end-to-end proof is the `live` test in
    /// botguard.rs; this pins the cache and the `settings` row either side of it.
    #[tokio::test]
    async fn a_session_token_can_be_stored_again_after_invalidation() {
        let db = Arc::new(Db::open(std::path::Path::new(":memory:")).unwrap());
        let g = PoTokenGenerator::new(db);
        g.landed(true);

        g.store_session_token("vd123", "tok".to_owned(), Duration::from_secs(3600)).await;
        assert_eq!(g.cached_session_token("vd123").await.as_deref(), Some("tok"));
        assert!(g.db.get_setting(SESSION_TOKEN_KEY).is_some());

        g.invalidate_session_token().await;
        assert_eq!(g.cached_session_token("vd123").await, None);
        assert_eq!(g.db.get_setting(SESSION_TOKEN_KEY), None);

        g.store_session_token("vd123", "tok2".to_owned(), Duration::from_secs(3600)).await;
        assert_eq!(g.cached_session_token("vd123").await.as_deref(), Some("tok2"));
    }

    /// Upstream #960: a rejected-class token was kept for twelve hours, and every launch in them
    /// took it for a reason not to look for a better one.
    #[tokio::test]
    async fn a_rejected_class_token_is_not_kept_between_runs() {
        let db = Arc::new(Db::open(std::path::Path::new(":memory:")).unwrap());
        let hour = Duration::from_secs(3600);

        let g = PoTokenGenerator::new(db.clone());
        g.landed(false);
        g.store_session_token("vd", "bad".to_owned(), hour).await;
        assert_eq!(g.cached_session_token("vd").await.as_deref(), Some("bad"), "good for this run");
        assert!(!g.refused(), "nothing has been refused yet");
        assert!(g.judged(false).await, "a refusal is the class's doing");
        assert!(g.refused());

        // The next launch: no token, and the refusal is known before a song asks.
        let g = PoTokenGenerator::new(db.clone());
        assert_eq!(g.cached_session_token("vd").await, None);
        assert!(g.refused());
        assert_eq!(keep::due(None, false, g.miss(), now_secs()), 1, "not eight at every start");

        // An accepted one ends all that, and is kept.
        g.landed(true);
        g.store_session_token("vd", "good".to_owned(), hour).await;
        assert!(!g.refused());
        assert!(!g.judged(false).await, "a refusal now means something else");
        let g = PoTokenGenerator::new(db.clone());
        assert_eq!(g.cached_session_token("vd").await.as_deref(), Some("good"));
        assert!(!g.refused());
    }

    #[tokio::test]
    async fn a_token_an_older_version_kept_is_dropped() {
        let db = Arc::new(Db::open(std::path::Path::new(":memory:")).unwrap());
        let far = now_secs() + 40_000;
        let old = format!(r#"{{"session_id":"vd","token":"t","expires_at":{far}}}"#);
        db.set_setting(SESSION_TOKEN_KEY, &old);
        assert_eq!(PoTokenGenerator::new(db).cached_session_token("vd").await, None);
    }

    /// The class cut is a measurement, and has moved before: a stream that plays outranks it.
    #[tokio::test]
    async fn a_served_stream_makes_its_token_worth_keeping() {
        let db = Arc::new(Db::open(std::path::Path::new(":memory:")).unwrap());
        let g = PoTokenGenerator::new(db.clone());
        g.landed(false);
        g.store_session_token("vd", "tok".to_owned(), Duration::from_secs(3600)).await;
        assert!(!g.judged(true).await);
        assert_eq!(g.miss(), None);
        let g = PoTokenGenerator::new(db);
        assert_eq!(g.cached_session_token("vd").await.as_deref(), Some("tok"));
    }

    /// #613 on a machine that only lands in the rejected class, where no try is due for half an hour.
    #[tokio::test]
    async fn a_hung_bootstrap_is_retried_when_no_other_is_due() {
        let db = Arc::new(Db::open(std::path::Path::new(":memory:")).unwrap());
        let g = PoTokenGenerator::new(db);
        g.landed(false);
        assert!(g.judged(false).await);
        assert_eq!((g.due(None, true), g.due(Some(false), true)), (0, 0));
        g.stuck.store(true, Ordering::SeqCst);
        assert_eq!((g.due(None, true), g.due(Some(false), true)), (1, 1));
    }

    /// #613: a network that takes the connection to BotGuard and never answers. One caller pays for
    /// finding out; after that nobody waits, and a retry gets through to the network even though
    /// the first bootstrap never came back.
    #[tokio::test]
    async fn a_hung_bootstrap_costs_one_wait_and_is_retried_off_the_hot_path() {
        // Every request BotGuard makes goes to this proxy, which accepts and says nothing.
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("HTTPS_PROXY", format!("http://{}", proxy.local_addr().unwrap()));
        let (tx, mut asked) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for conn in proxy.incoming() {
                open.push(conn);
                let _ = tx.send(());
            }
        });
        let db = Arc::new(Db::open(std::path::Path::new(":memory:")).unwrap());
        let g = Arc::new(PoTokenGenerator::new(db));

        // Two tracks ask at once, and the first gives up on it.
        let (first, second) = tokio::join!(
            timeout(STUCK_AFTER + Duration::from_secs(1), g.mint_session("vd123")),
            async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                g.mint_session("vd123").await
            }
        );
        assert!(first.is_err(), "the bootstrap hangs");
        assert!(second.is_err(), "whoever queued behind it is let go, not made to wait again");
        assert!(asked.try_recv().is_ok(), "the bootstrap did reach the network");

        let asked_at = Instant::now();
        assert_eq!(g.get_session_po_token("vd123").await, None);
        assert_eq!(g.get_streaming_po_token("vid", "vd123").await, None);
        assert!(asked_at.elapsed() < Duration::from_secs(1), "a track start waited");
        let retry = timeout(Duration::from_secs(20), asked.recv()).await;
        assert!(retry.is_ok(), "the hung bootstrap still holds the thread");

        g.store_session_token("vd123", "tok".to_owned(), Duration::from_secs(3600)).await;
        assert!(!g.stuck.load(Ordering::SeqCst), "a minted token ends it");
    }

    #[test]
    fn session_token_valid_for_matching_id_and_future_expiry() {
        assert!(token("vd123", 1_000).valid_for("vd123", 900));
    }

    #[test]
    fn session_token_invalid_for_wrong_id() {
        // Signing in or out changes visitorData, so a token minted for the old one must not be
        // replayed against the new one.
        assert!(!token("vd123", 1_000).valid_for("other", 900));
    }

    #[test]
    fn session_token_invalid_when_expired() {
        assert!(!token("vd123", 1_000).valid_for("vd123", 1_000), "expiry is exclusive");
        assert!(!token("vd123", 1_000).valid_for("vd123", 1_001));
    }

    #[test]
    fn session_token_survives_a_round_trip_through_settings() {
        // What is stored between runs. A shape change here silently turns every launch back into
        // a full BotGuard bootstrap (the load is a best-effort `ok()`), so pin it.
        let json = serde_json::to_string(&token("vd123", 4_000)).unwrap();
        let back: SessionToken = serde_json::from_str(&json).unwrap();
        assert!(back.valid_for("vd123", 3_999));
        assert_eq!(back.token, "tok");

        // Anything unreadable must read as "no token" rather than panic the constructor.
        assert!(serde_json::from_str::<SessionToken>("{}").is_err());
        assert!(serde_json::from_str::<SessionToken>("not json").is_err());
    }
}
