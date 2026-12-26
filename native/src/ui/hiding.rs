//! "Hide" in a playlist's menu (`crate::hiding`).

use gpui::{App, ClickEvent, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::Icon;
use innertube::BrowseItem;
use limusic_core::state::ON_REPEAT_ID;
use limusic_core::writes::LIKED_MUSIC_ID;

use super::tracks::Hi;
use super::{nav, toast};
use crate::hiding;
use crate::i18n::{t, tf};

/// Whether `item` can be hidden by itself: a playlist, but not one Settings has a switch for, nor
/// For you's.
pub(super) fn one(item: &BrowseItem) -> bool {
    let switched = item.id == LIKED_MUSIC_ID || item.id == "LM" || item.id == ON_REPEAT_ID;
    item.kind == "playlist" && !switched && !limusic_core::foryou::is_mix(&item.id)
}

pub(super) fn menu_entry(menu: PopupMenu, item: &BrowseItem) -> PopupMenu {
    if !one(item) {
        return menu;
    }
    let hide = !hiding::is_one(&item.id);
    let (label, icon) =
        if hide { ("hiding.hide", "ViewOffSlashIcon") } else { ("hiding.show", "ViewIcon") };
    let item = item.clone();
    menu.item(PopupMenuItem::new(t(label)).icon(Icon::new(Hi(icon))).on_click(
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            hiding::set_one(&nav::state(cx).db, &item, hide);
            spread(cx);
            if hide {
                toast::info(cx, tf("hiding.done", &[("name", &item.title)]));
            }
        },
    ))
}

/// Every list drawn from the library (sidebar, Library, Home) lays out again.
pub(super) fn spread(cx: &mut App) {
    cx.global::<nav::Ui>().library.clone().update(cx, |_, cx| cx.notify());
}
