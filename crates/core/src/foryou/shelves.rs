//! What Home's Podcasts and Videos hold. `docs/xrnzic/for-you.md` has the rules.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use innertube::{BrowseItem, SongItem};
use serde::{Deserialize, Serialize};

use super::Mix;
use crate::db::now_secs;
use crate::listening;
use crate::state::AppState;

/// Home's "Podcasts" chip, the same in every language: of the moods it can ask for, number 12 on.
const PODCASTS: &str = "ggMGSgQIDBAD";
const KEPT: &str = "xrnzic_podcasts";
const FRESH_SECS: i64 = 6 * 3600;
const MOST: usize = 20;
/// The most of one artist, or of one podcast.
const EACH: usize = 2;

/// The last episodes read, when, and for whom.
#[derive(Serialize, Deserialize)]
struct Kept {
    who: String,
    at: i64,
    items: Vec<BrowseItem>,
}

/// The videos among the mixes' songs: one of each list by turns.
pub fn videos(mixes: &[Mix]) -> Vec<SongItem> {
    let longest = mixes.iter().map(|m| m.songs.len()).max().unwrap_or(0);
    let by_turns = (0..longest).flat_map(|i| mixes.iter().filter_map(move |m| m.songs.get(i)));
    let (mut seen, mut by) = (HashSet::new(), HashMap::new());
    by_turns
        .filter(|s| s.is_video && seen.insert(s.video_id.clone()) && room(&mut by, &s.artists))
        .take(MOST)
        .cloned()
        .collect()
}

fn room(by: &mut HashMap<String, usize>, who: &str) -> bool {
    let n = by.entry(who.to_lowercase()).or_default();
    *n += 1;
    *n <= EACH
}

/// The episodes of YouTube's shelves in their order, without those heard to the end.
fn episodes(shelves: Vec<Vec<BrowseItem>>, heard: &listening::Places) -> Vec<BrowseItem> {
    let (mut seen, mut by) = (HashSet::new(), HashMap::new());
    shelves
        .into_iter()
        .flatten()
        .filter(|i| heard.get(&i.id).is_none_or(|p| p.s > 0) && seen.insert(i.id.clone()))
        .filter(|i| room(&mut by, i.subtitle.as_deref().unwrap_or(&i.id)))
        .take(MOST)
        .collect()
}

/// The episodes read last for `who`, and whether they are still new enough.
pub fn podcasts(st: &AppState, who: &str) -> (Vec<BrowseItem>, bool) {
    let kept = st.db.get_setting(KEPT).and_then(|s| serde_json::from_str::<Kept>(&s).ok());
    let Some(kept) = kept.filter(|k| k.who == who) else { return (Vec::new(), false) };
    let fresh = (0..FRESH_SECS).contains(&(now_secs() - kept.at));
    (episodes(vec![kept.items], &listening::places(&st.db)), fresh)
}

/// Read them from YouTube: one request, as the chip's.
pub async fn read_podcasts(st: &Arc<AppState>, who: &str) -> Result<Vec<BrowseItem>, String> {
    let client = crate::pages::metadata_client(st)?;
    let feed = st.it.home(client, Some(PODCASTS)).await.map_err(|e| e.to_string())?;
    let shelves = feed.sections.into_iter().map(|s| s.items).collect();
    let items = episodes(shelves, &listening::places(&st.db));
    let kept = Kept { who: who.to_owned(), at: now_secs(), items: items.clone() };
    if let Ok(json) = serde_json::to_string(&kept) {
        st.db.set_setting(KEPT, &json);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, by: &str, is_video: bool) -> SongItem {
        SongItem { video_id: id.into(), artists: by.into(), is_video, ..Default::default() }
    }

    #[test]
    fn videos_come_from_every_list_by_turns() {
        let list = |songs: Vec<SongItem>| Mix { name: None, songs };
        let mixes = [
            list(vec![song("a", "An", true), song("b", "An", false), song("c", "An", true)]),
            list(vec![song("d", "Bo", true), song("a", "An", true), song("e", "an", true)]),
        ];
        let ids: Vec<String> = videos(&mixes).into_iter().map(|s| s.video_id).collect();
        assert_eq!(ids, ["a", "d", "c"], "a third by one artist is left out");
        assert!(videos(&[]).is_empty());
    }

    #[test]
    fn an_episode_heard_to_its_end_is_gone() {
        let card = |id: &str, show: &str| -> BrowseItem {
            serde_json::from_value(serde_json::json!({
                "kind": "song", "id": id, "title": id, "subtitle": show
            }))
            .unwrap()
        };
        let place = |s| listening::Place { at_ms: 1, s, of: 3000 };
        let heard = [("a".to_owned(), place(0)), ("b".to_owned(), place(700))].into();
        let shelves = vec![
            vec![card("a", "One"), card("b", "One"), card("c", "One")],
            vec![card("b", "One"), card("d", "One"), card("e", "Two")],
        ];
        let ids: Vec<String> = episodes(shelves, &heard).into_iter().map(|i| i.id).collect();
        assert_eq!(ids, ["b", "c", "e"]);
    }
}
