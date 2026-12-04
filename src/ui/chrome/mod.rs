//! Paint the shell. No hook, no tray, no endpoint, no state change.
//!
//! [`paint`] is the only entry. `IslandView::paint_motion` has already built
//! the listeners (`toggle`, transport, mute, page chevrons, seek) and a
//! [`Face`] snapshot. From here:
//!
//! 1. The capsule title is the toast marquee, else [`media_title`] for the
//!    current tab (track line, or the performance capsule line).
//! 2. Line and capsule paint the compact row. Card paint goes to [`card_body`].
//! 3. [`card_body`] shows [`notice_page`] whenever a toast is the head. That
//!    page has no chevrons and no slide: [`IslandView::turn_page`] already
//!    refuses while a head exists.
//! 4. Otherwise [`expanded_body`] lays the media page and the performance page
//!    side by side and translates by `page_slide` (0 = media, 1 = performance)
//!    across [`rustedge::island::CARD_WIDTH`]. The two chevrons stay faint
//!    until the pointer is over them.
//!
//! The volume overlay is a sibling of the pill, shown only while
//! `volume_visible` (`volume::OVERLAY_HOLD`, 1500ms after the last accepted
//! wheel step).

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt, App, Bounds, ContentMask, Font, FontStyle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point,
    SharedString, Styled, StyledImage, TextRun, Window, div, hsla, point, prelude::FluentBuilder,
    px, rgb,
};

use rustedge::island::{self, IslandState, Tab};
use rustedge::media;
use rustedge::notice::{self, Notice};
use rustedge::perf::{self, PerfHistory};
use rustedge::volume::{self as volume_api, VolumeState};

use crate::ui::media_page::{CardClicks, MediaPaint, bars, controls, media_page};
use crate::ui::perf_page;
use crate::ui::theme;
use crate::ui::view::{Click, Face, millis_now};

mod capsule;
mod card;
mod line;
mod volume;

use capsule::{CapsuleEnds, compact_row};
use card::{CardPaint, card_body};
use line::line_glass;
use volume::{bt_notice_row, volume_overlay};

fn media_title(tab: Tab, media_line: &str, history: &PerfHistory) -> String {
    match tab {
        Tab::Media => media_line.to_owned(),
        Tab::Perf => perf::capsule_line(history),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint<T, P, L, N, M>(
    face: &Face,
    clicks: &CardClicks,
    window: &Window,
    toggle: T,
    previous: P,
    play: L,
    next: N,
    mute: M,
    page_prev: Click,
    page_next: Click,
    arrow_hot: Option<bool>,
) -> gpui_kit::Div
where
    T: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    P: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    L: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    N: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    M: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
{
    let Face {
        shape, playing, tab, volume, volume_visible, bt_notice, state, notice, badge, media_line,
        media_playing, cover, progress, position_secs, duration_secs, track_hot, album_line,
        transport, modes, sessions, seekable, sessions_open, perf, page_slide, lens_refracted,
    } = face.clone();
    let title = match notice.as_ref() {
        Some(item) => notice::marquee_text(item),
        None => media_title(tab, &media_line, &perf),
    };
    let page_prev = Rc::new(page_prev);
    let page_next = Rc::new(page_next);
    let playing = if tab == Tab::Media { media_playing } else { playing };
    let ink = rgb(theme::INK);
    // The tucked line paints its own tapered glass lens instead of the shell.
    if shape.height < 12.0 {
        return line_glass(shape.width);
    }
    let body = div()
        .flex_1()
        .w_full()
        .relative()
        .when(state == IslandState::Capsule || state == IslandState::Card, |body| {
            body.cursor_pointer().on_mouse_down(MouseButton::Left, toggle)
        })
        .when(state != IslandState::Card, |body| {
            if bt_notice && notice.is_none() && volume.available {
                body.child(bt_notice_row(volume, mute))
            } else if volume_visible && volume.available {
                body.child(volume_overlay(volume, mute))
            } else {
                body.child(compact_row(playing, &title, tab, cover.clone(), 1.0, CapsuleEnds {
                    hot: arrow_hot,
                    previous: Rc::clone(&page_prev),
                    next: Rc::clone(&page_next),
                }, window))
            }
        })
        .when(state == IslandState::Card, |body| {
            body.child(card_body(CardPaint {
                title: title.as_str(),
                tab,
                notice: notice.as_ref(),
                badge,
                cover: cover.clone(),
                progress,
                position_secs,
                duration_secs,
                track_hot,
                album_line: album_line.clone(),
                modes,
                sessions: sessions.clone(),
                seekable,
                sessions_open,
                opacity: shape.detail.clamp(0.0, 1.0),
                clicks,
                perf,
                page_slide,
                arrow_hot,
                page_prev: Rc::clone(&page_prev),
                page_next: Rc::clone(&page_next),
            }))
        });

    // The liquid-glass shell: backdrop optics first (they sit under the body),
    // then the body, then the transport row for the media card.
    let shell = div()
        .w(px(shape.width))
        .h(px(shape.height))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(shape.radius))
        .text_color(ink)
        .when(state != IslandState::Line, |shell| {
            shell
                .shadow(crate::ui::material::shell_shadows())
                .children(crate::ui::material::layers(shape.radius, lens_refracted))
        })
        .child(body);

    if state == IslandState::Card && tab == Tab::Media {
        shell.child(controls(playing, transport, previous, play, next))
    } else {
        shell
    }
}

/// Which title-row arrow contains a stage-local point. `Some(true)` is the right arrow.
///
/// `shell_width` is the shape on screen, so the capsule and the card share the test.
pub(super) fn page_arrow_at(x: f32, y: f32, state: IslandState, shell_width: f32) -> Option<bool> {
    if state == IslandState::Line || !(0.0..=28.0).contains(&y) {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let left = (island::STAGE_WIDTH as f32 - shell_width) / 2.0;
    let on_left = (left..=left + 28.0).contains(&x);
    let right = left + shell_width - 28.0;
    let on_right = (right..=right + 28.0).contains(&x);
    if on_left { Some(false) } else if on_right { Some(true) } else { None }
}

