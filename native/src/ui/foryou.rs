//! What "For you" adds outside Home: a mix's page, and keeping a list as a playlist of one's own.

use gpui::{prelude::*, px, AnyElement, App};
use gpui_component::Icon;
use innertube::BrowseItem;
use innertube::PlaylistPage;
use limusic_core::devicelink::xrnzic;
use limusic_core::foryou;
use limusic_core::state::{is_local_playlist, ON_REPEAT_ID};

use super::tracks::Hi;
use super::{nav, toast, widgets};
use crate::i18n::t;

/// The playlist a queue started from `id` names, which YouTube continues with a radio of its own:
/// none for the lists this app makes itself.
pub(super) fn source(id: &str) -> Option<String> {
    let ours = id == ON_REPEAT_ID || id == limusic_core::downloads::ID || foryou::is_mix(id);
    (!ours).then(|| id.to_owned())
}

/// The header's Save: a mix, or signed out a playlist opened from a link, becomes a playlist of
/// one's own.
pub(super) fn keep_button(id: &str, page: &PlaylistPage, cx: &App) -> Option<AnyElement> {
    let signed_out = !nav::state(cx).it.is_logged_in();
    let theirs = signed_out && !is_local_playlist(id) && id != ON_REPEAT_ID;
    if page.items.is_empty() || !(foryou::is_mix(id) || theirs) {
        return None;
    }
    let (id, title) = (id.to_owned(), page.title.clone().unwrap_or_default());
    let save = widgets::button("playlist-keep")
        .outline()
        .icon(Icon::new(Hi("PlayListAddIcon")))
        .label(t("foryou.keep"))
        .h(px(40.))
        .px_4()
        .on_click(move |_, _, cx| keep(id.clone(), title.clone(), cx));
    Some(save.into_any_element())
}

fn keep(id: String, title: String, cx: &mut App) {
    let st = nav::state(cx);
    let named = title.clone();
    let job = limusic_core::rt::spawn(async move { foryou::copy(&st, &id, &title).await });
    cx.spawn(async move |cx| {
        let kept = job.await.unwrap_or_else(|e| Err(e.to_string()));
        cx.update(|cx| match kept {
            Ok(id) if is_local_playlist(&id) => kept_one(cx),
            Ok(id) => kept_in_account(id, named, cx),
            Err(e) => toast::error(cx, e),
        });
    })
    .detach();
}

/// A playlist was made on this machine: every list of them shows it.
pub(super) fn kept_one(cx: &mut App) {
    let fresh = crate::model::local_playlists(&nav::state(cx));
    let library = cx.global::<nav::Ui>().library.clone();
    library.update(cx, |l, cx| {
        l.set_local(fresh);
        cx.notify();
    });
    toast::success(cx, t("foryou.kept"));
}

/// A playlist was made in the account: it is listed before the library is read again.
fn kept_in_account(id: String, title: String, cx: &mut App) {
    let me = nav::state(cx).account_snapshot()["name"].as_str().map(|n| format!("{n} \u{2022}"));
    let card =
        BrowseItem { kind: "playlist", id, title, subtitle: me, ..super::detail::header_item() };
    let library = cx.global::<nav::Ui>().library.clone();
    library.update(cx, |l, cx| {
        l.add_made(card);
        cx.notify();
    });
    toast::success(cx, t("foryou.kept"));
}

/// What a linked device sent is on screen at once, and who is signed in decides whose mixes come.
pub(super) fn on_event(name: &str, v: &serde_json::Value, cx: &mut App) {
    match name {
        xrnzic::ARRIVED => {
            if v["hiding"].as_bool() == Some(true) {
                crate::hiding::reload(&nav::state(cx).db);
            }
            super::hiding::spread(cx);
        }
        "auth-changed" => nav::state(cx).link.greet_again(),
        _ => {}
    }
}
