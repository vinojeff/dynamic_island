use super::{
    CARD_HEIGHT, CARD_RADIUS, CARD_WIDTH, IslandState, LINE_HEIGHT, LINE_RADIUS, LINE_WIDTH,
    PILL_HEIGHT, PILL_WIDTH, SHADOW_RAISED, SHADOW_REST,
};

/// Morph duration in milliseconds. The easing curve is applied by the view.
pub const MORPH_MS: u64 = 520;

/// Demo tracks cycled by the previous and next controls.
pub const TRACKS: [&str; 3] = ["Midnight Drive", "Glass House", "North Shore"];

/// Width, height, radius, shadow blur, and detail opacity at one morph position.
///
/// `progress` is `0.0` for the pill and `1.0` for the card. Values outside that
/// range are clamped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Morph {
    /// Interpolated width.
    pub width: f32,
    /// Interpolated height.
    pub height: f32,
    /// Corner radius. The pill uses half its height.
    pub radius: f32,
    /// Shadow blur radius.
    pub shadow: f32,
    /// Opacity of the expanded controls. The pill content uses `1.0 - detail`.
    pub detail: f32,
}

/// The resting shape of one state. `Card` is fully open; the others are closed.
#[must_use]
pub fn resting(state: IslandState) -> Morph {
    match state {
        IslandState::Line => line_morph(0.0),
        IslandState::Capsule => morph(0.0),
        IslandState::Card => morph(1.0),
    }
}

/// Line at `0.0`, capsule at `1.0`. The view supplies an eased progress.
///
/// Width moves from the full stage down to the capsule. Height grows down from
/// the top edge. Detail stays at `0.0` because this exchange never opens the card.
#[must_use]
pub fn line_morph(progress: f32) -> Morph {
    let progress = progress.clamp(0.0, 1.0);
    Morph {
        width: LINE_WIDTH + (PILL_WIDTH - LINE_WIDTH) * progress,
        height: LINE_HEIGHT + (PILL_HEIGHT - LINE_HEIGHT) * progress,
        radius: LINE_RADIUS + (PILL_HEIGHT / 2.0 - LINE_RADIUS) * progress,
        shadow: SHADOW_REST * progress,
        detail: 0.0,
    }
}

/// Linear interpolation used by the morph. The view supplies an eased progress.
#[must_use]
pub fn morph(progress: f32) -> Morph {
    let progress = progress.clamp(0.0, 1.0);
    let width = PILL_WIDTH + (CARD_WIDTH - PILL_WIDTH) * progress;
    let height = PILL_HEIGHT + (CARD_HEIGHT - PILL_HEIGHT) * progress;
    let radius = (PILL_HEIGHT / 2.0) + (CARD_RADIUS - PILL_HEIGHT / 2.0) * progress;
    let shadow = SHADOW_REST + (SHADOW_RAISED - SHADOW_REST) * progress;
    Morph {
        width,
        height,
        radius,
        shadow,
        detail: progress,
    }
}

/// The next demo track, wrapping after the last one.
#[must_use]
pub const fn next_track(index: usize) -> usize {
    if TRACKS.is_empty() {
        return 0;
    }
    (index.saturating_add(1)) % TRACKS.len()
}

/// The previous demo track, wrapping before the first one.
#[must_use]
pub const fn previous_track(index: usize) -> usize {
    if TRACKS.is_empty() {
        return 0;
    }
    if index == 0 {
        TRACKS.len() - 1
    } else {
        index - 1
    }
}
