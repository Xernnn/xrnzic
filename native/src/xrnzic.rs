//! What makes this build xrnzic and not Limusic. xrnzic follows Limusic's releases, so its own
//! names, version and update channel live here, and the files Limusic also edits only call in.
//! `.github/README.md` lists where.

/// xrnzic's own version, apart from Limusic's in Cargo.toml: a merge never conflicts on it, and an
/// update is offered when this one grows, whichever side the change came from.
pub const VERSION: &str = "1.1.0";

pub const REPO: &str = "https://github.com/Xernnn/xrnzic";

/// The profile's folder, and who the app is to the desktop: its own, so it never opens the profile
/// of a Limusic installed beside it.
pub const ID: &str = "com.xern.xrnzic";

/// The newest release's manifest. Only xrnzic's releases are in this repo.
pub const MANIFEST: &str = "https://github.com/Xernnn/xrnzic/releases/latest/download/latest.json";

/// The key xrnzic's updates are signed with (minisign, base64 as the Tauri tools write it).
pub const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IHhybnppYwpSV1RIcEVnSk1wQVVSRExRYjY0S1NweWNtMm1KRzdiSjZFaVJyYTd5U3Vra0pLdkQ4dHJGdkt1RAo=";

/// Refuses a build that was signed as another release. The manifest that offers a version is not
/// signed; the file name in the signature is, and names the release `scripts/xrnzic/release.mjs`
/// made it for. Without this an old build, whose signature stays good, could be offered as new.
pub fn signed_as(signature: &str, version: &str) -> Result<(), String> {
    use base64::engine::general_purpose::STANDARD;
    let refused = || format!("the download is not signed as {version}");
    let text = base64::Engine::decode(&STANDARD, signature.trim()).map_err(|_| refused())?;
    let text = String::from_utf8(text).map_err(|_| refused())?;
    let signed = minisign_verify::Signature::decode(&text).map_err(|_| refused())?;
    let name = format!("\tfile:xrnzic_{version}_x86_64.AppImage");
    if !signed.trusted_comment().ends_with(&name) {
        return Err(refused());
    }
    Ok(())
}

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
    ("sections.podcasts", "Podcasts"),
    ("sections.videos", "Videos"),
    ("sections.show_for", "Show for"),
    ("sections.hide_for", "Hide for"),
    ("sections.days", "{count} days"),
    ("sections.until", "until {day}"),
    ("sections.hidden", "{title} hidden until {day}"),
    ("skip.title", "Skip non-music parts"),
    ("skip.done", "Skipped {time}"),
    ("listening.song_skips", "Skip buttons in songs"),
    ("listening.voices", "Even voices"),
    ("listening.went_on", "Continued at {time}"),
    ("listening.start_over", "Start over"),
    ("listening.jumped", "Jumped to {time}"),
    ("listening.back", "Back to {time}"),
    ("views.count", "{count} views"),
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
    fn an_old_build_is_not_taken_for_a_new_one() {
        // 0.4.0's own, from its latest.json.
        const SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHhybnppYwpSVVRIcEVnSk1wQVVSQXYveUp3djdmRkJjNncxbEM4ODQ4RG1LODdIWDlUcWJxazA0SXJNNm40Z09rWHd6WWxTSVh1ZGJqanhEMVFpVXI3S3FVU21tRHpYOUlkN082c3l3UTQ9CnRydXN0ZWQgY29tbWVudDogdGltZXN0YW1wOjE3OTg0Mzg4MDMJZmlsZTp4cm56aWNfMC40LjBfeDg2XzY0LkFwcEltYWdlCkNTRURtbjc5TTNYcHM3K1RzVVlSS09hOWRpSG9pT25VWVh0b2Iva0VZZXBKZ2pvOWppcEl4WmlRTE5HVTZoSWQwNVlTbmZGWVdwSU5xK2dhQjYwRERnPT0K";
        assert_eq!(signed_as(SIG, "0.4.0"), Ok(()));
        assert!(signed_as(SIG, "0.5.0").is_err(), "offered as another release");
        assert!(signed_as("not base64", "0.4.0").is_err());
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
