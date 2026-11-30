/// How many pixels a marquee edge takes to go from clear to solid.
/// One point six ems at the 13px capsule face.
const MARQUEE_FADE_PX: f32 = 1.6 * 13.0;

/// Per-glyph opacity for one frame, each in `0.0..=1.0`.
///
/// `positions` is each glyph's shaped `position.x`, in pixels, from one layout
/// of the whole line. `advances` is the distance from that glyph to the next,
/// or to the shaped line width for the last glyph. `offset_px` is how far the
/// line has moved left this frame. `visible_px` is the content box.
///
/// A line that fits the box is solid. A longer line fades wherever a glyph's
/// center sits inside either edge band. The center is `position.x + advance /
/// 2 - offset_px`: the same x the shaper gave the glyph, minus the scrolled
/// pixels. The offset and the glyph's index never color a glyph on their own.
/// Both bands stay on for the whole pass. There is no "near the start" or
/// "near the end" branch.
#[must_use]
pub fn marquee_alphas(positions: &[f32], advances: &[f32], offset_px: f32, visible_px: f32) -> Vec<f32> {
    let last = positions.last().copied().unwrap_or(0.0);
    let tail = advances.last().copied().unwrap_or(0.0);
    let width = if last.is_finite() && tail.is_finite() { last + tail } else { 0.0 };
    if positions.len() != advances.len() || !width.is_finite() || width <= visible_px {
        return vec![1.0; positions.len()];
    }
    positions
        .iter()
        .zip(advances)
        .map(|(position, advance)| {
            let position = if position.is_finite() { *position } else { 0.0 };
            let advance = if advance.is_finite() { advance.max(0.0) } else { 0.0 };
            let center = position + advance / 2.0 - offset_px;
            let from_left = (center / MARQUEE_FADE_PX).clamp(0.0, 1.0);
            let from_right = ((visible_px - center) / MARQUEE_FADE_PX).clamp(0.0, 1.0);
            from_left.min(from_right)
        })
        .collect()
}

/// Sum of finite, non-negative advances. A bad width contributes nothing.
#[must_use]
pub fn marquee_width(advances: &[f32]) -> f32 {
    advances
        .iter()
        .map(|advance| if advance.is_finite() { advance.max(0.0) } else { 0.0 })
        .sum()
}
