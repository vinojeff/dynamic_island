/// Screen rectangle for the overlay window, in logical pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IslandFrame {
    /// Left edge, from the display origin.
    pub x: i32,
    /// Top edge, from the display origin.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// Fixed overlay window width. The pill morphs inside it.
pub const STAGE_WIDTH: u32 = 420;

/// Fixed overlay window height.
pub const STAGE_HEIGHT: u32 = 360;

/// Gap between the top of the display and the overlay window.
///
/// The line is the top of the window, so this stays 0. A positive inset paints
/// the line below the screen edge.
pub const STAGE_TOP: u32 = 0;

/// Collapsed pill width.
pub const PILL_WIDTH: f32 = 220.0;

/// Width of the tucked line. It spans the stage.
pub const LINE_WIDTH: f32 = 420.0;

/// Thickness of the tucked line at its center. The ends taper to
/// [`LINE_TIP_HEIGHT`].
pub const LINE_HEIGHT: f32 = 6.0;

/// Thickness of the tucked line at its two ends.
pub const LINE_TIP_HEIGHT: f32 = 0.9;

/// Corner radius of the tucked line.
pub const LINE_RADIUS: f32 = LINE_HEIGHT / 2.0;

/// How far below the tucked line the pointer still counts as hovering it.
///
/// The line is 6px thick, so most of this is margin below it: the pointer does
/// not have to be pressed against the screen edge. Deepening it widens the
/// strip at the top of the screen that the dock claims while it is tucked.
pub const LINE_HOVER_DEPTH: f32 = 24.0;

/// How far below the window's top edge the pointer still counts as hovering the capsule.
pub const HOVER_DEPTH: f32 = 80.0;

/// Half the capsule width, measured from the stage center.
pub const HOVER_HALF_WIDTH: f32 = PILL_WIDTH / 2.0;

/// How long a pointer must stay outside the hover zone before the capsule tucks.
pub const HOVER_LEAVE_MS: u64 = 100;

/// How long the pointer must stay off the card before it folds back into the capsule.
pub const CARD_IDLE_MS: u64 = 2_000;

/// Duration of the line and capsule exchange.
pub const TUCK_MS: u64 = 280;

/// Collapsed pill height.
pub const PILL_HEIGHT: f32 = 56.0;

/// Expanded card width.
pub const CARD_WIDTH: f32 = 420.0;

/// Expanded card height. Media and performance share it, so a page change
/// never resizes the shell.
pub const CARD_HEIGHT: f32 = 288.0;

/// Expanded card corner radius.
pub const CARD_RADIUS: f32 = 24.0;

/// Shadow blur at rest.
pub const SHADOW_REST: f32 = 12.0;

/// Shadow blur when the card is open.
pub const SHADOW_RAISED: f32 = 40.0;

/// Card padding on each side of the media page.
const SEEK_PAD: f32 = 20.0;
/// Cover art width on the media page.
const SEEK_ART: f32 = 96.0;
/// Gap between the cover and the seek column.
const SEEK_GAP: f32 = 16.0;

/// Pixel width of the seek column: card minus padding, cover, and gap.
#[must_use]
pub fn seek_column_px() -> f32 {
    let track = CARD_WIDTH - SEEK_PAD * 2.0 - SEEK_ART - SEEK_GAP;
    track.max(0.0)
}

/// White scrub thumb, in logical pixels. Hidden when the session cannot seek.
pub const SEEK_THUMB: f32 = 8.0;

/// Session button, card-local. The painted mark owns the click.
pub const SESSION_MARK_X: f32 = 374.0;
/// Session button top. The media page starts at [`SEEK_PAD`].
pub const SESSION_MARK_Y: f32 = SEEK_PAD;
/// Session button size.
pub const SESSION_MARK_W: f32 = 28.0;
/// Session button size.
pub const SESSION_MARK_H: f32 = 22.0;

/// Card-local x of the seek column. The card is centered on the stage.
#[must_use]
pub fn seek_origin_x() -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let card_left = (STAGE_WIDTH as f32 - CARD_WIDTH) / 2.0;
    card_left + SEEK_PAD + SEEK_ART + SEEK_GAP
}

/// Fraction of the track under a stage-local pointer. Clamped to `0.0..=1.0`.
#[must_use]
pub fn seek_fraction(stage_x: f32) -> f32 {
    let width = seek_column_px();
    if width <= f32::EPSILON {
        return 0.0;
    }
    let fraction = (stage_x - seek_origin_x()) / width;
    if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 }
}

/// The pointer is over the progress column, and the session can seek.
///
/// `stage_y` is unused: the painted bar owns the vertical hit. This only
/// answers whether a window-local x is inside the column.
#[must_use]
pub fn over_seek(stage_x: f32, stage_y: f32, seekable: bool) -> bool {
    let _ = stage_y;
    if !seekable {
        return false;
    }
    let origin = seek_origin_x();
    (origin..=origin + seek_column_px()).contains(&stage_x)
}

/// Opacity of a transport button the session will not accept.
pub const REFUSED_OPACITY: f32 = 0.4;

/// Pixel width of the filled part of the seek track.
///
/// The track is the column left beside the cover inside the card. A fraction
/// of the parent width does not resolve here: the column's width is content
/// sized, so the fill has to be an absolute length or it paints at zero and
/// the old fixed 220px fill runs past the card on a long track.
#[must_use]
pub fn seek_fill_px(progress: f32) -> f32 {
    let progress = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
    seek_column_px() * progress
}

/// Top-center frame of the fixed overlay on a display of `display_width`.
///
/// A zero-width display returns an empty frame.
#[must_use]
pub const fn stage_frame(display_width: u32) -> IslandFrame {
    if display_width == 0 {
        return IslandFrame {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
    }
    let x = (display_width as i64 - STAGE_WIDTH as i64) / 2;
    #[allow(clippy::cast_possible_truncation)]
    let x = x as i32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    let y = STAGE_TOP as i32;
    IslandFrame {
        x,
        y,
        width: STAGE_WIDTH,
        height: STAGE_HEIGHT,
    }
}

/// Horizontal span and top edge of one monitor, in physical pixels.
///
/// `right` is exclusive, so a half-past-the-edge center reads as one pixel
/// out of the band.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MonitorSpan {
    /// Left edge, inclusive.
    pub left: i32,
    /// Right edge, exclusive.
    pub right: i32,
    /// Top edge.
    pub top: i32,
}

/// Top edge for the overlay once a slide puts its horizontal center at
/// `center_x`.
///
/// Dragging is horizontal, and screens can be misaligned vertically, so the
/// center's current y takes no part: the monitor whose horizontal span holds
/// the center — otherwise the one whose edge is nearest to it — owns the top
/// line. Re-deriving on every slide gives the pass-over-half rule for free:
/// until the center crosses, the home screen still owns the top; after it
/// does, the new screen does, and dragging back restores the home screen.
/// `None` when `monitors` is empty; the caller keeps the current top then.
///
/// Ties keep the first span, which is the stable enumeration order, so a
/// center resting on an exact boundary cannot flicker between screens.
#[must_use]
pub fn slide_top(center_x: i32, monitors: &[MonitorSpan]) -> Option<i32> {
    let chosen = monitors
        .iter()
        .copied()
        .min_by_key(|span| slide_distance(*span, center_x))?;
    Some(chosen.top)
}

/// How far `center_x` sits outside `span`'s horizontal band.
///
/// Zero inside the band; a distance past whichever edge it left. The math
/// stays in `i64` because the difference wraps in `i32`,
/// `i32::MIN - i32::MAX`-range inputs being the general case it must survive.
pub(crate) fn slide_distance(span: MonitorSpan, center_x: i32) -> i64 {
    if center_x < span.left {
        i64::from(span.left) - i64::from(center_x)
    } else if center_x >= span.right {
        i64::from(center_x) - i64::from(span.right)
    } else {
        0
    }
}
