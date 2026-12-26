//! What "For you" adds outside Home: a mix's page, and keeping a list as a playlist of one's own.

use gpui::{prelude::*, px, AnyElement, App};
use gpui_component::Icon;
use innertube::PlaylistPage;
use limusic_core::foryou;
use limusic_core::state::{is_local_playlist, ON_REPEAT_ID};

use super::tracks::Hi;
use super::{nav, toast, widgets};
use crate::i18n::t;

/// The playlist a queue started from `id` names, which YouTube continues with a radio of its own:
/// none for the lists this app makes itself.
pub(super) fn source(id: &str) -> Option<String> {
    (id != ON_REPEAT_ID && !foryou::is_mix(id)).then(|| id.to_owned())
}

/// The header's Save: a mix, or signed out a playlist opened from a link, becomes a playlist kept
/// on this machine.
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
    let job = limusic_core::rt::spawn(async move { foryou::copy(&st, &id, &title).await });
    cx.spawn(async move |cx| {
        let kept = job.await.unwrap_or_else(|e| Err(e.to_string()));
        cx.update(|cx| match kept {
            Ok(_) => kept_one(cx),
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
