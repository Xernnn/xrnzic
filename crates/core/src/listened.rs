//! xrnzic: what the listening log keeps of a song that a linked device played. The phone used to
//! save some songs with their length ("3:45") as the album's name and no length, and it learns some
//! lengths only while the song plays. The stats count albums and leave long videos out by these.

use rusqlite::Connection;

/// A received song (`?1` its id, `?2` its JSON): one known here keeps its own row, and takes only a
/// length it lacks.
pub(crate) const KEEP: &str = "INSERT INTO listen_songs(video_id, song_json) VALUES(?1, ?2)
     ON CONFLICT(video_id) DO UPDATE
     SET song_json = json_set(song_json, '$.duration', json_extract(excluded.song_json, '$.duration'))
     WHERE json_extract(song_json, '$.duration') IS NULL
       AND json_extract(excluded.song_json, '$.duration') IS NOT NULL";

/// An unlinked album named like a length is the length. A real one ("4:44") has its link.
pub(crate) fn repair(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE listen_songs SET song_json = json_remove(json_set(song_json, '$.duration',
             coalesce(json_extract(song_json, '$.duration'), json_extract(song_json, '$.album'))),
             '$.album')
         WHERE json_valid(song_json) AND json_extract(song_json, '$.album_id') IS NULL
           AND (json_extract(song_json, '$.album') GLOB '[0-9]:[0-5][0-9]'
             OR json_extract(song_json, '$.album') GLOB '[0-9][0-9]:[0-5][0-9]'
             OR json_extract(song_json, '$.album') GLOB '[0-9]:[0-5][0-9]:[0-5][0-9]')",
        [],
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use innertube::SongItem;
    use rusqlite::Connection;

    use super::{repair, KEEP};

    fn table(songs: &[(&str, &str)]) -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE listen_songs (video_id TEXT PRIMARY KEY, song_json TEXT NOT NULL)",
        )
        .unwrap();
        for (id, json) in songs {
            c.execute(KEEP, [id, json]).unwrap();
        }
        c
    }

    fn song(c: &Connection, id: &str) -> SongItem {
        let json: String = c
            .query_row("SELECT song_json FROM listen_songs WHERE video_id = ?1", [id], |r| r.get(0))
            .unwrap();
        serde_json::from_str(&json).unwrap()
    }

    fn json(album: Option<&str>, album_id: Option<&str>, duration: Option<&str>) -> String {
        serde_json::to_string(&SongItem {
            video_id: "a".into(),
            title: "Paper Lanterns".into(),
            album: album.map(Into::into),
            album_id: album_id.map(Into::into),
            duration: duration.map(Into::into),
            ..Default::default()
        })
        .unwrap()
    }

    #[test]
    fn a_length_saved_as_the_album_becomes_the_length() {
        let c = table(&[
            ("a", &json(Some("3:45"), None, None)),
            ("b", &json(Some("4:44"), Some("MPREb_example"), None)),
            ("c", &json(Some("Low Tide"), None, Some("2:10"))),
        ]);
        repair(&c).unwrap();
        repair(&c).unwrap();
        let (a, b, d) = (song(&c, "a"), song(&c, "b"), song(&c, "c"));
        assert_eq!((a.album, a.duration.as_deref()), (None, Some("3:45")));
        assert_eq!((b.album.as_deref(), b.duration), (Some("4:44"), None), "a linked album");
        assert_eq!((d.album.as_deref(), d.duration.as_deref()), (Some("Low Tide"), Some("2:10")));
    }

    #[test]
    fn a_known_song_takes_only_a_length_it_lacks() {
        let c = table(&[
            ("a", &json(Some("Mine"), None, None)),
            ("a", &json(Some("Theirs"), None, Some("3:45"))),
            ("a", &json(Some("Theirs"), None, Some("9:99"))),
        ]);
        let a = song(&c, "a");
        assert_eq!((a.album.as_deref(), a.duration.as_deref()), (Some("Mine"), Some("3:45")));
    }
}
