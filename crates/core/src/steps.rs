//! Where a song's loading time goes, one log line a step (xrnzic's own). `grep steps` in the log.

use std::sync::Mutex;
use std::time::Instant;

/// One resolve's clock.
pub struct Steps {
    video_id: String,
    start: Instant,
    last: Mutex<Instant>,
}

impl Steps {
    pub fn new(video_id: &str) -> Self {
        let now = Instant::now();
        Steps { video_id: video_id.to_owned(), start: now, last: Mutex::new(now) }
    }

    /// `step` (of `client`, if it is one client's) has just ended.
    pub fn done(&self, step: &str, client: &str) {
        let now = Instant::now();
        let last = std::mem::replace(&mut *self.last.lock().unwrap(), now);
        tracing::debug!(
            video_id = self.video_id,
            step,
            client,
            ms = (now - last).as_millis() as u64,
            total = (now - self.start).as_millis() as u64,
            "step"
        );
    }
}

/// The track on its way to its first sound.
struct Wait {
    pressed: Instant,
    /// Set by [`loaded`]: the track, when mpv was handed it, and where in it mpv starts.
    loaded: Option<(String, Instant, f64)>,
}

static WAIT: Mutex<Option<Wait>> = Mutex::new(None);

/// A track was asked for.
pub fn pressed() {
    *WAIT.lock().unwrap() = Some(Wait { pressed: Instant::now(), loaded: None });
}

/// mpv has its stream, starting at `from` seconds.
pub fn loaded(video_id: &str, from: f64) {
    if let Some(w) = WAIT.lock().unwrap().as_mut() {
        w.loaded = Some((video_id.to_owned(), Instant::now(), from));
    }
}

/// mpv is at `pos`: the first move past the start is the first sound.
pub fn heard(pos: f64) {
    let mut wait = WAIT.lock().unwrap();
    if !wait.as_ref().is_some_and(|w| w.loaded.as_ref().is_some_and(|l| moved(l.2, pos))) {
        return;
    }
    let Some(Wait { pressed, loaded: Some((video_id, at, _)) }) = wait.take() else { return };
    tracing::info!(
        video_id,
        stream_ms = (at - pressed).as_millis() as u64,
        audio_ms = at.elapsed().as_millis() as u64,
        total = pressed.elapsed().as_millis() as u64,
        "first audio"
    );
}

/// A position from the track that is leaving is nowhere near the new one's start.
fn moved(from: f64, pos: f64) -> bool {
    pos > from && pos < from + 5.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_sound_is_the_new_tracks() {
        assert!(!moved(0., 0.), "loaded, not playing yet");
        assert!(moved(0., 0.05));
        assert!(!moved(0., 183.), "the track before it");
        assert!(moved(60., 60.1) && !moved(60., 0.2));
    }
}
