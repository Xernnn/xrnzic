//! What makes this build xrnzic and not Limusic. xrnzic follows Limusic's releases, so its own
//! names, version and update channel live here, and the files Limusic also edits only call in.
//! `.github/README.md` lists where.

/// xrnzic's own version, apart from Limusic's in Cargo.toml: a merge never conflicts on it, and an
/// update is offered when this one grows, whichever side the change came from.
pub const VERSION: &str = "0.4.0";

pub const REPO: &str = "https://github.com/Xernnn/xrnzic";

/// The profile's folder, and who the app is to the desktop: its own, so it never opens the profile
/// of a Limusic installed beside it.
pub const ID: &str = "com.xern.xrnzic";

/// The newest release's manifest. Only xrnzic's releases are in this repo.
pub const MANIFEST: &str = "https://github.com/Xernnn/xrnzic/releases/latest/download/latest.json";

/// The key xrnzic's updates are signed with (minisign, base64 as the Tauri tools write it).
pub const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IHhybnppYwpSV1RIcEVnSk1wQVVSRExRYjY0S1NweWNtMm1KRzdiSjZFaVJyYTd5U3Vra0pLdkQ4dHJGdkt1RAo=";

/// A release's page. Its tag is `xrnzic-v<version>`: Limusic's own tags are in this repo too.
pub fn release_page(version: &str) -> String {
    format!("{REPO}/releases/tag/xrnzic-v{version}")
}

/// The version a release's tag names, when the release is xrnzic's.
pub fn tag_version(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix("xrnzic-v")?;
    semver::Version::parse(version).is_ok().then_some(version)
}

/// xrnzic's own words, in English only: Limusic's catalogs belong to its translators. The first part
/// of a key is never one of theirs, or their tests would look for it there.
const TEXTS: &[(&str, &str)] = &[
    ("signin.needs", "Sign-in needs {name}"),
    ("signin.copy", "Copy"),
    ("signin.copied", "Copied"),
    ("hiding.hide", "Hide"),
    ("hiding.show", "Show"),
    ("hiding.done", "{name} hidden"),
    ("hiding.list", "Hide the sidebar's playlists"),
    ("hiding.playlists", "Hidden playlists"),
    ("foryou.title", "For you"),
    ("foryou.discover", "Discover"),
    ("foryou.about", "From your songs"),
    ("foryou.failed", "Could not make new mixes"),
    ("foryou.taste", "Taste playlists"),
    ("foryou.all", "All of mine"),
    ("foryou.picked", "{count} picked"),
    ("foryou.link", "Playlist link"),
    ("foryou.keep", "Save as playlist"),
    ("foryou.kept", "Saved to your playlists"),
    ("skip.title", "Skip non-music parts"),
    ("skip.done", "Skipped {time}"),
    ("downloads.title", "Downloads"),
    ("downloads.keep", "Download"),
    ("downloads.kept", "Downloaded"),
    ("downloads.remove", "Remove download"),
    ("downloads.remove_all", "Remove all"),
    ("downloads.sure", "Remove?"),
    ("recognise.title", "What song is this?"),
    ("recognise.mic", "Microphone"),
    ("recognise.computer", "This computer"),
    ("recognise.stop", "Listening…"),
    ("recognise.unknown", "Not recognised"),
    ("recognise.silent", "No sound"),
    ("recognise.no_recorder", "Can't record on this computer"),
    ("recognise.unreachable", "Can't reach the service"),
];

/// Our own text for `key`, or the key itself when nobody has one.
pub fn text(key: &str) -> String {
    TEXTS.iter().find(|(k, _)| *k == key).map_or(key, |(_, text)| *text).to_owned()
}

/// Limusic's text with this app's name in it. What is about Limusic's own (its lyrics site and
/// account, its Discord app and its name and badge there, its translations, its Ko-fi) keeps the
/// name those go by.
pub fn rename(key: &str, text: &str) -> String {
    // The On Repeat switch covers every automatic list here (`crate::hiding`).
    match key {
        "settings.themes.hide_on_repeat" => return "Hide automatic playlists".into(),
        "settings.themes.hide_on_repeat_hint" => return "On Repeat, YouTube's mixes".into(),
        _ => {}
    }
    const THEIRS: [&str; 10] = [
        "lyrics.",
        "lyrics_editor.",
        "limusic.",
        "review.",
        "team.",
        "settings.discord.app_name",
        "settings.discord.badge",
        "settings.about.kofi",
        "settings.general.language_contribute",
        "backup.file_made",
    ];
    let theirs = THEIRS.iter().any(|p| key.starts_with(p))
        || ["Limusic Lyrics", "Limusic Discord"].iter().any(|s| text.contains(s));
    if theirs {
        text.to_owned()
    } else {
        text.replace("Limusic", crate::APP_NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_tags_are_ours() {
        assert_eq!(tag_version("xrnzic-v0.1.0"), Some("0.1.0"));
        for theirs in ["v2.0.0", "native-v2.0.0-beta.6", "native", "xrnzic-vnext"] {
            assert_eq!(tag_version(theirs), None, "{theirs}");
        }
        assert_eq!(
            release_page("0.1.0"),
            "https://github.com/Xernnn/xrnzic/releases/tag/xrnzic-v0.1.0"
        );
    }

    #[test]
    fn the_version_parses() {
        assert!(semver::Version::parse(VERSION).is_ok(), "{VERSION}");
    }

    #[test]
    fn limusics_services_keep_their_name() {
        assert_eq!(rename("tray.show", "Show Limusic"), "Show xrnzic");
        assert_eq!(rename("lyrics.about.limusic", "Limusic's own lyrics"), "Limusic's own lyrics");
        assert_eq!(rename("settings.discord.app_name_placeholder", "Limusic"), "Limusic");
        assert_eq!(rename("settings.discord.button_app", "Get Limusic"), "Get xrnzic");
        assert_eq!(
            rename("settings.tabs.contributing_hint", "Limusic Lyrics is down"),
            "Limusic Lyrics is down"
        );
    }
}
