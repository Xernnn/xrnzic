//! How often a song, a video or an episode was played, for the lists YouTube Music sends without it
//! (`docs/xrnzic/views.md`). Every question is about many at once, and asked without the account.

use serde::Serialize;
use serde_json::Value;

use crate::clients::YouTubeClient;
use crate::models::browse::parse_album;
use crate::models::context::Context;
use crate::transport::{Error, InnerTube};

/// A track and its count: on an album its plays, as YouTube Music counts them, every version of a
/// song together; in a podcast's list an episode's views.
#[derive(Clone, Debug, PartialEq)]
pub struct Plays {
    pub video_id: String,
    pub title: String,
    pub count: String,
}

/// What a queue says about one of its rows.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub video_id: String,
    /// A video's views.
    pub count: Option<String>,
    /// The page that has the count: a song's album (`MPRE…`) or an episode's podcast (`MPSP…`).
    pub page: Option<String>,
}

/// A podcast's newest episodes, or a hundred of its list, and what to ask for what follows with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listed {
    pub plays: Vec<Plays>,
    pub more: Option<String>,
}

/// A podcast's fifteen newest episodes, a quarter of the size of its list.
const FEED: &str = "https://www.youtube.com/feeds/videos.xml";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Body<'a> {
    context: Context,
    #[serde(skip_serializing_if = "Option::is_none")]
    video_ids: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    browse_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    continuation: Option<&'a str>,
}

impl InnerTube {
    /// The rows a queue of `ids` has (1 KB for each). `client` is YouTube Music's. The whole of it is
    /// refused (404) when one of them is gone.
    pub async fn queue_lines(
        &self,
        client: &YouTubeClient,
        ids: &[String],
    ) -> Result<Vec<Line>, Error> {
        let body = Body { video_ids: Some(ids), ..self.in_english(client) };
        Ok(parse_lines(&self.post_no_heal("music/get_queue", client, &body, false).await?))
    }

    /// The plays of every track on the album `browse_id` (8 KB). `client` is YouTube Music's.
    pub async fn album_plays(
        &self,
        client: &YouTubeClient,
        browse_id: &str,
    ) -> Result<Vec<Plays>, Error> {
        let context = self.context_anonymous(client);
        let body =
            Body { context, video_ids: None, browse_id: Some(browse_id), continuation: None };
        Ok(parse_plays(&self.post_no_heal("browse", client, &body, false).await?))
    }

    /// The views of a podcast's episodes: of its newest (12 KB), then with `more` of all of them, a
    /// hundred at a time (50 KB). `client` is the WEB client.
    pub async fn podcast_views(
        &self,
        client: &YouTubeClient,
        podcast: &str,
        more: Option<&str>,
    ) -> Result<Listed, Error> {
        let playlist = podcast.trim_start_matches("MPSP");
        let Some(more) = more else {
            let feed = self.http.get(FEED).query(&[("playlist_id", playlist)]);
            let feed = feed.header("user-agent", &client.user_agent).send().await?;
            // A podcast can be without one, and has its list all the same.
            let plays = match feed.status().as_u16() {
                200 | 403 | 429 => parse_feed(&feed.error_for_status()?.text().await?),
                _ => Vec::new(),
            };
            return Ok(Listed { plays, more: Some(format!("VL{playlist}")) });
        };
        let body = match more.starts_with("VL") {
            true => Body { browse_id: Some(more), ..self.in_english(client) },
            false => Body { continuation: Some(more), ..self.in_english(client) },
        };
        Ok(parse_listed(&self.post_no_heal("browse", client, &body, false).await?))
    }

    /// The word a count stands with is only known in English.
    fn in_english(&self, client: &YouTubeClient) -> Body<'static> {
        let mut context = self.context_anonymous(client);
        context.client.hl = "en".into();
        Body { context, video_ids: None, browse_id: None, continuation: None }
    }
}

/// "1.6M views" of an episode's row ("1.6M views • Dec 20"), in whatever language. The day alone, or with
/// the episode's length, says nothing about views.
pub(crate) fn episode_views(row: &Value) -> Option<String> {
    let texts = |at: &str| -> Vec<&str> {
        let runs = row.pointer(at).and_then(Value::as_array);
        let texts = runs.into_iter().flatten().filter_map(|r| r["text"].as_str());
        texts.map(str::trim).filter(|t| !t.is_empty() && *t != "•").collect()
    };
    let length = texts("/playbackProgress/musicPlaybackProgressRenderer/durationText/runs");
    let said = texts("/subtitle/runs");
    let [views, _] = said.iter().filter(|t| !length.contains(t)).collect::<Vec<_>>()[..] else {
        return None;
    };
    views.contains(char::is_numeric).then(|| (*views).to_owned())
}

/// The figure of a count and its word, on whichever side the language has it.
pub(crate) fn cut(said: &str) -> &str {
    match said.rsplit_once(' ') {
        Some((figure, _)) if figure.contains(char::is_numeric) => figure,
        Some((_, figure)) => figure,
        None => said,
    }
}

/// "1.8B" of "1.8B views". "No views" is no figure.
fn figure(text: &str) -> Option<String> {
    let count = text.strip_suffix(" views").or_else(|| text.strip_suffix(" view"))?;
    count.starts_with(char::is_numeric).then(|| count.to_owned())
}

/// YouTube's short figure for a whole one: cut off, not rounded.
fn short(count: u64) -> String {
    let (unit, letter) = match count {
        0..1_000 => return count.to_string(),
        1_000..1_000_000 => (1_000, 'K'),
        1_000_000..1_000_000_000 => (1_000_000, 'M'),
        _ => (1_000_000_000, 'B'),
    };
    match (count / unit, count % unit * 10 / unit) {
        (whole @ 1..10, tenth @ 1..) => format!("{whole}.{tenth}{letter}"),
        (whole, _) => format!("{whole}{letter}"),
    }
}

/// The episodes of a feed that have been watched, without their titles.
pub fn parse_feed(feed: &str) -> Vec<Plays> {
    let between = |s: &str, from: &str, to: &str| {
        let (_, rest) = s.split_once(from)?;
        Some(rest.split_once(to)?.0.to_owned())
    };
    let entries = feed.split("<entry>").skip(1);
    entries
        .filter_map(|entry| {
            let views = between(entry, "<media:statistics views=\"", "\"")?.parse().ok()?;
            Some(Plays {
                video_id: between(entry, "<yt:videoId>", "</yt:videoId>")?,
                title: String::new(),
                count: (views > 0).then(|| short(views))?,
            })
        })
        .collect()
}

pub fn parse_lines(queue: &Value) -> Vec<Line> {
    let rows = queue["queueDatas"].as_array().map(Vec::as_slice).unwrap_or_default();
    rows.iter()
        .filter_map(|row| {
            let content = &row["content"];
            let paired = &content["playlistPanelVideoWrapperRenderer"]["primaryRenderer"];
            let of = |v: &Value| v.get("playlistPanelVideoRenderer").cloned();
            let row = of(content).or_else(|| of(paired))?;
            let runs = row["longBylineText"]["runs"].as_array().cloned().unwrap_or_default();
            let page = |r: &Value| {
                let id = r["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str()?;
                (id.starts_with("MPRE") || id.starts_with("MPSP")).then(|| id.to_owned())
            };
            // What links somewhere is a name, whatever it says.
            let plain = runs.iter().filter(|r| r.get("navigationEndpoint").is_none());
            Some(Line {
                video_id: row["videoId"].as_str()?.to_owned(),
                count: plain.filter_map(|r| r["text"].as_str()).find_map(figure),
                page: runs.iter().find_map(page),
            })
        })
        .collect()
}

pub fn parse_plays(album: &Value) -> Vec<Plays> {
    let tracks = parse_album(album).items.into_iter();
    tracks
        .filter_map(|t| Some(Plays { count: t.play_count?, video_id: t.video_id, title: t.title }))
        .collect()
}

pub fn parse_listed(list: &Value) -> Listed {
    let mut listed = Listed::default();
    read_list(list, &mut listed);
    listed
}

fn read_list(v: &Value, listed: &mut Listed) {
    match v {
        Value::Array(all) => all.iter().for_each(|v| read_list(v, listed)),
        Value::Object(map) => {
            if let Some(row) = map.get("lockupViewModel") {
                listed.plays.extend(episode(row));
            } else if let Some(token) =
                map.get("continuationCommand").and_then(|c| c["token"].as_str())
            {
                // The list's own comes first, then one for what YouTube suggests under it.
                listed.more.get_or_insert_with(|| token.to_owned());
            } else {
                map.values().for_each(|v| read_list(v, listed));
            }
        }
        _ => {}
    }
}

fn episode(row: &Value) -> Option<Plays> {
    let about = &row["metadata"]["lockupMetadataViewModel"];
    let lines = about["metadata"]["contentMetadataViewModel"]["metadataRows"].as_array()?;
    let parts = lines.iter().filter_map(|l| l["metadataParts"].as_array()).flatten();
    Some(Plays {
        video_id: row["contentId"].as_str()?.to_owned(),
        title: about["title"]["content"].as_str().unwrap_or_default().to_owned(),
        count: parts.filter_map(|p| p["text"]["content"].as_str()).find_map(figure)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        serde_json::from_str(include_str!("../../../docs/xrnzic/views-sample.json")).unwrap()
    }

    fn plays(want: &Value) -> Vec<Plays> {
        let text = |p: &Value, key: &str| p[key].as_str().unwrap().to_owned();
        let all = want.as_array().unwrap().iter();
        all.map(|p| Plays {
            video_id: text(p, "id"),
            title: text(p, "title"),
            count: text(p, "count"),
        })
        .collect()
    }

    #[test]
    fn a_queue_is_read_as_the_phone_reads_it() {
        let queue = &sample()["queue"];
        let want = queue["lines"].as_array().unwrap().iter().map(|l| Line {
            video_id: l["id"].as_str().unwrap().to_owned(),
            count: l["count"].as_str().map(str::to_owned),
            page: l["page"].as_str().map(str::to_owned),
        });
        assert_eq!(parse_lines(&queue["answer"]), want.collect::<Vec<_>>());
        assert!(parse_lines(&Value::Null).is_empty());
    }

    #[test]
    fn an_episodes_row_has_its_views_already() {
        for case in sample()["rows"].as_array().unwrap() {
            let said = episode_views(&case["row"]);
            assert_eq!(said.as_deref(), case["said"].as_str(), "{case}");
            assert_eq!(said.as_deref().map(cut), case["count"].as_str(), "{case}");
        }
    }

    #[test]
    fn an_album_and_a_podcast_are_read_as_the_phone_reads_them() {
        let sample = sample();
        assert_eq!(parse_plays(&sample["album"]["answer"]), plays(&sample["album"]["plays"]));
        let feed = &sample["feed"];
        assert_eq!(parse_feed(feed["answer"].as_str().unwrap()), plays(&feed["plays"]));
        for case in sample["short"].as_array().unwrap() {
            assert_eq!(short(case["views"].as_u64().unwrap()), case["count"].as_str().unwrap());
        }
        for part in ["first", "next"] {
            let part = &sample["podcast"][part];
            let more = part["more"].as_str().map(str::to_owned);
            let want = Listed { plays: plays(&part["plays"]), more };
            assert_eq!(parse_listed(&part["answer"]), want);
        }
    }
}
