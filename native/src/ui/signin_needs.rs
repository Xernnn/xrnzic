//! "Sign-in needs …": what to install when the sign-in window can't start (`crate::signin_needs`).

use gpui::{div, prelude::*, px, App, ClipboardItem, SharedString, Window};
use gpui_component::{ActiveTheme as _, WindowExt as _};

use super::toast;
use super::widgets::{self, button};
use crate::i18n::{t, tf};
use crate::signin_needs::Needs;

pub(super) fn open(needs: &Needs, window: &mut Window, cx: &mut App) {
    let title = tf("signin.needs", &[("name", needs.name())]);
    let Some((_, command)) = needs.package.clone() else { return toast::error(cx, title) };
    let command = SharedString::from(command);
    window.open_dialog(cx, move |dialog, window, cx| {
        let copied = command.clone();
        widgets::dialog(dialog, window, cx).w(px(420.)).title(title.clone()).child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px_3()
                        .py_2()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .text_sm()
                        .child(command.clone()),
                )
                .child(button("signin-needs-copy").label(t("signin.copy")).on_click(
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.to_string()));
                        toast::success(cx, t("signin.copied"));
                    },
                )),
        )
    });
}
