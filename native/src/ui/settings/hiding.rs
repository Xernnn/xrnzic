//! Settings ▸ Appearance: the sidebar's list of playlists, and the ones hidden one by one.

use gpui::{div, prelude::*, Context};
use gpui_component::ActiveTheme as _;

use super::super::hiding::spread;
use super::rows::{self, Row};
use super::{redraw, Settings};
use crate::hiding;
use crate::i18n::t;

impl Settings {
    pub(super) fn hiding(&self, cx: &mut Context<Self>) -> [Row; 2] {
        let view = cx.entity().downgrade();
        let (st, again) = (self.state.clone(), view.clone());
        let list = rows::switch("hide-sidebar-list", hiding::list_hidden(), move |on, _, cx| {
            hiding::hide_list(&st.db, on);
            spread(cx);
            redraw(&again, cx);
        });
        let ones = hiding::ones();
        let count =
            div().text_xs().text_color(cx.theme().muted_foreground).child(ones.len().to_string());
        let mut hidden = Row::new("hiding.playlists").control(count);
        let mut lines = Vec::new();
        for (i, item) in ones.into_iter().enumerate() {
            let (st, view, title) = (self.state.clone(), view.clone(), item.title.clone());
            let show = rows::outline(("hiding-show", i), t("hiding.show"), move |_, _, cx| {
                hiding::set_one(&st.db, &item, false);
                spread(cx);
                redraw(&view, cx);
            });
            let line = rows::inset(cx);
            lines.push(line.child(div().min_w_0().truncate().text_xs().child(title)).child(show));
        }
        if !lines.is_empty() {
            hidden = hidden.below(div().flex().flex_col().gap_2().children(lines));
        }
        [Row::new("hiding.list").control(list), hidden]
    }
}
