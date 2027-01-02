//! The playing track's chapters on every seek bar (#852): a gap where each starts and its title
//! under the pointer, in the player bar, theater and the mini player, Material You's wave included.
//! The list is `limusic_core::chapters`'s, asked for once a long track plays, and kept for the run.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, relative, AnyElement, App, Entity, FontWeight, Global, Hsla, Window,
};
use gpui_component::slider::SliderState;
use gpui_component::tooltip::Tooltip;
use gpui_component::ActiveTheme as _;
use limusic_core::chapters::{self as core, Chapter};

use super::nav;
use super::widgets::{clock, range_cut};
use crate::model::{clock_secs, Playback};

#[derive(Default)]
struct Chapters {
    /// By track, those without any too: one played again asks nothing.
    known: HashMap<String, Rc<[Chapter]>>,
    asking: Option<String>,
}

struct Model(Entity<Chapters>);

impl Global for Model {}

pub(super) fn init(playback: &Entity<Playback>, cx: &mut App) {
    let model = cx.new(|cx| {
        cx.observe(playback, |this: &mut Chapters, pb, cx| {
            let pb = pb.read(cx);
            // The row's own length: the player's is still the last track's as a new one starts.
            let (Some(now), true) = (pb.now.as_ref().filter(|_| !pb.live), pb.playing) else {
                return;
            };
            let secs = now.duration.as_deref().and_then(clock_secs).unwrap_or(0.);
            let id = now.video_id.clone();
            if !limusic_core::listening::may_have_chapters(now.is_video, now.is_episode, secs)
                || this.known.contains_key(&id)
                || this.asking.as_ref() == Some(&id)
            {
                return;
            }
            this.asking = Some(id.clone());
            let (st, of) = (nav::state(cx), id.clone());
            let job = async move { core::of(&st, &of, secs).await };
            nav::fetch(cx, job, move |this, got, cx| {
                if let Some(list) = got {
                    this.known.insert(id, list.into());
                    cx.notify();
                }
            });
        })
        .detach();
        Chapters::default()
    });
    cx.set_global(Model(model));
}

/// Runs `f` when a list of chapters came in.
pub(super) fn observe<V: 'static>(
    cx: &mut gpui::Context<V>,
    f: impl Fn(&mut V, &mut gpui::Context<V>) + 'static,
) {
    let model = cx.global::<Model>().0.clone();
    cx.observe(&model, move |this, _, cx| f(this, cx)).detach();
}

/// What plays, its chapters and its length.
pub(super) fn now(cx: &App) -> Option<(Rc<[Chapter]>, f64)> {
    let pb = cx.global::<nav::Ui>().playback.read(cx);
    let list = cx.global::<Model>().0.read(cx).known.get(&pb.now.as_ref()?.video_id)?;
    (!list.is_empty() && pb.duration > 0.).then(|| (list.clone(), pb.duration))
}

/// Where a seek bar is cut, as shares of its length: the start of every chapter but the first.
pub(super) fn cuts(cx: &App) -> Vec<f32> {
    let Some((list, secs)) = now(cx) else { return Vec::new() };
    list.iter().skip(1).map(|c| (c.at / secs) as f32).filter(|at| *at < 1.).collect()
}

/// The range a seek bar draws ([`super::widgets::range_in`]), cut at the chapters.
pub(super) fn seek(
    id: &'static str,
    state: &Entity<SliderState>,
    disabled: bool,
    held: bool,
    thumb: bool,
    art: Option<Hsla>,
    cx: &App,
) -> AnyElement {
    let bar = range_cut(id, state, disabled, held, thumb, art, &cuts(cx), cx);
    // Material You's bar is thick as it is.
    let thick = (!crate::theme::extra(cx).material).then(|| {
        let theme = cx.theme();
        let rest = art.map_or(theme.muted, |_| gpui::white().opacity(0.35));
        (state.read(cx).percentage().end, art.unwrap_or(theme.primary), rest)
    });
    marked(bar, id, thick, cx)
}

thread_local! {
    /// The bar and the chapter under the pointer.
    static OVER: Cell<Option<(&'static str, usize)>> = const { Cell::new(None) };
}

/// A chapter's stretch of the bar, played up to `part` of it, twice as thick: it lies under the bar,
/// so the thumb is over both.
fn swollen(part: f32, fill: Hsla, rest: Hsla) -> AnyElement {
    let pill = |c: Hsla| div().absolute().top_0().left_0().h_full().rounded(px(3.)).bg(c);
    div()
        .absolute()
        .top(px(4.))
        .h(px(8.))
        .left(px(1.))
        .right(px(1.))
        .child(pill(rest).w_full())
        .when(part > 0., |d| d.child(pill(fill).w(relative(part))))
        .into_any_element()
}

/// `bar` with each chapter's title and start on hover. The strips lie over it and take no press: a
/// click seeks where it lands, as without them.
pub(super) fn titled(bar: AnyElement, cx: &App) -> AnyElement {
    marked(bar, "", None, cx)
}

/// [`titled`], with the chapter under the pointer thicker where `thick` says how far the bar is and
/// in which colours.
fn marked(
    bar: AnyElement,
    id: &'static str,
    thick: Option<(f32, Hsla, Hsla)>,
    cx: &App,
) -> AnyElement {
    let slot = div().relative().flex_1().min_w_0().h(px(16.)).flex();
    let Some((list, secs)) = now(cx) else { return slot.child(bar).into_any_element() };
    let speed = cx.global::<nav::Ui>().playback.read(cx).speed.max(0.01);
    let share = |at: f64| (at / secs).clamp(0., 1.) as f32;
    let place = |i: usize| {
        let from = share(list[i].at);
        (from, list.get(i + 1).map_or(1., |next| share(next.at)))
    };
    let over = OVER.get().filter(|(bar, i)| *bar == id && *i < list.len()).map(|(_, i)| i);
    let swell = thick.zip(over).map(|((pct, fill, rest), i)| {
        let (from, to) = place(i);
        let part = ((pct - from) / (to - from).max(f32::EPSILON)).clamp(0., 1.);
        let at = div().absolute().top_0().h_full().left(relative(from)).w(relative(to - from));
        at.child(swollen(part, fill, rest))
    });
    let strips = list.iter().enumerate().map(|(i, c)| {
        let (from, to) = place(i);
        // The time as the bar tells it, at the chosen tempo.
        let (title, at) = (c.title.clone(), clock(c.at / speed));
        div()
            .id(("chapter", i))
            .absolute()
            .top_0()
            .h_full()
            .left(relative(from))
            .w(relative(to - from))
            .on_hover(move |on, window, _| {
                let here = Some((id, i));
                match *on {
                    true => OVER.set(here),
                    // The next one was entered already.
                    false if OVER.get() == here => OVER.set(None),
                    false => return,
                }
                window.refresh();
            })
            // Quick: the pointer is reading along the bar, not resting on a button.
            .tooltip_show_delay(Duration::from_millis(100))
            .tooltip(move |window, cx| {
                let (title, at) = (title.clone(), at.clone());
                let says = move |_: &mut Window, cx: &mut App| {
                    let muted = cx.theme().muted_foreground;
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(div().font_weight(FontWeight::MEDIUM).child(title.clone()))
                        .child(div().text_xs().text_color(muted).child(at.clone()))
                };
                Tooltip::element(says).build(window, cx)
            })
    });
    slot.children(swell).child(bar).children(strips).into_any_element()
}
