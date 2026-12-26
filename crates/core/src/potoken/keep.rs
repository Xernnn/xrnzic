//! What the app remembers about BotGuard's rejected class (xrnzic's own; upstream #960).
//!
//! A bootstrap that lands in the rejected class yields tokens googlevideo answers with 403. Some
//! machines only ever land there. Hunting for the other class then costs about ten seconds, and it
//! used to be paid by the first song of every launch. So a fruitless hunt is written down: the next
//! ones are a single try, never on a song's time, until half a day has passed.

use serde::{Deserialize, Serialize};

/// Bootstraps in a full hunt. At one accepted in three, eight miss once in 25.
pub const HUNT: usize = 8;
/// A fruitless hunt is not repeated in full for this long (seconds).
const HUNT_AGAIN: i64 = 12 * 60 * 60;
/// Between two single tries while the app runs (seconds).
const TRY_AGAIN: i64 = 30 * 60;

/// The rejected class, as last seen. Kept in `settings`, and gone once an accepted minter is up.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Miss {
    /// When the hunt that found nothing began.
    pub hunted: i64,
    /// The last bootstrap that landed in the rejected class.
    pub tried: i64,
    /// googlevideo has turned down a stream signed by this class. Only then is it known to be
    /// useless: the byte split the classes are told apart by has moved before.
    pub refused: bool,
}

impl Miss {
    /// One more bootstrap in the rejected class.
    pub fn again(last: Option<Miss>, now: i64) -> Miss {
        match last {
            Some(m) if m.fresh(now) => Miss { tried: now, ..m },
            _ => Miss { hunted: now, tried: now, refused: false },
        }
    }

    fn fresh(&self, now: i64) -> bool {
        (0..HUNT_AGAIN).contains(&(now - self.hunted))
    }

    /// Whether streams signed by this machine's tokens are known to be refused.
    pub fn refused(&self, now: i64) -> bool {
        self.refused && self.fresh(now)
    }
}

/// How many bootstraps are due.
///
/// `live` is the running minter's class (`None`: no minter), `session` whether there is a session
/// token to send with `/player`. Without either of what a song needs, one is always due.
pub fn due(live: Option<bool>, session: bool, miss: Option<Miss>, now: i64) -> usize {
    let hunt = match miss {
        Some(m) if m.fresh(now) => usize::from(now - m.tried >= TRY_AGAIN),
        _ => HUNT,
    };
    match live {
        Some(true) => 0,
        Some(false) => hunt,
        None if session && miss.is_some_and(|m| m.refused(now)) => hunt,
        None => hunt.max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000;

    fn miss(ago: i64, refused: bool) -> Option<Miss> {
        Some(Miss { hunted: NOW - ago, tried: NOW - ago, refused })
    }

    #[test]
    fn a_fruitless_hunt_is_not_repeated_at_every_start() {
        assert_eq!(due(None, false, None, NOW), HUNT, "nothing known: hunt");
        // A launch later the same day: one try, which also makes the session token.
        assert_eq!(due(None, false, miss(60, true), NOW), 1);
        assert_eq!(due(None, false, miss(60, false), NOW), 1);
        assert_eq!(due(None, false, miss(HUNT_AGAIN, true), NOW), HUNT, "half a day later");
        assert_eq!(due(None, false, miss(-60, true), NOW), HUNT, "a clock set back is no excuse");
    }

    #[test]
    fn a_running_app_tries_once_in_a_while() {
        assert_eq!(due(Some(true), true, None, NOW), 0, "accepted: nothing to look for");
        assert_eq!(due(Some(false), true, miss(60, true), NOW), 0);
        assert_eq!(due(Some(false), true, miss(TRY_AGAIN, true), NOW), 1);
        // Torn down while idle, tokens known to be useless: no point in standing one up again.
        assert_eq!(due(None, true, miss(60, true), NOW), 0);
        assert_eq!(due(None, true, miss(60, false), NOW), 1, "not known to be useless");
    }

    #[test]
    fn tries_after_a_hunt_do_not_put_off_the_next_one() {
        let first = Miss::again(None, NOW);
        let later = Miss::again(Some(Miss { refused: true, ..first }), NOW + TRY_AGAIN);
        assert_eq!((later.hunted, later.tried, later.refused), (NOW, NOW + TRY_AGAIN, true));
        let next = Miss::again(Some(later), NOW + HUNT_AGAIN);
        assert_eq!(
            (next.hunted, next.refused),
            (NOW + HUNT_AGAIN, false),
            "a new hunt, judged anew"
        );
        assert!(!later.refused(NOW + HUNT_AGAIN));
    }
}
