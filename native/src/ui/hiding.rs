//! "Hide" in a playlist's menu, and Settings' rows for what is hidden (`crate::hiding`).

use gpui::{div, prelude::*, App, ClickEvent, Context, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{ActiveTheme as _, Icon};
use innertube::BrowseItem;
use limusic_core::state::ON_REPEAT_ID;
use limusic_core::writes::LIKED_MUSIC_ID;

use super::settings::rows::{self, Row};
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
fn spread(cx: &mut App) {
    cx.global::<nav::Ui>().library.clone().update(cx, |_, cx| cx.notify());
}

/// Settings › Appearance: the sidebar's list, and the playlists hidden one by one.
pub(super) fn settings<V: 'static>(cx: &mut Context<V>) -> [Row; 2] {
    let view = cx.entity().downgrade();
    let again = view.clone();
    let list = rows::switch("hide-sidebar-list", hiding::list_hidden(), move |on, _, cx| {
        hiding::hide_list(&nav::state(cx).db, on);
        spread(cx);
        let _ = again.update(cx, |_, cx| cx.notify());
    });
    let ones = hiding::ones();
    let count =
        div().text_xs().text_color(cx.theme().muted_foreground).child(ones.len().to_string());
    let hidden = Row::new("hiding.playlists").control(count);
    if ones.is_empty() {
        return [Row::new("hiding.list").control(list), hidden];
    }
    let lines = ones.into_iter().enumerate().map(|(i, item)| {
        let view = view.clone();
        let title = item.title.clone();
        let show = rows::outline(("hiding-show", i), t("hiding.show"), move |_, _, cx| {
            hiding::set_one(&nav::state(cx).db, &item, false);
            spread(cx);
            let _ = view.update(cx, |_, cx| cx.notify());
        });
        rows::inset(cx).child(div().min_w_0().truncate().text_xs().child(title)).child(show)
    });
    let lines: Vec<_> = lines.collect();
    let hidden = hidden.below(div().flex().flex_col().gap_2().children(lines));
    [Row::new("hiding.list").control(list), hidden]
}
