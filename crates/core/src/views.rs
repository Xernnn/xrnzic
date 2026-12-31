//! How often things were played, for the lists that come without it: asked for as a row is drawn,
//! many in one request, and kept a week. `docs/xrnzic/views.md` has the rules, which the phone app
//! follows too.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use innertube::views::{Line, Listed, Plays};
use innertube::SongItem;
use serde::{Deserialize, Serialize};

use crate::db::now_secs;
use crate::rt;
use crate::state::AppState;

/// Told to the window when counts came in.
pub const LEARNT: &str = "xrnzic-views";

const FRESH_SECS: i64 = 7 * 86_400;
/// Something without a count is asked about again the next day.
const NONE_SECS: i64 = 86_400;
const KEPT: usize = 5_000;
/// About two screens of rows. What was scrolled past before its turn is not asked for.
const WAITING: usize = 40;
/// A screen is drawn row by row: this is waited for, so that it is asked about in one go.
const GATHER: Duration = Duration::from_millis(150);
/// How far an episode is looked for in its podcast: its newest, then five hundred of its list.
const PAGES: usize = 6;
/// One video that is gone spoils a request for many, which is then halved. This often at most.
const HALVINGS: usize = 12;
/// How long nothing is asked after YouTube could not be reached, or said it was too much.
const REST_SECS: i64 = 60;
const LONG_REST_SECS: i64 = 15 * 60;

/// "42M", and whether those are plays, a song's on its album, or a video's views.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Count {
    pub figure: String,
    pub plays: bool,
}

/// When a count was learnt, and the count. `None`: YouTube has none.
type Known = HashMap<String, (i64, Option<Count>)>;

#[derive(Serialize, Deserialize)]
struct Kept {
    /// "1.8B" is 「18億」 in another language.
    lang: String,
    counts: Known,
}

#[derive(Clone, Debug, PartialEq)]
struct Ask {
    id: String,
    title: String,
    /// The page that has its count: a song's album, an episode's podcast.
    page: Option<String>,
    /// The queue was asked about it already.
    lined: bool,
}

/// One request.
#[derive(Debug, PartialEq)]
enum Job {
    /// What a queue of these says: a video's views, or the page to look on.
    Lines(Vec<Ask>),
    /// A page, or what comes after what is known of it.
    Page(String, Option<String>),
}

#[derive(Default)]
struct Board {
    /// `None` until the file is read.
    known: Option<Known>,
    waiting: VecDeque<Ask>,
    asked: HashSet<String>,
    /// The pages read for what waits, and how many parts of each.
    pages: HashMap<String, (Listed, usize)>,
    working: bool,
    rest_until: i64,
    telling: bool,
}

static BOARD: Mutex<Option<Board>> = Mutex::new(None);

fn board<T>(f: impl FnOnce(&mut Board) -> T) -> T {
    let mut b = BOARD.lock().unwrap_or_else(|e| e.into_inner());
    f(b.get_or_insert_with(Board::default))
}

/// Whether YouTube could have a count for it: not a file of one's own.
pub fn countable(song: &SongItem) -> bool {
    !song.video_id.is_empty() && !song.is_upload && !crate::local::is_local_song(&song.video_id)
}

/// The count to show beside `song`, if it is known. If it isn't, or is old, it is asked for, and
/// [`LEARNT`] follows. Cheap: every row drawn calls it.
pub fn of(st: &Arc<AppState>, song: &SongItem) -> Option<Count> {
    if let Some(count) = sent(song) {
        return Some(count);
    }
    if !countable(song) {
        return None;
    }
    let (count, start) = board(|b| {
        if b.known.is_none() {
            b.known = Some(read(file(st), &lang(st)));
        }
        let now = now_secs();
        let (count, fresh) = b.look(&song.video_id, now);
        if fresh || now < b.rest_until || !b.want(song) {
            return (count, false);
        }
        (count, !std::mem::replace(&mut b.working, true))
    });
    if start {
        let st = st.clone();
        rt::spawn(async move { work(st).await });
    }
    count
}

/// The app speaks another language from now on.
pub fn language_changed() {
    board(Board::forget);
}

/// The count YouTube sent with `song`: an album has its videos' plays too, only an episode has views.
fn sent(song: &SongItem) -> Option<Count> {
    let figure = song.play_count.clone()?;
    Some(Count { figure, plays: !song.is_episode })
}

fn is_page(id: &str) -> bool {
    id.starts_with("MPRE") || is_podcast(id)
}

fn is_podcast(id: &str) -> bool {
    id.starts_with("MPSP")
}

impl Board {
    /// The count for `id`, and whether it needs no asking.
    fn look(&self, id: &str, now: i64) -> (Option<Count>, bool) {
        let Some((at, count)) = self.known.as_ref().and_then(|k| k.get(id)) else {
            return (None, false);
        };
        let keep = if count.is_none() { NONE_SECS } else { FRESH_SECS };
        (count.clone(), (0..keep).contains(&(now - at)))
    }

    /// Another language: the counts are written another way there, and are read or asked for again.
    fn forget(&mut self) {
        let (working, telling, rest_until) = (self.working, self.telling, self.rest_until);
        *self = Board { working, telling, rest_until, ..Default::default() };
    }

    /// Puts `song` in line. False when it already is.
    fn want(&mut self, song: &SongItem) -> bool {
        if !self.asked.insert(song.video_id.clone()) {
            return false;
        }
        self.waiting.push_back(Ask {
            id: song.video_id.clone(),
            title: song.title.clone(),
            page: song.album_id.clone().filter(|id| is_page(id) && !song.is_video),
            lined: false,
        });
        if self.waiting.len() > WAITING {
            if let Some(late) = self.waiting.pop_front() {
                self.asked.remove(&late.id);
            }
        }
        true
    }

    /// What to ask next. What the pages at hand can answer is learnt on the way.
    fn next(&mut self, now: i64) -> Option<Job> {
        loop {
            let (paged, loose): (Vec<_>, Vec<_>) =
                self.waiting.drain(..).partition(|a| a.page.is_some());
            self.waiting = paged.into();
            if !loose.is_empty() {
                return Some(Job::Lines(loose));
            }
            let page = self.waiting.front()?.page.clone()?;
            let Some((listed, _)) = self.pages.get(&page) else {
                return Some(Job::Page(page, None));
            };
            let more = listed.more.clone();
            self.settle(&page, now);
            if self.waiting.iter().any(|a| a.page.as_ref() == Some(&page)) {
                return Some(Job::Page(page, more));
            }
        }
    }

    /// Looks for all that waits for `page` on it. What isn't there keeps waiting while the page has
    /// more, and is then asked about by itself, once.
    fn settle(&mut self, page: &str, now: i64) {
        let Some((listed, _)) = self.pages.get(page).cloned() else { return };
        // Only a song has other versions of itself.
        let name = |ask: &Ask| if is_podcast(page) { String::new() } else { ask.title.clone() };
        for mut ask in std::mem::take(&mut self.waiting) {
            if ask.page.as_deref() != Some(page) {
                self.waiting.push_back(ask);
            } else if let Some(figure) = found(&listed.plays, &ask.id, &name(&ask)) {
                self.learn(&ask.id, Some(Count { figure, plays: !is_podcast(page) }), now);
            } else if listed.more.is_some() {
                self.waiting.push_back(ask);
            } else if ask.lined {
                self.learn(&ask.id, None, now);
            } else {
                ask.page = None;
                self.waiting.push_back(ask);
            }
        }
    }

    /// The queue's answer about `asks`.
    fn lined(&mut self, asks: Vec<Ask>, lines: &[Line], now: i64) {
        for ask in asks {
            let line = lines.iter().find(|l| l.video_id == ask.id);
            match line.map(|l| (l.count.clone(), l.page.clone())) {
                Some((Some(figure), _)) => {
                    self.learn(&ask.id, Some(Count { figure, plays: false }), now)
                }
                Some((None, Some(page))) => {
                    self.waiting.push_back(Ask { page: Some(page), lined: true, ..ask })
                }
                _ => self.learn(&ask.id, None, now),
            }
        }
    }

    /// A page's answer. All that is on it is known now, not only what was asked for.
    fn paged(&mut self, page: String, got: Listed, now: i64) {
        for p in &got.plays {
            let count = Count { figure: p.count.clone(), plays: !is_podcast(&page) };
            self.known.get_or_insert_default().insert(p.video_id.clone(), (now, Some(count)));
        }
        let (listed, parts) = self.pages.entry(page).or_default();
        *parts += 1;
        listed.more = got.more.filter(|_| (*parts == 1 || !got.plays.is_empty()) && *parts < PAGES);
        listed.plays.extend(got.plays);
    }

    fn learn(&mut self, id: &str, count: Option<Count>, now: i64) {
        self.asked.remove(id);
        self.known.get_or_insert_default().insert(id.to_owned(), (now, count));
    }

    /// Nothing more for `secs`: what waits is asked for when it is next drawn after that.
    fn rest(&mut self, secs: i64, now: i64) {
        self.rest_until = now + secs;
        self.waiting.clear();
        self.asked.clear();
    }
}

/// The same track, or the one of its name, since a playlist can hold another version of it.
fn found(plays: &[Plays], id: &str, title: &str) -> Option<String> {
    let title = title.trim().to_lowercase();
    let same = |a: &str| !title.is_empty() && a.trim().to_lowercase() == title;
    let by_id = plays.iter().find(|p| p.video_id == id);
    by_id.or_else(|| plays.iter().find(|p| same(&p.title))).map(|p| p.count.clone())
}

/// Asks for all that waits, one request at a time.
async fn work(st: Arc<AppState>) {
    loop {
        tokio::time::sleep(GATHER).await;
        let job = board(|b| {
            let job = b.next(now_secs());
            if job.is_none() {
                b.working = false;
                b.pages.clear();
            }
            job
        });
        // What the last page answered was learnt just now.
        tell(&st);
        let Some(job) = job else { return save(&st) };
        if let Err(e) = ask(&st, job).await {
            tracing::debug!("no view counts: {e}");
            let secs = match status(&e) {
                Some(403 | 429) => LONG_REST_SECS,
                _ => REST_SECS,
            };
            board(|b| b.rest(secs, now_secs()));
        }
    }
}

async fn ask(st: &AppState, job: Job) -> Result<(), innertube::Error> {
    let (Some(music), Some(web)) = (st.clients.get("WEB_REMIX"), st.clients.get("WEB")) else {
        return Ok(());
    };
    match job {
        Job::Lines(asks) => {
            let mut lines = Vec::new();
            let mut groups = vec![asks.iter().map(|a| a.id.clone()).collect::<Vec<_>>()];
            let mut halvings = 0;
            while let Some(mut ids) = groups.pop() {
                match there(st.it.queue_lines(music, &ids).await)? {
                    Some(some) => lines.extend(some),
                    None if ids.len() > 1 && halvings < HALVINGS => {
                        halvings += 1;
                        groups.push(ids.split_off(ids.len() / 2));
                        groups.push(ids);
                    }
                    None => {}
                }
            }
            board(|b| b.lined(asks, &lines, now_secs()));
        }
        Job::Page(page, more) => {
            let got = if is_podcast(&page) {
                there(st.it.podcast_views(web, &page, more.as_deref()).await)?
            } else {
                let plays = there(st.it.album_plays(music, &page).await)?;
                plays.map(|plays| Listed { plays, more: None })
            };
            board(|b| b.paged(page, got.unwrap_or_default(), now_secs()));
        }
    }
    Ok(())
}

fn status(e: &innertube::Error) -> Option<u16> {
    match e {
        innertube::Error::Http(e) => e.status().map(|s| s.as_u16()),
        _ => None,
    }
}

/// `None` for what is gone: that is an answer, not a failure.
fn there<T>(got: Result<T, innertube::Error>) -> Result<Option<T>, innertube::Error> {
    got.map(Some).or_else(|e| match status(&e) {
        Some(400 | 404) => Ok(None),
        _ => Err(e),
    })
}

/// Tells the window, once for all that comes in within a moment: it draws everything again.
fn tell(st: &Arc<AppState>) {
    if board(|b| std::mem::replace(&mut b.telling, true)) {
        return;
    }
    let st = st.clone();
    rt::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        board(|b| b.telling = false);
        let _ = st.app.emit(LEARNT, ());
    });
}

fn lang(st: &AppState) -> String {
    st.db.get_setting("locale").unwrap_or_default()
}

fn file(st: &AppState) -> PathBuf {
    st.cache_dir.with_file_name("views.json")
}

fn read(path: PathBuf, lang: &str) -> Known {
    let kept = std::fs::read(path).ok().and_then(|f| serde_json::from_slice::<Kept>(&f).ok());
    kept.filter(|k| k.lang == lang).map(|k| k.counts).unwrap_or_default()
}

fn save(st: &AppState) {
    let counts = board(|b| newest(b.known.clone().unwrap_or_default()));
    let (path, kept) = (file(st), Kept { lang: lang(st), counts });
    let Ok(json) = serde_json::to_vec(&kept) else { return };
    let part = path.with_extension("part");
    if let Err(e) = std::fs::write(&part, json).and_then(|()| std::fs::rename(&part, &path)) {
        tracing::debug!("view counts not kept: {e}");
    }
}

/// The [`KEPT`] learnt last.
fn newest(counts: Known) -> Known {
    if counts.len() <= KEPT {
        return counts;
    }
    let mut all: Vec<_> = counts.into_iter().collect();
    all.sort_by_key(|(_, (at, _))| std::cmp::Reverse(*at));
    all.truncate(KEPT);
    all.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> SongItem {
        SongItem { video_id: id.into(), album_id: Some("MPREa".into()), ..Default::default() }
    }

    fn video(id: &str) -> SongItem {
        SongItem { video_id: id.into(), is_video: true, ..Default::default() }
    }

    fn track(id: &str, title: &str, count: &str) -> Plays {
        Plays { video_id: id.into(), title: title.into(), count: count.into() }
    }

    fn line(id: &str, count: Option<&str>, page: Option<&str>) -> Line {
        Line { video_id: id.into(), count: count.map(Into::into), page: page.map(Into::into) }
    }

    fn views(figure: &str) -> Option<Count> {
        Some(Count { figure: figure.into(), plays: false })
    }

    fn plays(figure: &str) -> Option<Count> {
        Some(Count { figure: figure.into(), plays: true })
    }

    fn page(id: &str) -> Option<Job> {
        Some(Job::Page(id.into(), None))
    }

    /// The ids the next request is about, which has to be one about loose ones.
    fn loose(b: &mut Board) -> Vec<Ask> {
        match b.next(0) {
            Some(Job::Lines(asks)) => asks,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_song_is_found_on_its_album_as_the_phone_finds_it() {
        let sample = include_str!("../../../docs/xrnzic/views-sample.json");
        let sample: serde_json::Value = serde_json::from_str(sample).unwrap();
        let plays = innertube::views::parse_plays(&sample["album"]["answer"]);
        for case in sample["found"].as_array().unwrap() {
            let (id, title) = (case["id"].as_str().unwrap(), case["title"].as_str().unwrap());
            assert_eq!(found(&plays, id, title).as_deref(), case["count"].as_str(), "{case}");
        }
    }

    #[test]
    fn what_a_row_came_with_is_named_for_what_it_counts() {
        let row = |s: SongItem| sent(&SongItem { play_count: Some("42M".into()), ..s });
        assert_eq!(row(song("a")), plays("42M"));
        assert_eq!(row(video("a")), plays("42M"), "a video on an album");
        assert_eq!(row(SongItem { is_episode: true, ..song("a") }), views("42M"));
        assert_eq!(sent(&song("a")), None);
    }

    #[test]
    fn a_screen_of_videos_is_one_request() {
        let mut b = Board::default();
        for i in 0..20 {
            b.want(&video(&format!("video{i}")));
        }
        let asks = loose(&mut b);
        assert_eq!(asks.len(), 20);
        let lines: Vec<_> = asks.iter().map(|a| line(&a.id, Some("1.8B"), None)).collect();
        b.lined(asks, &lines, 0);
        assert_eq!(b.look("video19", 0), (views("1.8B"), true));
        assert_eq!(b.next(0), None);
    }

    #[test]
    fn an_album_is_asked_once_for_all_its_songs() {
        let mut b = Board::default();
        b.want(&song("a"));
        b.want(&SongItem { title: "Harbour Lights".into(), ..song("other version") });
        assert_eq!(b.next(0), page("MPREa"));
        let tracks =
            [track("a", "A", "42M"), track("b", "B", "3K"), track("c", "harbour lights", "9M")];
        b.paged("MPREa".into(), Listed { plays: tracks.into(), more: None }, 0);
        assert_eq!(b.next(0), None);
        assert_eq!(b.look("a", 0), (plays("42M"), true));
        assert_eq!(b.look("other version", 0), (plays("9M"), true));
        // Nobody asked for this one, and it needs no asking now.
        assert_eq!(b.look("b", 0), (plays("3K"), true));
    }

    #[test]
    fn what_comes_without_a_page_is_told_it_by_the_queue() {
        let mut b = Board::default();
        b.want(&SongItem { video_id: "song".into(), ..Default::default() });
        b.want(&SongItem { video_id: "gone".into(), ..Default::default() });
        let asks = loose(&mut b);
        b.lined(asks, &[line("song", None, Some("MPREa"))], 0);
        assert_eq!(b.look("gone", 0), (None, true));
        assert_eq!(b.next(0), page("MPREa"));
        b.paged("MPREa".into(), Listed { plays: vec![track("song", "", "7K")], more: None }, 0);
        assert_eq!(b.next(0), None);
        assert_eq!(b.look("song", 0), (plays("7K"), true));
    }

    #[test]
    fn a_song_its_album_has_no_count_for_is_asked_about_by_itself_once() {
        let mut b = Board::default();
        b.want(&song("a"));
        b.want(&song("b"));
        assert_eq!(b.next(0), page("MPREa"));
        b.paged("MPREa".into(), Listed::default(), 0);
        let asks = loose(&mut b);
        // One turns out to be a video. The other is on that album and nowhere else.
        b.lined(asks, &[line("a", Some("5K"), None), line("b", None, Some("MPREa"))], 0);
        assert_eq!(b.next(0), None);
        assert_eq!(b.look("a", 0), (views("5K"), true));
        assert_eq!(b.look("b", 0), (None, true));
    }

    #[test]
    fn an_episode_is_looked_for_further_down_its_podcast() {
        let mut b = Board::default();
        // By its id alone: many can be called "Live".
        let episode = |id: &str| SongItem { title: "Live".into(), is_episode: true, ..video(id) };
        b.want(&episode("old"));
        let asks = loose(&mut b);
        b.lined(asks, &[line("old", None, Some("MPSPa"))], 0);
        assert_eq!(b.next(0), page("MPSPa"));
        let part =
            |id: &str| Listed { plays: vec![track(id, "Live", "6.8M")], more: Some("on".into()) };
        b.paged("MPSPa".into(), part("new"), 0);
        assert_eq!(b.next(0), Some(Job::Page("MPSPa".into(), Some("on".into()))));
        b.paged("MPSPa".into(), part("old"), 0);
        assert_eq!(b.next(0), None);
        assert_eq!(b.look("old", 0), (views("6.8M"), true));

        // A podcast without a feed has its list all the same.
        b.want(&episode("early"));
        let asks = loose(&mut b);
        b.lined(asks, &[line("early", None, Some("MPSPc"))], 0);
        assert_eq!(b.next(0), page("MPSPc"));
        b.paged("MPSPc".into(), Listed { plays: Vec::new(), more: Some("VLc".into()) }, 0);
        assert_eq!(b.next(0), Some(Job::Page("MPSPc".into(), Some("VLc".into()))));
        b.paged("MPSPc".into(), Listed::default(), 0);
        assert_eq!((b.next(0), b.look("early", 0)), (None, (None, true)));

        // Not for ever.
        b.want(&episode("older"));
        let asks = loose(&mut b);
        b.lined(asks, &[line("older", None, Some("MPSPb"))], 0);
        let mut parts = 0;
        while let Some(Job::Page(..)) = b.next(0) {
            b.paged("MPSPb".into(), part(&format!("new{parts}")), 0);
            parts += 1;
        }
        assert_eq!((parts, b.look("older", 0)), (PAGES, (None, true)));
    }

    #[test]
    fn only_what_is_still_on_screen_is_asked_for() {
        let mut b = Board::default();
        for i in 0..WAITING + 5 {
            assert!(b.want(&song(&format!("song{i}"))));
        }
        assert_eq!(b.waiting.len(), WAITING);
        assert_eq!(b.waiting[0].id, "song5");
        // One in line is not put there twice; one that was dropped can be asked for again.
        assert!(!b.want(&song("song9")));
        assert!(b.want(&song("song0")));
    }

    #[test]
    fn a_video_is_not_looked_up_on_an_album() {
        let mut b = Board::default();
        b.want(&SongItem { is_video: true, ..song("video") });
        assert_eq!(b.waiting[0].page, None);
    }

    #[test]
    fn an_old_count_shows_while_a_new_one_is_asked_for() {
        let mut b = Board::default();
        b.want(&song("a"));
        b.learn("a", plays("42M"), 1_000);
        assert_eq!(b.look("a", 1_000 + FRESH_SECS - 1), (plays("42M"), true));
        assert_eq!(b.look("a", 1_000 + FRESH_SECS), (plays("42M"), false));
        assert!(b.want(&song("a")));
        // YouTube had none: that is known too, for a day.
        b.learn("b", None, 1_000);
        assert_eq!(b.look("b", 1_001), (None, true));
        assert_eq!(b.look("b", 1_000 + NONE_SECS), (None, false));
        assert_eq!(b.look("c", 1_000), (None, false));
    }

    #[test]
    fn a_refusal_empties_the_line() {
        let mut b = Board::default();
        b.want(&song("a"));
        b.rest(60, 1_000);
        assert!(b.waiting.is_empty() && b.rest_until == 1_060);
        assert!(b.want(&song("a")), "it is asked for once the rest is over");
    }

    #[test]
    fn a_file_of_ones_own_has_no_count() {
        assert!(countable(&song("dQw4w9WgXcQ")));
        assert!(!countable(&song("")));
        assert!(!countable(&SongItem { is_upload: true, ..song("dQw4w9WgXcQ") }));
    }

    /// They were shown on, and written down as the new language's, for a week.
    #[test]
    fn another_language_starts_over() {
        let mut b = Board { working: true, ..Default::default() };
        b.learn("a", views("1.8B"), 0);
        b.want(&song("b"));
        b.forget();
        assert_eq!(b.look("a", 0), (None, false));
        assert!(b.known.is_none(), "the file is read again");
        assert!(b.want(&song("b")) && b.working);
    }

    #[test]
    fn the_file_is_dropped_with_its_language() {
        let path = std::env::temp_dir().join(format!("xrnzic-views-{}.json", std::process::id()));
        let counts = Known::from([("a".to_owned(), (5, views("1.8B")))]);
        let kept = Kept { lang: "en".into(), counts: counts.clone() };
        std::fs::write(&path, serde_json::to_vec(&kept).unwrap()).unwrap();
        assert_eq!(read(path.clone(), "en"), counts);
        assert!(read(path.clone(), "ja").is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn the_newest_are_kept() {
        let all: Known = (0..KEPT as i64 + 10).map(|i| (i.to_string(), (i, views("1")))).collect();
        let kept = newest(all);
        assert_eq!(kept.len(), KEPT);
        assert!(!kept.contains_key("9") && kept.contains_key("10"));
    }
}
