//! "What song is this?" (`limusic_core::recognise`): a button in the title bar and its dialog.

use gpui::{
    div, prelude::*, px, Anchor, AnyElement, App, Context, FontWeight, MouseButton, SharedString,
    Subscription, Window,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::DropdownMenu as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, WindowExt as _};
use innertube::SongItem;
use limusic_core::recognise::{self, Found, Source, Trouble};

use super::tracks::{self, Hi};
use super::widgets::{self, button, cover, icon};
use super::{cards, motion, nav};
use crate::i18n::t;
use crate::theme;

const WIDTH: f32 = 440.;
/// Of what YouTube Music has for a song: the match, and a few in case it isn't.
const SHOWN: usize = 5;

pub(super) fn title_button() -> impl IntoElement {
    motion::hovered("title-recognise", move |h, _, cx| {
        let theme = cx.theme();
        let fg = motion::mix(theme.muted_foreground, theme.foreground, h.t);
        let el = div()
            .id("title-recognise")
            .w_8()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.accent.opacity(h.t))
            .cursor_pointer()
            .tooltip(|window, cx| Tooltip::new(t("recognise.title")).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, window, cx| open(window, cx))
            .child(icon("Mic01Icon").size(px(16.)).text_color(fg));
        h.track(el).into_any_element()
    })
}

fn open(window: &mut Window, cx: &mut App) {
    let nav = cx.global::<nav::Ui>().nav.clone();
    let board = cx.new(|cx| Board {
        turn: 0,
        listening: false,
        got: None,
        before: recognise::found(&nav::state(cx).db),
        // "Go to album" in a song's menu: the page is what they want to see now.
        _nav: cx.observe_in(&nav, window, |_, _, window, cx| window.close_dialog(cx)),
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        widgets::dialog(dialog, window, cx)
            .w(px(WIDTH))
            .title(t("recognise.title"))
            .child(board.clone())
    });
}

struct Board {
    /// Goes up with every start and stop: an answer to an older one is let go.
    turn: u64,
    listening: bool,
    got: Option<Result<Found, Trouble>>,
    /// Found before, newest first.
    before: Vec<SongItem>,
    _nav: Subscription,
}

/// Closed: nothing listens any more.
impl Drop for Board {
    fn drop(&mut self) {
        if self.listening {
            recognise::stop();
        }
    }
}

impl Board {
    fn listen(&mut self, source: Source, cx: &mut Context<Self>) {
        self.turn += 1;
        self.listening = true;
        self.got = None;
        let (turn, st) = (self.turn, nav::state(cx));
        nav::fetch(
            cx,
            async move { recognise::listen(&st, source).await },
            move |this, got, cx| {
                if this.turn == turn {
                    this.listening = false;
                    this.got = Some(got);
                    cx.notify();
                }
            },
        );
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.turn += 1;
        self.listening = false;
        recognise::stop();
        cx.notify();
    }

    fn controls(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.listening {
            return button("recognise-stop")
                .outline()
                .icon(Icon::new(Hi("AudioLinesIcon")))
                .label(t("recognise.stop"))
                .w_full()
                .h(px(44.))
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                .into_any_element();
        }
        let from = |id: &'static str, glyph: &'static str, label: &str, source: Source| {
            button(id)
                .map(|b| if source == Source::Microphone { b.primary() } else { b.outline() })
                .icon(Icon::new(Hi(glyph)))
                .label(t(label))
                .flex_1()
                .h(px(44.))
                .on_click(cx.listener(move |this, _, _, cx| this.listen(source, cx)))
        };
        div()
            .flex()
            .gap_2()
            .child(from("recognise-mic", "Mic01Icon", "recognise.mic", Source::Microphone))
            .child(from("recognise-pc", "ComputerIcon", "recognise.computer", Source::Computer))
            .into_any_element()
    }
}

fn line(text: String, cx: &App) -> AnyElement {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text).into_any_element()
}

/// A song in the dialog: a click plays it, the ⋮ is every row's.
fn row(id: String, song: &SongItem, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (played, asked) = (song.clone(), song.clone());
    div()
        .id(SharedString::from(id.clone()))
        .w_full()
        .p_2()
        .flex()
        .items_center()
        .gap_3()
        .rounded(theme::radius_lg())
        .cursor_pointer()
        .hover(|d| d.bg(theme.accent))
        .on_click(move |_, window, cx| {
            window.close_dialog(cx);
            cards::play_song(played.clone(), cx);
        })
        .child(cover(song, 40., theme::radius_md(), 120, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(song.title.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(song.artists.clone()),
                ),
        )
        .child(
            // The guard is around the button, not on it: the menu opens on the same press.
            div()
                .flex_none()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    button(SharedString::from(format!("{id}-more")))
                        .ghost()
                        .icon(Icon::new(Hi("MoreVerticalIcon")))
                        .size(px(32.))
                        .dropdown_menu_with_anchor(Anchor::TopRight, move |m, window, cx| {
                            tracks::track_menu(m, &asked, tracks::From::List, window, cx)
                        }),
                ),
        )
        .into_any_element()
}

impl Render for Board {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let controls = self.controls(cx);
        let rows = |key: &str, songs: &[SongItem], cx: &App| -> Vec<AnyElement> {
            let row = |(i, s): (usize, &SongItem)| row(format!("recognise-{key}-{i}"), s, cx);
            songs.iter().enumerate().map(row).collect()
        };
        let body = match &self.got {
            Some(Ok(found)) if found.songs.is_empty() => {
                vec![line(format!("{} · {}", found.title, found.artist), cx)]
            }
            Some(Ok(found)) => rows("got", &found.songs[..found.songs.len().min(SHOWN)], cx),
            Some(Err(trouble)) => {
                let key = match trouble {
                    Trouble::Stopped | Trouble::Unknown => "recognise.unknown",
                    Trouble::Silent => "recognise.silent",
                    Trouble::NoRecorder => "recognise.no_recorder",
                    Trouble::Unreachable => "recognise.unreachable",
                };
                vec![line(t(key), cx)]
            }
            None => rows("before", &self.before, cx),
        };
        let list = (!body.is_empty()).then(|| {
            div()
                .id("recognise-list")
                .flex()
                .flex_col()
                .max_h(px(360.))
                .overflow_y_scroll()
                .children(body)
        });
        div().flex().flex_col().gap_4().child(controls).children(list)
    }
}
