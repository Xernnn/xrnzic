//! What this app adds to the link: the taste, what is hidden, the skips and the day's mixes, as one
//! action beside Limusic's own (`docs/xrnzic/for-you.md`, "Between linked devices"). `wire` decides
//! what an arrived one changes; this reads and writes it here and knows who gets it when.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use innertube::AccountInfo;
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::super::{now_ms, LinkSession};
use crate::db::Db;
use crate::state::AppState;
use crate::{foryou, listening};

pub mod wire;
use wire::{bare, Hiding, Shared, Taste};

pub(super) const KIND: &str = "sync_xrnzic";
/// The event the window gets when something arrived: `{hiding, foryou}`, what it changed.
pub const ARRIVED: &str = "link-xrnzic";

const TASTE_AT: &str = "xrnzic_taste_at";
const HIDING_AT: &str = "xrnzic_hiding_at";
/// What the window keeps of the hiding (`native/src/hiding.rs`, `native/src/model.rs`).
pub const HIDDEN_KEY: &str = "xrnzic_hidden_playlists";
const AUTOMATIC_KEY: &str = "native_hide_on_repeat";
const LIKED_KEY: &str = "native_hide_liked";
const HIDING: [&str; 3] = [HIDDEN_KEY, AUTOMATIC_KEY, LIKED_KEY];
/// The signed-in channel, for an account whose saved identity came without one: `{who, id}`.
const CHANNEL_KEY: &str = "xrnzic_channel";

/// How long after the last change it goes out.
const SETTLE: Duration = Duration::from_secs(2);
static CHANGED: Notify = Notify::const_new();

/// Something shared was changed here.
pub fn changed() {
    CHANGED.notify_one();
}

/// The listener changed what is hidden: the newest choice wins on every device.
pub fn hiding_changed(db: &Db) {
    touch(db, HIDING_AT, &HIDING);
}

pub(crate) fn taste_changed(db: &Db) {
    touch(db, TASTE_AT, &[foryou::TASTE_KEY]);
}

fn touch(db: &Db, key: &str, choices: &[&str]) {
    let at = wire::stamp(changed_at(db, key, choices), now_ms());
    db.set_setting(key, &at.to_string());
    changed();
}

/// When a choice was last made. One from before this was kept counts as 1, one never made as 0.
fn changed_at(db: &Db, key: &str, choices: &[&str]) -> i64 {
    let made = || i64::from(choices.iter().any(|k| db.get_setting(k).is_some()));
    db.get_setting(key).and_then(|s| s.parse().ok()).unwrap_or_else(made)
}

/// Sends what changes here, for as long as the app runs.
pub(crate) async fn run(state: Arc<AppState>) {
    loop {
        CHANGED.notified().await;
        while tokio::time::timeout(SETTLE, CHANGED.notified()).await.is_ok() {}
        state.link.send_changed(&state);
    }
}

/// Whose mixes are here ([`wire::account`]). `None`: signed in, the channel not known.
pub(crate) fn account(state: &AppState) -> Option<String> {
    if !state.it.is_logged_in() {
        return wire::account(Some(""));
    }
    let me = state.account_snapshot();
    if let Some(id) = me["channelId"].as_str().filter(|id| !id.is_empty()) {
        return wire::account(Some(id));
    }
    let kept: Value = serde_json::from_str(&state.db.get_setting(CHANNEL_KEY)?).ok()?;
    let id = kept["id"].as_str().filter(|_| !who(&me).is_empty() && kept["who"] == who(&me));
    wire::account(Some(id?))
}

fn who(me: &Value) -> &str {
    ["handle", "email", "name"].iter().find_map(|k| me[k].as_str()).unwrap_or("")
}

/// YouTube said who is signed in: an identity saved without its channel gets one, and what the
/// other devices had for it is asked for again.
pub(crate) fn met(state: &AppState, info: &AccountInfo) {
    let Some(id) = info.channel_id.as_deref().filter(|_| account(state).is_none()) else { return };
    let me = state.account_snapshot();
    state.db.set_setting(CHANNEL_KEY, &json!({ "who": who(&me), "id": id }).to_string());
    state.link.greet_again();
}

fn hiding(db: &Db) -> Hiding {
    let on = |key| db.get_setting(key).as_deref() == Some("1");
    let playlists = cards(db)
        .iter()
        .filter_map(|c| {
            Some((bare(c["id"].as_str()?)?.to_owned(), c["title"].as_str().unwrap_or("").into()))
        })
        .collect();
    let at_ms = changed_at(db, HIDING_AT, &HIDING);
    Hiding { at_ms, automatic: on(AUTOMATIC_KEY), liked: on(LIKED_KEY), playlists }
}

/// The hidden playlists as the window keeps them.
fn cards(db: &Db) -> Vec<Value> {
    db.get_setting(HIDDEN_KEY).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Everything this device has to share.
fn held(db: &Db, mixes: Option<wire::Mixes>) -> Shared {
    let ids = foryou::taste(db).iter().filter_map(|id| bare(id).map(str::to_owned)).collect();
    let taste = Taste { at_ms: changed_at(db, TASTE_AT, &[foryou::TASTE_KEY]), ids };
    let (skips, places) = (foryou::skips(db), listening::places(db));
    Shared { taste, hiding: hiding(db), skips, places, mixes }
}

fn keep_taste(db: &Db, new: &Taste) {
    let mut ids: Vec<String> = new.ids.iter().map(|id| format!("VL{id}")).collect();
    ids.extend(foryou::taste(db).into_iter().filter(|id| bare(id).is_none()));
    foryou::put_taste(db, &ids);
    db.set_setting(TASTE_AT, &new.at_ms.to_string());
}

fn keep_hiding(db: &Db, new: &Hiding) {
    let old = cards(db);
    let of = |c: &Value| c["id"].as_str().and_then(bare).map(str::to_owned);
    let mut all: Vec<Value> = old.iter().filter(|c| of(c).is_none()).cloned().collect();
    all.extend(new.playlists.iter().map(|(id, title)| {
        let known = old.iter().find(|c| of(c).as_ref() == Some(id)).cloned();
        known.unwrap_or_else(|| {
            json!({ "kind": "playlist", "id": format!("VL{id}"), "title": title, "subtitle": null,
                    "thumbnail": null, "duration": null, "albumId": null, "playCount": null })
        })
    }));
    db.set_setting(HIDDEN_KEY, &json!(all).to_string());
    db.set_setting(AUTOMATIC_KEY, if new.automatic { "1" } else { "0" });
    db.set_setting(LIKED_KEY, if new.liked { "1" } else { "0" });
    db.set_setting(HIDING_AT, &new.at_ms.to_string());
}

/// Writes down what `new` has over `old`, except the mixes. Answers whether the taste and the
/// hiding changed.
fn keep(db: &Db, old: &Shared, new: &Shared) -> (bool, bool) {
    let (taste, hiding) = (new.taste != old.taste, new.hiding != old.hiding);
    if taste {
        keep_taste(db, &new.taste);
    }
    if hiding {
        keep_hiding(db, &new.hiding);
    }
    let more: BTreeMap<_, _> =
        new.skips.iter().filter(|(id, n)| old.skips.get(*id) != Some(n)).collect();
    if !more.is_empty() {
        foryou::more_skips(db, &more);
    }
    let newer = |(id, p): &(&String, &listening::Place)| old.places.get(*id) != Some(*p);
    let places: listening::Places =
        new.places.iter().filter(newer).map(|(id, p)| (id.clone(), *p)).collect();
    if !places.is_empty() {
        listening::put(db, &places);
    }
    (taste, hiding)
}

impl LinkSession {
    /// `mixes`: with the day's mixes, unless that device is known to have these.
    fn send_shared(&self, state: &AppState, to: &str, mixes: impl Fn(Option<i64>) -> bool) {
        let shared = held(&self.db, foryou::held(state));
        let made = shared.mixes.as_ref().map(|m| m.made_ms);
        let msg = shared.message(mixes(made));
        if let Some(made) = made.filter(|_| msg.get("mixes").is_some()) {
            self.sync().mixes.insert(to.to_owned(), made);
        }
        self.send_to(to, msg);
    }

    /// After a hello from a device both sides share with: everything.
    pub(super) fn send_all(&self, to: &str) {
        if let Some(state) = self.app.try_state() {
            self.send_shared(&state, to, |_| true);
        }
    }

    fn send_changed(&self, state: &AppState) {
        for id in self.listeners(|h| h.history, true) {
            let has = self.sync().mixes.get(&id).copied();
            self.send_shared(state, &id, |made| made != has);
        }
    }

    pub(super) fn receive_shared(&self, from: &str, a: &Value) {
        let Some(state) = self.app.try_state() else { return };
        if let Some(made) = a["mixes"]["made_ms"].as_i64() {
            self.sync().mixes.insert(from.to_owned(), made);
        }
        let old = held(&self.db, foryou::held(&state));
        let new = wire::take(&old, a, account(&state).as_deref(), now_ms());
        let (taste, hiding) = keep(&self.db, &old, &new);
        if taste {
            // Whoever changed it draws the mixes again and sends them.
            foryou::taste_arrived(&state);
        }
        let made = |s: &Shared| s.mixes.as_ref().map_or(0, |m| m.made_ms);
        let mixes = made(&new) != made(&old);
        if let Some(m) = new.mixes.filter(|_| mixes) {
            foryou::arrived(&state, m);
        }
        if taste || hiding || mixes {
            let _ = self.app.emit(ARRIVED, json!({ "hiding": hiding, "foryou": taste || mixes }));
        }
    }

    /// Another account is signed in here, or its channel is known now: every device says again
    /// what it has.
    pub fn greet_again(&self) {
        for id in self.online() {
            self.sync_hello(&id, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        Db::open(std::path::Path::new(":memory:")).unwrap()
    }

    fn all(d: &Db) -> Shared {
        held(d, None)
    }

    #[test]
    fn a_choice_from_before_stamps_counts_as_one_and_none_as_nothing() {
        let d = db();
        assert_eq!((all(&d).taste.at_ms, all(&d).hiding.at_ms), (0, 0));
        // As 0.2.0 left them.
        d.set_setting(foryou::TASTE_KEY, r#"["VLPLa"]"#);
        d.set_setting(LIKED_KEY, "0");
        assert_eq!((all(&d).taste.at_ms, all(&d).hiding.at_ms), (1, 1));
        hiding_changed(&d);
        foryou::set_taste(&d, &["VLPLb".into()]);
        assert!(all(&d).taste.at_ms > 1 && all(&d).hiding.at_ms > 1);
    }

    #[test]
    fn a_change_outlives_a_clock_set_back() {
        let d = db();
        let ahead = now_ms() + 1_000_000;
        d.set_setting(HIDING_AT, &ahead.to_string());
        hiding_changed(&d);
        assert_eq!(all(&d).hiding.at_ms, ahead + 1);
    }

    #[test]
    fn what_arrives_lands_beside_what_lives_here_only() {
        let (here, there) = (db(), db());
        let card = |id: &str, title: &str| json!({ "kind": "playlist", "id": id, "title": title });
        foryou::put_taste(&here, &["LOCALPLAYLIST:1".into(), "VLPLold".into()]);
        let hid = [card("LOCALPLAYLIST:2", "Mine"), card("VLPLold", "Old")];
        here.set_setting(HIDDEN_KEY, &json!(hid).to_string());

        foryou::set_taste(&there, &["VLPLnew".into(), "VLLM".into(), "LOCALPLAYLIST:9".into()]);
        there.set_setting(HIDDEN_KEY, &json!([card("VLPLhid", "Loud")]).to_string());
        there.set_setting(AUTOMATIC_KEY, "1");
        hiding_changed(&there);

        let old = all(&here);
        let new = wire::take(&old, &all(&there).message(true), Some(""), now_ms());
        assert_eq!(keep(&here, &old, &new), (true, true));
        assert_eq!(foryou::taste(&here), ["VLPLnew", "VLLM", "LOCALPLAYLIST:1"]);
        let ids: Vec<Value> = cards(&here).iter().map(|c| c["id"].clone()).collect();
        assert_eq!(ids, ["LOCALPLAYLIST:2", "VLPLhid"]);
        assert_eq!(here.get_setting(AUTOMATIC_KEY).as_deref(), Some("1"));
        // Both hold the same now, and neither has anything to say to the other.
        assert_eq!((all(&here).taste, all(&here).hiding), (all(&there).taste, all(&there).hiding));
        let again = wire::take(&all(&here), &all(&there).message(true), Some(""), now_ms());
        assert_eq!(keep(&here, &all(&here), &again), (false, false));
    }

    #[test]
    fn skips_never_go_down() {
        let d = db();
        foryou::more_skips(&d, &BTreeMap::from([(&"aaaaaaaaaa1".to_owned(), &3)]));
        foryou::more_skips(&d, &BTreeMap::from([(&"aaaaaaaaaa1".to_owned(), &2)]));
        assert_eq!(all(&d).skips, BTreeMap::from([("aaaaaaaaaa1".to_owned(), 3)]));
    }
}
