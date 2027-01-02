<img src="../docs/xrnzic/icon.svg" width="96" alt="">

# xrnzic

A YouTube Music player for Linux: [Limusic](https://github.com/SimoHypers/limusic) 2 with changes of
its own, following Limusic's releases. The phone app is
[xrnzic-android](https://github.com/Xernnn/xrnzic-android). Limusic's own README is
[here](../README.md).

## What it adds

- **For you**, first on Home: Discover and up to six mixes a day, made on this machine from your own
  playlists. YouTube's charts and Quick picks are off Home until Edit Home shows them.
- **Podcasts** and **Videos** on Home when asked for, and any section shown or hidden for 3, 7 or 30 days.
- **Lyrics on a music video** follow the video: the app listens to the song and the video once, and moves each
  line to where the video sings it.
- **Downloads**: songs, albums and playlists kept here play with no network, and a kept playlist follows
  the real one.
- **Listening**: a few seconds back or forward in songs and podcasts, episodes and long mixes go on where
  they stopped (on the phone too), episodes have a speed of their own, and Even voices brings a quiet guest
  up to a loud host.
- **Chapters** on the seek bar, and by name in the player with a list of them all, from the uploader's own
  list of times.
- **Counts**: how often a song, video or episode was played, in every list and in the player.
- **Skipping** the talk, credits and adverts in music videos.
- **What song is that?** Named from the microphone, or from what this computer is playing. Only a
  fingerprint of the sound is sent.
- **The xrn apps' type**: words in MiSans, and times and counts in handwritten numbers. Limusic's fonts are
  still in Settings, Appearance, and the other themes keep their own.
- **Hiding playlists**: the automatic ones, single ones, or the sidebar's whole list.
- Linked devices share what For you learned, the day's mixes and what is hidden, with the phone app too.

The classic app is left out.

## Install

Take the AppImage from the [latest release](https://github.com/Xernnn/xrnzic/releases/latest), make it
executable and open it.

Linux on x86_64 with glibc 2.39 or newer (Arch, Ubuntu 24.04, Debian 13, Fedora 40), and two libraries
from your distribution:

| | Arch | Debian, Ubuntu | Fedora |
|---|---|---|---|
| to play | `mpv` | `libmpv2` | `mpv-libs` |
| to sign in | `webkit2gtk-4.1` | `libwebkit2gtk-4.1-0` | `webkit2gtk4.1` |

`./xrnzic-x86_64.AppImage --self-check` says what is missing.

## Updates

There are two kinds, and they don't get in each other's way.

**The app updates itself** from this repo's releases, and only from here. xrnzic has a version number
of its own (`native/src/xrnzic.rs`), apart from Limusic's.

**Limusic's new releases** are looked for once a day; an issue appears here when there is one, saying
whether it merges cleanly. Then:

```sh
scripts/xrnzic/upstream.sh          # merges it on its own branch and opens a pull request
# merge the pull request once its checks pass
node scripts/xrnzic/release.mjs     # signs the build GitHub made and publishes it
```

`scripts/xrnzic/upstream.sh --check` only says what is new. For a change of your own: raise the
version, push to `xrnzic`, and run `release.mjs` once the build passes.

## Changing it

Limusic's files are changed as little as possible, so that its releases keep merging. Put new things
in files of their own and call them from Limusic's with a line or two. What xrnzic changes today:

- `native/src/xrnzic.rs`: the name, version, profile folder, update address and key. Limusic's text gets
  the new name there as it is read, so its translations are untouched.
- One-line changes where Limusic names itself: `native/src/{main,update,i18n,autostart,hotkeys}.rs`,
  `native/src/ui/`, `crates/{core,login,player}`, `native/packaging/linux/`.
- No way back to the classic app, no switch for beta versions (there are none), and the icons in
  `assets/icons`.
- For you: `crates/core/src/foryou.rs` and `foryou/` make the mixes, `native/src/ui/foryou.rs`,
  `native/src/ui/home/foryou.rs` and `native/src/ui/settings/foryou.rs` show them, and Home comes without
  YouTube's charts until Edit Home shows them. Rules in `docs/xrnzic/for-you.md`.
- Podcasts, Videos and the days: `crates/core/src/foryou/shelves.rs`, `native/src/ui/home/sections.rs`.
- Sharing those between linked devices: `crates/core/src/devicelink/sync/xrnzic.rs` and `xrnzic/`.
- Hiding playlists: `native/src/hiding.rs` and `native/src/ui/hiding.rs`.
- Starting a song: `crates/core/src/potoken/keep.rs` says when to look for a better token, `steps.rs`
  logs each step's time ("step", "first audio").
- What sign-in lacks: `native/src/signin_needs.rs` and `native/src/ui/signin_needs.rs`.
- Downloads: `crates/core/src/downloads.rs`, `native/src/ui/downloads.rs`. Rules in
  `docs/xrnzic/downloads.md`.
- Skipping the parts that aren't music: `crates/core/src/skipping.rs`, from
  [SponsorBlock](https://sponsor.ajay.app)'s data. Rules in `docs/xrnzic/skipping.md`.
- Listening: `crates/core/src/listening.rs` keeps the places, `crates/player/src/voices.rs` is Even voices,
  `native/src/ui/listening.rs` the skips in songs and the way back, `native/src/ui/chapter_list.rs` the
  chapters' names. Rules in `docs/xrnzic/listening.md`. The chapters on the seek bar are Limusic's own,
  taken ahead of its release (`e39a4f7a`).
- Lyrics on a music video: `crates/core/src/twins.rs` and `twins/` listen, `crates/player/src/samples.rs`
  decodes. Rules in `docs/xrnzic/twins.md`.
- Counts: `crates/innertube/src/views.rs` asks, `crates/core/src/views.rs` keeps, `native/src/ui/views.rs`
  shows. Rules in `docs/xrnzic/views.md`.
- Naming a song that plays: `crates/core/src/recognise.rs` and `recognise/`, `native/src/ui/recognise.rs`.
  Rules in `docs/xrnzic/recognising.md`.
- The type: `native/src/our_font.rs`, with its files in `native/assets/fonts` (never through `fonts.py`:
  MiSans may not be changed), a line in `theme.rs`, `theme.css` and each view whose figures stand alone, and
  `native/vendor/gpui-fast-wgpu/src/xrnzic.rs`, which gives each weight the right MiSans file.
- Their rows in Settings: `native/src/ui/settings/keeping.rs`.
- `scripts/xrnzic/`, `docs/xrnzic/` and the two `xrnzic` workflows.

Limusic's own workflows are still in `.github/workflows`, switched off in the repo's settings.

## Credit

Made by [SimoHypers](https://github.com/SimoHypers) and Limusic's contributors: the app, its design,
its lyrics service. If you like it, support them there. Report xrnzic's problems here, not there.
The parts to skip come from [SponsorBlock](https://sponsor.ajay.app) and its volunteers
([CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/)); the fingerprint that names a song
follows [SongRec](https://github.com/marin-m/SongRec) (GPL-3.0).

The typeface is [MiSans](https://hyperos.mi.com/font/en/) by Xiaomi, used under the MiSans font licence (free
for commercial use when the software notes that it uses MiSans). Its files,
`native/assets/fonts/MiSansLatin-*.ttf`, are not covered by this repository's licence. The numbers are a font
of their own, `xrnHand.ttf`, drawn for the xrn apps.

Licensed under the [GPL-3.0](../LICENSE), as Limusic is. Not affiliated with YouTube or Google.
