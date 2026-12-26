//! Playlists kept out of sight (`docs/xrnzic/for-you.md`, "Hiding playlists"): the ones nobody made
//! by hand, single ones, and the sidebar's whole list. Nothing here deletes or changes a playlist.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::RwLock;

use innertube::BrowseItem;
use limusic_core::db::Db;
use limusic_core::devicelink::xrnzic::{self, HIDDEN_KEY as ONES_KEY};
use limusic_core::state::ON_REPEAT_ID;

/// "1" keeps the sidebar's "Your library" list away.
const LIST_KEY: &str = "xrnzic_hide_sidebar_list";

/// The playlists hidden one by one, as cards, so Settings can list them without the library.
static ONES: RwLock<Vec<BrowseItem>> = RwLock::new(Vec::new());
static LIST: AtomicBool = AtomicBool::new(false);
static CHANGES: AtomicU64 = AtomicU64::new(0);

fn bare(id: &str) -> &str {
    id.strip_prefix("VL").unwrap_or(id)
}

/// A list YouTube or the app fills by itself. A song's id is eleven characters and can start with
/// the same two letters by chance; no list's bare id is that long.
pub fn automatic(id: &str) -> bool {
    let list = bare(id);
    id == ON_REPEAT_ID || (list.starts_with("RD") && (id != list || list.len() != 11))
}

/// Read once at launch.
pub fn load(db: &Db) {
    LIST.store(db.get_setting(LIST_KEY).as_deref() == Some("1"), Relaxed);
    let ones = db.get_setting(ONES_KEY).and_then(|s| serde_json::from_str(&s).ok());
    *ONES.write().unwrap() = ones.unwrap_or_default();
}

pub fn ones() -> Vec<BrowseItem> {
    ONES.read().unwrap().clone()
}

/// Whether this one playlist was hidden, by its bare id.
pub fn is_one(id: &str) -> bool {
    ONES.read().unwrap().iter().any(|i| bare(&i.id) == bare(id))
}

/// Hides one playlist or shows it again. The caller notifies the library.
pub fn set_one(db: &Db, item: &BrowseItem, hide: bool) {
    let mut ones = ONES.write().unwrap();
    ones.retain(|i| bare(&i.id) != bare(&item.id));
    if hide {
        ones.push(BrowseItem { play_count: None, ..item.clone() });
    }
    match serde_json::to_string(&*ones) {
        Ok(json) => db.set_setting(ONES_KEY, &json),
        Err(e) => tracing::warn!("hiding: could not keep the list: {e}"),
    }
    xrnzic::hiding_changed(db);
    changed();
}

pub fn list_hidden() -> bool {
    LIST.load(Relaxed)
}

pub fn hide_list(db: &Db, on: bool) {
    db.set_setting(LIST_KEY, if on { "1" } else { "0" });
    LIST.store(on, Relaxed);
}

/// Another device's choice arrived.
pub fn reload(db: &Db) {
    load(db);
    crate::model::load_hidden(db);
    changed();
}

pub fn changed() {
    CHANGES.fetch_add(1, Relaxed);
}

/// Goes up with every change, for a page that keeps lists read under the old ones.
pub fn changes() -> u64 {
    CHANGES.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str) -> BrowseItem {
        serde_json::from_value(serde_json::json!({
            "kind": "playlist", "id": id, "title": "Rainy days", "subtitle": null,
            "thumbnail": null, "duration": null, "albumId": null, "playCount": null,
        }))
        .unwrap()
    }

    #[test]
    fn automatic_lists_are_the_ones_nobody_made() {
        for id in ["RDMM", "VLRDMM", "RDTMAK5uy_kset8", "VLRDCLAK5uy_k", "RDAMVMdQw4w9WgXcQ"] {
            assert!(automatic(id), "{id}");
        }
        assert!(automatic(ON_REPEAT_ID));
        for id in [
            "VLPLabc",
            "PLRDabc",
            "VLLM",
            "LM",
            "LOCALPLAYLIST:1",
            "MPREb_RD",
            "UCRDabc",
            // A song.
            "RDabcdefghi",
        ] {
            assert!(!automatic(id), "{id}");
        }
        assert!(!automatic(&limusic_core::foryou::id(0)), "For you has a place of its own");
    }

    #[test]
    fn a_hidden_playlist_is_listed_until_it_is_shown() {
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        let one = card("VLPLhiding-test");
        set_one(&db, &one, true);
        set_one(&db, &one, true);
        assert!(crate::model::hidden("VLPLhiding-test") && crate::model::hidden("PLhiding-test"));
        let kept: Vec<BrowseItem> =
            serde_json::from_str(&db.get_setting(ONES_KEY).unwrap()).unwrap();
        assert_eq!(kept.iter().filter(|i| i.id == one.id).count(), 1);
        // Still on Library's Playlists page and in its search.
        assert!(!crate::model::switched_off("VLPLhiding-test"));
        assert_eq!(ones().iter().find(|i| i.id == one.id).unwrap().title, "Rainy days");
        set_one(&db, &one, false);
        assert!(!crate::model::hidden("VLPLhiding-test"));
    }
}
