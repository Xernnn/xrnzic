//! Settings ▸ General ▸ For you: the playlists the mixes learn from, and bringing one in by its link.

use std::rc::Rc;

use gpui::{div, prelude::*, px, App, Context, Entity, Window};
use gpui_component::input::{Input, InputState};
use gpui_component::Disableable as _;
use innertube::BrowseItem;
use limusic_core::foryou;
use limusic_core::state::{is_mix, ON_REPEAT_ID};

use super::super::{nav, toast};
use super::rows::{self, Row, Section};
use super::{redraw, Settings};
use crate::i18n::{t, tf};
use crate::theme;

pub(super) struct Form {
    open: bool,
    link: Entity<InputState>,
    adding: bool,
}

impl Form {
    pub fn new(window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let link = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://music.youtube.com/playlist?list=")
        });
        Form { open: false, link, adding: false }
    }

    pub fn typing(&self, window: &Window, cx: &App) -> bool {
        gpui::Focusable::focus_handle(self.link.read(cx), cx).is_focused(window)
    }
}

/// The picks once `id` is switched `on` or off. `own` are the ones that count while none is picked:
/// back to exactly those is no pick at all, so a playlist made later counts too.
fn picked(taste: &[String], own: &[String], id: &str, on: bool) -> Vec<String> {
    let mut now = if taste.is_empty() { own.to_vec() } else { taste.to_vec() };
    now.retain(|i| i != id);
    if on {
        now.push(id.to_owned());
    }
    let all_own = now.len() == own.len() && own.iter().all(|i| now.contains(i));
    if all_own {
        now.clear();
    }
    now
}

/// The playlists that can count as taste. Hidden ones are here too: hiding is only out of sight.
fn lists(playlists: &[BrowseItem]) -> Vec<BrowseItem> {
    let made = |p: &&BrowseItem| p.id != ON_REPEAT_ID && !is_mix(Some(&p.id));
    playlists.iter().filter(made).cloned().collect()
}

impl Settings {
    pub(super) fn foryou(&self, cx: &mut Context<Self>) -> Section {
        let me = foryou::me(&self.state);
        let lists = lists(&cx.global::<nav::Ui>().library.read(cx).playlists);
        let own: Vec<String> =
            lists.iter().filter(|p| foryou::is_own(p, &me)).map(|p| p.id.clone()).collect();
        let taste = foryou::taste(&self.state.db);
        let label = match taste.len() {
            0 => t("foryou.all"),
            n => tf("foryou.picked", &[("count", &n.to_string())]),
        };
        let view = cx.entity().downgrade();
        let choose = rows::outline("foryou-taste", label, move |_, _, cx| {
            let _ = view.update(cx, |s, cx| {
                s.foryou.open = !s.foryou.open;
                cx.notify();
            });
        });
        let mut picks = Row::new("foryou.taste").control(choose);
        if self.foryou.open {
            let lines = lists.into_iter().enumerate().map(|(i, p)| {
                let on = if taste.is_empty() { own.contains(&p.id) } else { taste.contains(&p.id) };
                let (st, view) = (self.state.clone(), cx.entity().downgrade());
                let (taste, own, id) = (taste.clone(), own.clone(), p.id.clone());
                let set = Rc::new(move |on: bool, cx: &mut App| {
                    foryou::set_taste(&st.db, &picked(&taste, &own, &id, on));
                    redraw(&view, cx);
                });
                let tap = set.clone();
                let name = div().id(("foryou-name", i)).on_click(move |_, _, cx| tap(!on, cx));
                let switch = rows::switch(("foryou-pick", i), on, move |on, _, cx| set(on, cx));
                rows::inset(cx)
                    .child(name.flex_1().min_w_0().truncate().text_xs().child(p.title.clone()))
                    .child(switch)
            });
            picks = picks.below(div().flex().flex_col().gap_2().children(lines));
        }
        let view = cx.entity().downgrade();
        let enter = view.clone();
        let link = div()
            .flex()
            .gap_2()
            .child(
                div()
                    .w(px(300.))
                    .on_action(move |_: &gpui_component::input::Enter, window, cx| {
                        let _ = enter.update(cx, |s, cx| s.bring_in(window, cx));
                    })
                    .child(Input::new(&self.foryou.link).rounded(theme::radius_4xl())),
            )
            .child(
                rows::outline("foryou-add", t("common.add"), move |_, window, cx: &mut App| {
                    let _ = view.update(cx, |s, cx| s.bring_in(window, cx));
                })
                .disabled(self.foryou.adding)
                .h_9(),
            );
        Section::new("foryou.title", vec![picks, Row::new("foryou.link").control(link).wraps()])
    }

    /// Copies the playlist the field links to.
    fn bring_in(&mut self, window: &Window, cx: &mut Context<Self>) {
        let link = self.foryou.link.read(cx).value().trim().to_owned();
        if link.is_empty() || self.foryou.adding {
            return;
        }
        self.foryou.adding = true;
        cx.notify();
        let (st, window) = (self.state.clone(), window.window_handle());
        let job = async move { foryou::bring_in(&st, &link).await };
        nav::fetch(cx, job, move |this, came, cx| {
            this.foryou.adding = false;
            match came {
                Ok(()) => {
                    super::super::foryou::kept_one(cx);
                    let link = this.foryou.link.clone();
                    let _ = window.update(cx, |_, window, cx| {
                        link.update(cx, |l, cx| l.set_value("", window, cx))
                    });
                }
                Err(e) => toast::error(cx, e),
            }
            cx.notify();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{lists, picked};
    use innertube::BrowseItem;
    use limusic_core::{db::Db, foryou};

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn picking_starts_from_the_listeners_own() {
        let own = ids(&["a", "b"]);
        assert_eq!(picked(&[], &own, "a", false), ["b"]);
        assert_eq!(picked(&[], &own, "c", true), ["a", "b", "c"]);
        assert_eq!(picked(&ids(&["b"]), &own, "c", true), ["b", "c"]);
    }

    #[test]
    fn a_hidden_playlist_still_counts() {
        let card = |id: &str| -> BrowseItem {
            serde_json::from_value(serde_json::json!({
                "kind": "playlist", "id": id, "title": "Mine", "subtitle": "Alex", "thumbnail": null,
                "duration": null, "albumId": null, "playCount": null,
            }))
            .unwrap()
        };
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        let mine = card("VLPLtaste-test");
        crate::hiding::set_one(&db, &mine, true);
        assert!(crate::model::hidden(&mine.id));
        let left = lists(&[mine.clone(), card("VLRDMM"), card("LIMUSIC_ON_REPEAT")]);
        assert_eq!(left.iter().map(|p| &*p.id).collect::<Vec<_>>(), [&*mine.id]);
        assert!(foryou::is_own(&left[0], "Alex"));
        crate::hiding::set_one(&db, &mine, false);
    }

    #[test]
    fn back_to_all_of_them_is_no_pick() {
        let own = ids(&["a", "b"]);
        assert!(picked(&ids(&["b"]), &own, "a", true).is_empty());
        assert!(picked(&ids(&["b"]), &own, "b", false).is_empty());
    }
}
