//! The arithmetic of "For you" (`docs/xrnzic/for-you.md`, "Making the mixes"): which songs to ask
//! about, and what to make of the answers. No network, no clock and no database, so every rule is
//! tested on made-up songs.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// Songs asked about each day, and how many of them come from the taste playlists.
pub const SEEDS: usize = 24;
const FROM_TASTE: usize = SEEDS * 2 / 3;
const SEEDS_PER_ARTIST: usize = 2;
/// Fewer songs than this to learn from, and there is no section.
pub const FEWEST: usize = 3;
pub const MIX_SONGS: usize = 40;
const MOST_MIXES: usize = 6;
const PER_ARTIST: usize = 3;
/// One song in this many is one the listener already has.
const KNOWN_EVERY: usize = 4;

/// What the rules need to know of a song.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    /// As they are written, the first one first.
    pub artists: Vec<String>,
}

impl Track {
    fn by(&self) -> String {
        self.artists.first().map(|a| fold(a)).unwrap_or_default()
    }

    /// The same song under another id (a video, a re-release) is still the same song.
    fn song(&self) -> (String, String) {
        (fold(&self.title), self.by())
    }
}

/// As names are compared: YouTube writes one artist "Vũ" here and "Vũ." there. One of nothing but
/// signs ("!!!") keeps them.
fn fold(s: &str) -> String {
    let words = s.trim_matches(|c: char| !c.is_alphanumeric());
    if words.is_empty() { s.trim() } else { words }.to_lowercase()
}

/// A seed and what YouTube plays after it, nearest first, the seed itself left out.
#[derive(Clone, Debug)]
pub struct Radio {
    pub seed: Track,
    pub songs: Vec<Track>,
}

/// A mix by the ids of its songs. Without a name it is Discover.
#[derive(Clone, Debug, PartialEq)]
pub struct Mix {
    pub name: Option<String>,
    pub songs: Vec<String>,
}

/// Splitmix64: the same draw for the same day, on any machine.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, (self.next() % (i as u64 + 1)) as usize);
        }
    }
}

/// The songs to ask about: two thirds from the taste playlists and one third from recent plays,
/// either filling in for the other, `SEEDS_PER_ARTIST` by one artist. None when there is too
/// little to learn from.
pub fn seeds(taste: &[Track], plays: &[Track], draw: u64) -> Vec<Track> {
    let mut dice = Dice(draw);
    let mut seen = HashSet::new();
    let mut deal = |songs: &[Track]| {
        let mut own: Vec<Track> =
            songs.iter().filter(|s| seen.insert(s.id.clone())).cloned().collect();
        dice.shuffle(&mut own);
        own
    };
    let (taste, plays) = (deal(taste), deal(plays));
    if taste.len() + plays.len() < FEWEST {
        return Vec::new();
    }
    let mut out: Vec<Track> = Vec::new();
    let mut per: HashMap<String, usize> = HashMap::new();
    let mut take = |from: &[Track], upto: usize| {
        for song in from {
            if out.len() >= upto {
                break;
            }
            let n = per.entry(song.by()).or_default();
            if *n < SEEDS_PER_ARTIST && !out.contains(song) {
                *n += 1;
                out.push(song.clone());
            }
        }
    };
    take(&taste, FROM_TASTE);
    take(&plays, SEEDS);
    take(&taste, SEEDS);
    out
}

/// What the listener has, which decides what is new to them.
pub struct Own<'a> {
    /// The songs of the taste playlists.
    pub taste: &'a [Track],
    /// Songs played here lately.
    pub plays: &'a [Track],
    /// Ids never to suggest: skipped here twice.
    pub skipped: &'a HashSet<String>,
}

/// Discover, then the mixes, from the answers that came.
pub fn build(radios: &[Radio], own: &Own) -> Vec<Mix> {
    let has: HashSet<&str> = own.taste.iter().map(|s| s.id.as_str()).collect();
    let has_song: HashSet<_> = own.taste.iter().map(Track::song).collect();
    let fresh = |s: &Track| {
        !has.contains(s.id.as_str())
            && !has_song.contains(&s.song())
            && !own.skipped.contains(&s.id)
    };
    let known: HashSet<String> =
        own.taste.iter().chain(own.plays).flat_map(|s| &s.artists).map(|a| fold(a)).collect();

    let mut out = Vec::new();
    let all: Vec<&Radio> = radios.iter().collect();
    let strangers =
        ranked(&all, |s| fresh(s) && !s.artists.iter().any(|a| known.contains(&fold(a))));
    let discover: Vec<String> = capped(&strangers, MIX_SONGS).into_iter().map(|s| s.id).collect();
    if !discover.is_empty() {
        out.push(Mix { name: None, songs: discover });
    }
    for group in groups(radios) {
        let group: Vec<&Radio> = group.into_iter().map(|i| &radios[i]).collect();
        let songs = blend(&familiar(&group, own), &ranked(&group, fresh));
        if !songs.is_empty() {
            out.push(Mix { name: Some(name(&group)), songs });
        }
    }
    out
}

/// The songs of these radios that `keep` lets through, best first: each radio gives a song
/// 1/sqrt(3 + its place).
fn ranked(radios: &[&Radio], keep: impl Fn(&Track) -> bool) -> Vec<Track> {
    let mut score: HashMap<(String, String), (f64, &Track)> = HashMap::new();
    for radio in radios {
        for (place, song) in radio.songs.iter().enumerate().filter(|(_, s)| keep(s)) {
            score.entry(song.song()).or_insert((0., song)).0 += 1. / (3. + place as f64).sqrt();
        }
    }
    let mut list: Vec<(f64, &Track)> = score.into_values().collect();
    // By id between equals, or the order would change from run to run.
    list.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    // One id under two titles is one song.
    let mut ids = HashSet::new();
    list.into_iter().filter(|(_, s)| ids.insert(&s.id)).map(|(_, s)| s.clone()).collect()
}

fn capped(songs: &[Track], most: usize) -> Vec<Track> {
    let mut per: HashMap<String, usize> = HashMap::new();
    let few = |s: &&Track| {
        let n = per.entry(s.by()).or_default();
        *n += 1;
        *n <= PER_ARTIST
    };
    songs.iter().filter(few).take(most).cloned().collect()
}

/// The listener's own songs that go with a group: its seeds, those its radios play, then others by
/// its seeds' artists.
fn familiar(group: &[&Radio], own: &Own) -> Vec<Track> {
    let mine = |s: &Track| !own.skipped.contains(&s.id);
    let ids: HashSet<&str> = own.taste.iter().chain(own.plays).map(|s| s.id.as_str()).collect();
    let artists: HashSet<String> = group.iter().map(|r| r.seed.by()).collect();
    let played = ranked(group, |s| ids.contains(s.id.as_str()));
    let others = own.taste.iter().filter(|s| artists.contains(&s.by())).cloned();
    let mut seen = HashSet::new();
    let songs = group.iter().map(|r| r.seed.clone()).chain(played).chain(others);
    songs.filter(|s| mine(s) && seen.insert(s.song())).collect()
}

/// Up to `MIX_SONGS`, one in `KNOWN_EVERY` from `known` for as long as it lasts, `PER_ARTIST` by
/// one artist across both. It ends with the new songs: a mix of only what the listener has is
/// their own playlist.
fn blend(known: &[Track], new: &[Track]) -> Vec<String> {
    let mut per: HashMap<String, usize> = HashMap::new();
    let (mut seen, mut ids) = (HashSet::new(), HashSet::new());
    let mut next = |from: &mut std::slice::Iter<Track>| {
        from.find(|s| {
            let n = per.entry(s.by()).or_default();
            if *n >= PER_ARTIST || ids.contains(&s.id) || !seen.insert(s.song()) {
                return false;
            }
            ids.insert(s.id.clone());
            *n += 1;
            true
        })
        .map(|s| s.id.clone())
    };
    let (mut known, mut new) = (known.iter(), new.iter());
    let mut out = Vec::new();
    while out.len() < MIX_SONGS {
        let own = if out.len() % KNOWN_EVERY == 0 { next(&mut known) } else { None };
        let Some(id) = own.or_else(|| next(&mut new)) else { break };
        out.push(id);
    }
    // Nothing new came of it at all.
    if out.len() < 2 {
        out.clear();
    }
    out
}

/// How many songs and how many artists two radios share.
fn shared(a: &Radio, b: &Radio) -> (usize, usize) {
    let songs = |r: &Radio| r.songs.iter().map(Track::song).collect::<HashSet<_>>();
    let artists = |r: &Radio| r.songs.iter().map(Track::by).collect::<HashSet<_>>();
    (songs(a).intersection(&songs(b)).count(), artists(a).intersection(&artists(b)).count())
}

/// The radios in groups that go together, by place: biggest first, at most `MOST_MIXES`, the seeds
/// that go with none in the last one.
fn groups(radios: &[Radio]) -> Vec<Vec<usize>> {
    let mut left: Vec<usize> = (0..radios.len()).collect();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    while !left.is_empty() {
        let mut group = vec![left.remove(0)];
        let mut at = 0;
        while at < group.len() {
            let from = group[at];
            let (with, rest) = left.iter().partition(|&&i| {
                let (songs, artists) = shared(&radios[from], &radios[i]);
                songs >= 3 || artists >= 2
            });
            group.extend::<Vec<usize>>(with);
            left = rest;
            at += 1;
        }
        groups.push(group);
    }
    let (mut together, alone): (Vec<_>, Vec<_>) = groups.into_iter().partition(|g| g.len() > 1);
    together.sort_by_key(|g| Reverse(g.len()));
    together.truncate(MOST_MIXES);
    let alone = alone.into_iter().flatten();
    match together.last_mut() {
        Some(last) => last.extend(alone),
        None => together.extend(Some(alone.collect::<Vec<_>>()).filter(|g| !g.is_empty())),
    }
    together
}

/// "Ngọt & Vũ": the two seed artists whose radios have most in common with the rest of the group.
fn name(group: &[&Radio]) -> String {
    let mut strength: Vec<(String, &str, usize)> = Vec::new();
    for (i, radio) in group.iter().enumerate() {
        let Some(artist) = radio.seed.artists.first() else { continue };
        let ties = group.iter().enumerate().filter(|(j, _)| *j != i);
        let ties: usize = ties.map(|(_, other)| shared(radio, other).0).sum();
        match strength.iter_mut().find(|(key, ..)| *key == fold(artist)) {
            Some(known) => known.2 += ties,
            None => strength.push((fold(artist), artist.trim(), ties)),
        }
    }
    strength.sort_by_key(|(_, _, n)| Reverse(*n));
    strength.iter().take(2).map(|(_, a, _)| *a).collect::<Vec<_>>().join(" & ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, by: &str) -> Track {
        Track { id: id.into(), title: format!("Song {id}"), artists: vec![by.into()] }
    }

    /// `n` songs, each by an artist of its own.
    fn songs(prefix: &str, n: usize) -> Vec<Track> {
        (0..n).map(|i| song(&format!("{prefix}{i}"), &format!("Artist {prefix}{i}"))).collect()
    }

    fn radio(seed: Track, songs: Vec<Track>) -> Radio {
        Radio { seed, songs }
    }

    fn count(picked: &[Track], prefix: &str) -> usize {
        picked.iter().filter(|s| s.id.starts_with(prefix)).count()
    }

    fn plain<'a>(taste: &'a [Track], skipped: &'a HashSet<String>) -> Own<'a> {
        Own { taste, plays: &[], skipped }
    }

    #[test]
    fn seeds_are_two_thirds_taste_and_one_third_plays() {
        let picked = seeds(&songs("t", 100), &songs("p", 100), 7);
        assert_eq!((count(&picked, "t"), count(&picked, "p")), (16, 8));
    }

    #[test]
    fn a_short_side_is_filled_from_the_other() {
        let picked = seeds(&songs("t", 100), &songs("p", 3), 7);
        assert_eq!((count(&picked, "t"), count(&picked, "p")), (21, 3));
        let picked = seeds(&songs("t", 4), &songs("p", 100), 7);
        assert_eq!((count(&picked, "t"), count(&picked, "p")), (4, 20));
    }

    #[test]
    fn one_artist_gives_two_seeds_at_most() {
        let mut taste: Vec<Track> = (0..50).map(|i| song(&format!("x{i}"), "Same")).collect();
        taste.extend(songs("t", 5));
        let picked = seeds(&taste, &[song("p", "same ")], 1);
        assert_eq!((count(&picked, "x"), count(&picked, "t"), count(&picked, "p")), (2, 5, 0));
    }

    #[test]
    fn the_day_decides_the_draw() {
        let taste = songs("t", 200);
        assert_eq!(seeds(&taste, &[], 20_000), seeds(&taste, &[], 20_000));
        assert_ne!(seeds(&taste, &[], 20_000), seeds(&taste, &[], 20_001));
    }

    #[test]
    fn two_songs_are_too_few_and_a_song_in_both_counts_once() {
        assert!(seeds(&songs("t", 2), &[], 1).is_empty());
        assert!(seeds(&songs("t", 2), &songs("t", 2), 1).is_empty());
        assert_eq!(seeds(&songs("t", 2), &songs("p", 1), 1).len(), 3);
    }

    #[test]
    fn a_song_two_radios_play_beats_the_first_of_one() {
        let both = song("both", "B");
        let a = radio(song("s1", "S1"), vec![song("a", "A"), both.clone()]);
        let b = radio(song("s2", "S2"), vec![song("c", "C"), both]);
        let list = ranked(&[&a, &b], |_| true);
        assert_eq!(list[0].id, "both");
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn what_the_listener_has_or_skipped_is_not_suggested() {
        let taste = [song("s", "S"), song("had", "H")];
        let other = Track { id: "video".into(), ..taste[1].clone() };
        let skipped = HashSet::from(["no".to_owned()]);
        let r = radio(taste[0].clone(), vec![other, song("no", "N"), song("new", "W")]);
        let mixes = build(&[r], &plain(&taste, &skipped));
        assert_eq!(mixes[0], Mix { name: None, songs: vec!["new".into()] });
        assert_eq!(mixes[1].songs, ["s", "new"]);
    }

    #[test]
    fn discover_has_no_artist_the_listener_has() {
        let taste = [song("s", "Known")];
        let mut guest = song("g", "New");
        guest.artists.push("known".into());
        let r = radio(taste[0].clone(), vec![song("k", "Known"), guest, song("n", "New")]);
        let mixes = build(&[r], &plain(&taste, &HashSet::new()));
        assert_eq!(mixes[0].songs, ["n"]);
    }

    #[test]
    fn a_mix_is_one_quarter_known_and_three_by_one_artist() {
        let taste = songs("t", 20);
        let mut heard = vec![taste[1..].to_vec(), songs("n", 60)].concat();
        heard.extend((0..9).map(|i| song(&format!("z{i}"), "Loud")));
        let mixes = build(&[radio(taste[0].clone(), heard)], &plain(&taste, &HashSet::new()));
        let mix = &mixes[1].songs;
        assert_eq!(mix.len(), MIX_SONGS);
        let known: Vec<usize> = (0..40).filter(|&i| mix[i].starts_with('t')).collect();
        assert_eq!(known, (0..40).step_by(4).collect::<Vec<_>>());
        let loud: Vec<Track> = (0..9).map(|i| song(&format!("z{i}"), "Loud")).collect();
        assert_eq!(capped(&loud, 40).len(), 3);
    }

    #[test]
    fn a_song_written_two_ways_is_in_a_mix_once() {
        // Played here lately but in no taste playlist, so another radio's row of it is new too.
        let (seed, played) = (song("s", "Vũ"), song("p", "Chillies"));
        let row = Track { title: "Song p (Live)".into(), ..song("p", "Chillies & Guest") };
        let near = songs("n", 4);
        let one = radio(seed.clone(), vec![vec![row], near.clone()].concat());
        let two = radio(played.clone(), near);
        let (taste, plays, skipped) = ([seed], [played], HashSet::new());
        let mixes = build(&[one, two], &Own { taste: &taste, plays: &plays, skipped: &skipped });
        let mix = &mixes.last().unwrap().songs;
        assert_eq!(mix.iter().filter(|id| *id == "p").count(), 1, "{mix:?}");
    }

    #[test]
    fn a_name_is_the_same_with_a_full_stop() {
        assert_eq!(fold("Vũ."), fold(" vũ"));
        assert_ne!(fold("!!!"), fold("???"));
        let taste = [song("s", "Vũ")];
        let r = radio(taste[0].clone(), vec![song("a", "Vũ."), song("n", "New")]);
        let mixes = build(&[r], &plain(&taste, &HashSet::new()));
        assert_eq!(mixes[0].songs, ["n"]);
    }

    #[test]
    fn radios_group_by_three_songs_or_two_artists() {
        let pop = songs("p", 5);
        let one = radio(song("1", "One"), pop.clone());
        let two = radio(song("2", "Two"), pop[..3].to_vec());
        // Other songs, two of the same artists.
        let three =
            radio(song("3", "Three"), vec![song("o1", "Artist p3"), song("o2", "Artist p4")]);
        let rock = songs("r", 4);
        let four = radio(song("4", "Four"), rock.clone());
        let five = radio(song("5", "Five"), rock);
        // One artist in common is not enough.
        let alone = radio(song("6", "Six"), vec![song("o3", "Artist p0"), song("q", "Q")]);
        assert_eq!(groups(&[four, alone, one, two, five, three]), [vec![2, 3, 5], vec![0, 4, 1]]);
    }

    #[test]
    fn seeds_that_share_nothing_make_one_mix() {
        let lone: Vec<Radio> = (0..4)
            .map(|i| radio(song(&format!("s{i}"), "S"), songs(&format!("m{i}-"), 5)))
            .collect();
        assert_eq!(groups(&lone), [vec![0, 1, 2, 3]]);
        assert!(groups(&[]).is_empty());
    }

    #[test]
    fn six_mixes_at_most() {
        let radios: Vec<Radio> = (0..16)
            .map(|i| radio(song(&format!("s{i}"), "S"), songs(&format!("g{}-", i / 2), 4)))
            .collect();
        assert_eq!(groups(&radios).len(), 6);
    }

    #[test]
    fn a_mix_is_named_by_its_two_strongest_seeds() {
        let shared = songs("p", 6);
        let weak = radio(song("1", "Weak"), shared[..3].to_vec());
        let a = radio(song("2", "Ngọt"), shared.clone());
        let b = radio(song("3", "Vũ"), shared.clone());
        assert_eq!(name(&[&weak, &a, &b]), "Ngọt & Vũ");
        assert_eq!(name(&[&a]), "Ngọt");
    }
}
