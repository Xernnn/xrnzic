//! Downloads on screen (`limusic_core::downloads`): the button in a playlist's and album's header,
//! a song's menu entry and mark, and the way to them from Library.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui::{prelude::*, px, AnyElement, App, ClickEvent, Hsla, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::Icon;
use innertube::SongItem;
use limusic_core::downloads::{self, Kept, ID};
use limusic_core::state::{is_mix, ON_REPEAT_ID};

use super::tracks::Hi;
use super::{nav, toast, widgets};
use crate::i18n::{t, tf};

/// How long a second click still means yes.
const SURE: Duration = Duration::from_secs(4);

/// What waits for its second click.
static ASKED: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// The lists being read before their first song is fetched.
static READING: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(super) fn asked(what: &str) -> bool {
    let asked = ASKED.lock().unwrap();
    asked.as_ref().is_some_and(|(w, at)| w == what && at.elapsed() < SURE)
}

/// The second click on `what` answers true. The first turns its button into the question.
pub(super) fn sure(what: &str, cx: &mut App) -> bool {
    if asked(what) {
        *ASKED.lock().unwrap() = None;
        return true;
    }
    *ASKED.lock().unwrap() = Some((what.to_owned(), Instant::now()));
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SURE).await;
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
    false
}

/// A list that stays what it is: a mix is another one tomorrow.
fn whole(id: &str) -> bool {
    id != ID && id != ON_REPEAT_ID && !limusic_core::foryou::is_mix(id) && !is_mix(Some(id))
}

/// The header's button: keeps the list on this machine, says how far it is, takes it off again.
pub(super) fn button(id: &str, songs: &[SongItem], album: bool) -> Option<AnyElement> {
    if !whole(id) || !songs.iter().any(downloads::can) {
        return None;
    }
    let kept = downloads::list(id);
    let reading = READING.lock().unwrap().iter().any(|r| r == id);
    let label = match kept {
        Kept::No if reading => "…".to_owned(),
        _ if kept != Kept::No && asked(id) => t("downloads.sure"),
        Kept::No => t("downloads.keep"),
        Kept::Some(have, all) if downloads::held() => format!("{have}/{all} ⏸"),
        Kept::Some(have, all) => format!("{have}/{all}"),
        Kept::All => t("downloads.kept"),
    };
    let id = id.to_owned();
    let button = widgets::button("list-download")
        .outline()
        .icon(Icon::new(Hi("Download04Icon")))
        .label(label)
        .h(px(40.))
        .px_4()
        .on_click(move |_, _, cx| match downloads::list(&id) {
            Kept::No if reading => {}
            Kept::No => keep(id.clone(), album, cx),
            _ if sure(&id, cx) => downloads::drop_list(&nav::state(cx), &id),
            _ => {}
        });
    Some(button.into_any_element())
}

fn keep(id: String, album: bool, cx: &mut App) {
    READING.lock().unwrap().push(id.clone());
    cx.refresh_windows();
    let (st, asked) = (nav::state(cx), id.clone());
    let job = limusic_core::rt::spawn(async move { downloads::keep_list(&st, &id, album).await });
    cx.spawn(async move |cx| {
        let kept = job.await.unwrap_or_else(|e| Err(e.to_string()));
        cx.update(|cx| {
            READING.lock().unwrap().retain(|r| *r != asked);
            if let Err(e) = kept {
                toast::error(cx, e);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// A song's menu entry. One that is here with its playlist has none: the playlist's button is it.
pub(super) fn menu_entry(menu: PopupMenu, song: &SongItem) -> PopupMenu {
    let id = &song.video_id;
    let alone = downloads::alone(id);
    if !downloads::can(song) || (!alone && downloads::has(id)) {
        return menu;
    }
    let song = song.clone();
    let label = t(if alone { "downloads.remove" } else { "downloads.keep" });
    menu.item(PopupMenuItem::new(label).icon(Icon::new(Hi("Download04Icon"))).on_click(
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let st = nav::state(cx);
            if alone {
                downloads::drop_songs(&st, std::slice::from_ref(&song));
                if cx.global::<nav::Ui>().nav.read(cx).page == nav::Page::Playlist(ID.into()) {
                    nav::refresh(cx);
                }
            } else {
                downloads::keep_songs(&st, std::slice::from_ref(&song));
            }
        },
    ))
}

/// What a row of a song that is here wears.
pub(super) fn mark(song: &SongItem, colour: Hsla) -> Option<AnyElement> {
    let mark = || widgets::icon("Download04Icon").size(px(13.)).text_color(colour);
    downloads::has(&song.video_id).then(|| mark().into_any_element())
}

pub(super) fn library_button() -> impl IntoElement {
    widgets::button("lib-downloads")
        .outline()
        .icon(Icon::new(Hi("Download04Icon")))
        .label(t("downloads.title"))
        .px_3()
        .on_click(|_, _, cx| nav::go(nav::Page::Playlist(ID.into()), cx))
}

pub(super) fn on_event(name: &str, v: &serde_json::Value, cx: &mut App) {
    match name {
        downloads::CHANGED => cx.refresh_windows(),
        downloads::FAILED => toast::error(cx, v["why"].as_str().unwrap_or_default()),
        limusic_core::skipping::SKIPPED => {
            let secs = v["secs"].as_f64().unwrap_or_default().round() as u64;
            let time = format!("{}:{:02}", secs / 60, secs % 60);
            toast::info(cx, tf("skip.done", &[("time", &time)]));
        }
        _ => {}
    }
}
