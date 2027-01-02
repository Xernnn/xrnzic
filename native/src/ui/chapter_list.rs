//! The chapter being played, under the names in the player, and the list it opens: when each starts,
//! its name and how long it is, those heard dimmed and the one playing with how far it is.

use std::rc::Rc;

use gpui::{div, prelude::*, px, relative, Anchor, AnyElement, App, Context, Entity, FontWeight};
use gpui::{point, Global, ScrollHandle, Window};
use gpui_component::button::ButtonVariants as _;
use gpui_component::popover::{Popover, PopoverState};
use gpui_component::ActiveTheme as _;
use limusic_core::chapters::Chapter;

use super::listening::{jumped, seek};
use super::widgets::{button, clock, ghost, icon};
use super::{chapters, motion};
use crate::model::{Playback, Tick};
use crate::theme;

const PANEL_W: f32 = 400.;
const ROW_H: f32 = 40.;
/// So many rows are in sight at once.
const IN_SIGHT: f32 = 9.5;
/// How many of those heard are in sight above the one playing when the list opens.
const ABOVE: usize = 3;
/// The list's padding.
const PAD: f32 = 6.;

struct Playing {
    playback: Entity<Playback>,
    /// The song, and the chapter it is in.
    at: Option<(String, usize)>,
    open: bool,
    scroll: ScrollHandle,
}

struct Line(Entity<Playing>);
impl Global for Line {}

pub(super) fn init(playback: &Entity<Playback>, cx: &mut App) {
    let line = cx.new(|cx| {
        cx.observe(playback, |this: &mut Playing, _, cx| this.follow(cx)).detach();
        // Where it plays comes as an event of its own, several times a second.
        cx.subscribe(playback, |this: &mut Playing, _, _: &Tick, cx| this.follow(cx)).detach();
        chapters::observe(cx, |this: &mut Playing, cx| this.follow(cx));
        let scroll = ScrollHandle::new();
        Playing { playback: playback.clone(), at: None, open: false, scroll }
    });
    cx.set_global(Line(line));
}

/// The height the line takes under the names, for a view that fits its picture to what is left.
pub(super) fn room(cx: &App) -> f32 {
    if chapters::now(cx).is_some() {
        30.
    } else {
        0.
    }
}

pub(super) fn chapter(cx: &App) -> AnyElement {
    cx.global::<Line>().0.clone().into_any_element()
}

/// Which chapter `secs` is in. The first starts at 0:00.
fn within(list: &[Chapter], secs: f64) -> Option<usize> {
    list.iter().rposition(|c| secs >= c.at)
}

/// Where a chapter ends: where the next begins, and the last with the whole.
fn end(list: &[Chapter], i: usize, whole: f64) -> f64 {
    list.get(i + 1).map_or(whole, |next| next.at).max(list[i].at)
}

/// How far the list of `rows` is scrolled down when it opens at chapter `at`.
fn top(at: usize, rows: usize) -> f32 {
    let most = (rows as f32 - IN_SIGHT) * ROW_H + 2. * PAD;
    (at.saturating_sub(ABOVE) as f32 * ROW_H).min(most).max(0.)
}

/// How much of a chapter is played.
fn heard(list: &[Chapter], i: usize, secs: f64, whole: f64) -> f32 {
    let (from, to) = (list[i].at, end(list, i, whole));
    if to > from {
        ((secs - from) / (to - from)).clamp(0., 1.) as f32
    } else {
        0.
    }
}

impl Playing {
    fn follow(&mut self, cx: &mut Context<Self>) {
        let pb = self.playback.read(cx);
        let at = chapters::now(cx).and_then(|(list, _)| {
            Some((pb.now.as_ref()?.video_id.clone(), within(&list, pb.song_secs())?))
        });
        // Open, it shows how far the chapter is.
        if at != self.at || self.open {
            self.at = at;
            cx.notify();
        }
    }
}

impl Render for Playing {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = chapters::now(cx).zip(self.at.as_ref().map(|(_, i)| *i));
        let Some(((list, whole), at)) = now.filter(|((list, _), at)| *at < list.len()) else {
            return div();
        };
        let muted = cx.theme().muted_foreground;
        let face = button("np-chapter").custom(ghost(muted, cx)).h(px(28.)).px_2().max_w_full();
        let face = face.child(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(div().flex_none().text_xs().child(format!("{}/{}", at + 1, list.len())))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(cx.theme().foreground)
                        .child(list[at].title.clone()),
                )
                .child(icon("ArrowDown01Icon").size(px(14.)).flex_none().text_color(muted)),
        );
        let (page, open, scroll) = (cx.entity(), cx.entity(), self.scroll.clone());
        let rows = list.len();
        // Its text in line with the names over it, the button's padding hanging out.
        div().mt_0p5().mx(px(-8.)).min_w_0().flex().child(
            Popover::new("np-chapters")
                .anchor(Anchor::BottomLeft)
                .offset(px(6.))
                .trigger(face)
                .w(px(PANEL_W))
                .p_0()
                .rounded(theme::radius_xl())
                .on_open_change(move |on, _, cx| {
                    open.update(cx, |this, cx| {
                        this.open = *on;
                        this.scroll.set_offset(point(px(0.), px(-top(at, rows))));
                        cx.notify();
                    });
                })
                .content(move |_, _, cx| {
                    let playback = page.read(cx).playback.clone();
                    let secs = playback.read(cx).song_secs();
                    let at = within(&list, secs).unwrap_or(0);
                    let pop = cx.entity();
                    div()
                        .id("np-chapters-list")
                        .p(px(PAD))
                        .max_h(px(ROW_H * IN_SIGHT))
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .children((0..list.len()).map(|i| {
                            let heard = (i == at).then(|| heard(&list, i, secs, whole));
                            row(list.clone(), i, i < at, heard, whole, &playback, &pop, cx)
                        }))
                }),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn row(
    list: Rc<[Chapter]>,
    i: usize,
    past: bool,
    heard: Option<f32>,
    whole: f64,
    playback: &Entity<Playback>,
    pop: &Entity<PopoverState>,
    cx: &App,
) -> AnyElement {
    let speed = playback.read(cx).speed.max(0.01);
    let (playback, pop) = (playback.clone(), pop.clone());
    motion::hovered(("np-chapter-row", i), move |hover, _, cx| {
        let theme = cx.theme();
        let (fg, muted, primary) = (theme.foreground, theme.muted_foreground, theme.primary);
        let c = &list[i];
        let long = clock((end(&list, i, whole) - c.at) / speed);
        let (playback, pop, to) = (playback.clone(), pop.clone(), c.at);
        let figure = |text: String| div().flex_none().text_xs().text_color(muted).child(text);
        let el = div()
            .id(("np-chapter-row", i))
            .relative()
            .h(px(ROW_H))
            .px_2()
            .flex()
            .items_center()
            .gap_3()
            .rounded(theme::radius_lg())
            .bg(theme.accent.opacity(if heard.is_some() { 1. } else { hover.t }))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                jumped(&playback, to, cx);
                seek(&playback, to, cx);
                pop.update(cx, |p, cx| p.dismiss(window, cx));
            })
            .child(figure(clock(c.at / speed)).w(px(52.)).flex().justify_end())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .when(heard.is_some(), |d| d.font_weight(FontWeight::SEMIBOLD))
                    .text_color(fg)
                    .child(c.title.clone()),
            )
            .child(figure(long))
            .when(past, |d| d.opacity(0.5 + 0.5 * hover.t))
            .children(heard.map(|share| {
                div()
                    .absolute()
                    .left_2()
                    .right_2()
                    .bottom_0()
                    .h(px(2.))
                    .rounded_full()
                    .bg(primary.opacity(0.2))
                    .child(div().h_full().w(relative(share)).rounded_full().bg(primary))
            }));
        hover.track(el).into_any_element()
    })
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{end, heard, top, within, Chapter, IN_SIGHT, PAD, ROW_H};

    fn list(at: &[f64]) -> Vec<Chapter> {
        at.iter().map(|at| Chapter { at: *at, title: String::new() }).collect()
    }

    #[test]
    fn a_place_is_in_the_chapter_begun_last() {
        let list = list(&[0., 60., 300.]);
        let at = |secs| within(&list, secs);
        assert_eq!([at(0.), at(59.9), at(60.), at(9999.)], [Some(0), Some(0), Some(1), Some(2)]);
        assert_eq!(within(&[], 5.), None);
    }

    #[test]
    fn a_chapter_ends_where_the_next_begins() {
        let list = list(&[0., 60., 300.]);
        assert_eq!(
            [end(&list, 0, 400.), end(&list, 1, 400.), end(&list, 2, 400.)],
            [60., 300., 400.]
        );
        assert_eq!([heard(&list, 1, 120., 400.), heard(&list, 1, 999., 400.)], [0.25, 1.]);
        assert_eq!(heard(&list, 1, 0., 400.), 0.);
        // The player says a shorter length than the chapters run.
        assert_eq!((end(&list, 2, 200.), heard(&list, 2, 310., 200.)), (300., 0.));
    }

    #[test]
    fn the_list_opens_at_the_chapter_playing() {
        assert_eq!([top(0, 30), top(3, 30), top(5, 30)], [0., 0., 2. * ROW_H]);
        // At its end, and with all of it in sight.
        assert_eq!(top(29, 30), (30. - IN_SIGHT) * ROW_H + 2. * PAD);
        assert_eq!(top(4, 5), 0.);
    }
}
