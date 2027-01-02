//! How Home comes before the listener arranges it: "For you" first, and YouTube's charts and generic
//! shelves off. An arrangement made in Edit Home is never changed; it is only read here.

use crate::home_layout::Layout;

/// The key Edit Home keeps "For you" under.
pub const KEY: &str = "@foryou";

/// Two sections that are off until asked for.
pub const PODCASTS: &str = "@podcasts";
pub const VIDEOS: &str = "@videos";

/// How many days a section can be shown or hidden for.
pub const DAYS: [i64; 3] = [3, 7, 30];

/// Stands in a layout's `hidden` for every generic shelf, whatever YouTube calls it that day.
const GENERIC: &str = "@generic";
/// Before a generic shelf's key: this one was switched back on.
const BACK: char = '+';

/// The shelves that stay: YouTube's from the listener's own library and plays. Every other one is a
/// chart, a trend or a list everybody gets. The phone app hides the same ones.
const PERSONAL: [&str; 7] = [
    "listen_again",
    "listen_together",
    "fresh_finds",
    "from_library",
    "mixed_for_you",
    "daily_discover",
    "albums_for_you",
];

/// Home before anything is arranged. Top picks goes with the shelves it is dealt from.
pub fn start() -> Layout {
    Layout { hidden: vec!["@picks".into(), GENERIC.into()], ..Layout::default() }
}

/// An arrangement made before there was a "For you" has no place for it: the first one.
pub fn placed(mut layout: Layout) -> Layout {
    if !layout.order.is_empty() && layout.rank(KEY).is_none() {
        layout.order.insert(0, KEY.into());
    }
    layout
}

fn covered(hidden: &[String], key: &str) -> bool {
    if [PODCASTS, VIDEOS].contains(&key) {
        return true;
    }
    let generic = !key.starts_with('@') && !PERSONAL.contains(&key);
    generic && hidden.iter().any(|k| k == GENERIC)
}

pub(crate) fn shows(hidden: &[String], key: &str) -> bool {
    let back = |k: &String| k.strip_prefix(BACK) == Some(key);
    !hidden.iter().any(|k| k == key) && (!covered(hidden, key) || hidden.iter().any(back))
}

pub(crate) fn set_shown(hidden: &mut Vec<String>, key: &str, on: bool) {
    hidden.retain(|k| k != key && k.strip_prefix(BACK) != Some(key));
    match (on, covered(hidden, key)) {
        (true, true) => hidden.push(format!("{BACK}{key}")),
        (false, false) => hidden.push(key.to_owned()),
        _ => {}
    }
}

/// Show or hide a section for some days: then it goes back to how it was.
pub fn set_shown_for(layout: &mut Layout, key: &str, on: bool, days: i64, now: i64) {
    layout.set_shown(key, on);
    layout.until.insert(key.to_owned(), now + days * 86_400);
}

/// Turn back what was shown or hidden for some days that are over. True when anything was.
pub fn settle(layout: &mut Layout, now: i64) -> bool {
    let over = |(key, at): (&String, &i64)| (*at <= now).then(|| key.clone());
    let over: Vec<String> = layout.until.iter().filter_map(over).collect();
    for key in &over {
        layout.set_shown(key, !layout.shows(key));
    }
    !over.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::home_layout;

    fn db() -> Db {
        Db::open(std::path::Path::new(":memory:")).unwrap()
    }

    #[test]
    fn home_comes_without_charts() {
        let layout = home_layout::load(&db());
        for off in
            ["trending", "quick_picks", "music_videos", "new_releases", "Today's hits", "@picks"]
        {
            assert!(!layout.shows(off), "{off}");
        }
        for on in [KEY, "@shortcuts", "@hour", "listen_again", "mixed_for_you", "from_library"] {
            assert!(layout.shows(on), "{on}");
        }
    }

    #[test]
    fn a_chart_switched_on_stays_on_and_goes_off_again() {
        let d = db();
        let mut layout = home_layout::load(&d);
        layout.set_shown("Today's hits", true);
        layout.set_shown("Today's hits", true);
        home_layout::save(&d, &layout);
        let mut layout = home_layout::load(&d);
        assert!(layout.shows("Today's hits") && !layout.shows("trending"));
        layout.set_shown("Today's hits", false);
        assert_eq!(layout, start());
    }

    #[test]
    fn podcasts_and_videos_wait_to_be_asked_for() {
        for mut layout in [start(), Layout { order: vec!["trending".into()], ..Layout::default() }]
        {
            let before = layout.clone();
            for key in [PODCASTS, VIDEOS] {
                assert!(!layout.shows(key), "{key}");
                layout.set_shown(key, true);
                assert!(layout.shows(key), "{key}");
                layout.set_shown(key, false);
            }
            assert_eq!(layout, before);
        }
    }

    #[test]
    fn a_section_shown_for_some_days_goes_by_itself() {
        let d = db();
        let mut layout = start();
        set_shown_for(&mut layout, PODCASTS, true, 7, 1000);
        set_shown_for(&mut layout, "listen_again", false, 3, 1000);
        home_layout::save(&d, &layout);
        let mut layout = home_layout::load(&d);
        assert!(!settle(&mut layout, 1000 + 3 * 86_400 - 1));
        assert!(layout.shows(PODCASTS) && !layout.shows("listen_again"));
        assert!(settle(&mut layout, 1000 + 3 * 86_400));
        assert!(layout.shows(PODCASTS) && layout.shows("listen_again"));
        // The laptop was off for a month.
        assert!(settle(&mut layout, 1000 + 40 * 86_400));
        assert_eq!(layout, start());
    }

    #[test]
    fn a_switch_by_hand_has_no_end() {
        let mut layout = start();
        set_shown_for(&mut layout, VIDEOS, true, 3, 0);
        layout.set_shown(VIDEOS, true);
        assert!(!settle(&mut layout, i64::MAX) && layout.shows(VIDEOS));
        set_shown_for(&mut layout, VIDEOS, true, 3, 0);
        set_shown_for(&mut layout, VIDEOS, true, 30, 0);
        assert!(!settle(&mut layout, 4 * 86_400), "asked for longer since");
    }

    #[test]
    fn an_arrangement_already_made_is_left_alone() {
        let d = db();
        let mine = Layout {
            order: vec!["trending".into(), "@picks".into()],
            hidden: vec!["@hour".into()],
            ..Layout::default()
        };
        home_layout::save(&d, &mine);
        let read = home_layout::load(&d);
        assert_eq!(read, mine);
        assert!(read.shows("trending") && read.shows("Today's hits") && !read.shows("@hour"));
        assert_eq!(placed(read).order, [KEY, "trending", "@picks"]);
        // Nothing ordered, or a place already given: as it is.
        assert!(placed(start()).order.is_empty());
        let given = Layout { order: vec!["trending".into(), KEY.into()], ..Layout::default() };
        assert_eq!(placed(given.clone()), given);
    }
}
