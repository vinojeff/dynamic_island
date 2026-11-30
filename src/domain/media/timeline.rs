/// Progress plus the two clock values, in seconds. A missing timeline is all zero.
pub(super) fn timeline(
    session: &windows::Media::Control::GlobalSystemMediaTransportControlsSession,
) -> (f32, u32, u32) {
    let Ok(timeline) = session.GetTimelineProperties() else {
        return (0.0, 0, 0);
    };
    let Ok(end) = timeline.EndTime() else {
        return (0.0, 0, 0);
    };
    let Ok(position) = timeline.Position() else {
        return (0.0, 0, 0);
    };
    (
        progress_of(position.Duration, end.Duration),
        ticks_to_secs(position.Duration),
        ticks_to_secs(end.Duration),
    )
}

/// 100-nanosecond ticks to whole seconds. Negative values are zero.
#[must_use]
pub fn ticks_to_secs(ticks: i64) -> u32 {
    if ticks <= 0 {
        return 0;
    }
    u32::try_from(ticks / 10_000_000).unwrap_or(u32::MAX)
}

/// `m:ss` for a duration. Hours fold into minutes.
#[must_use]
pub fn clock(seconds: u32) -> String {
    let minutes = seconds / 60;
    let rest = seconds % 60;
    format!("{minutes}:{rest:02}")
}

/// Fraction of `position` within `duration`. Both are 100-nanosecond ticks.
#[must_use]
pub fn progress_of(position: i64, duration: i64) -> f32 {
    if duration <= 0 || position <= 0 {
        return 0.0;
    }
    let position = position.min(duration);
    #[allow(clippy::cast_precision_loss)]
    let fraction = position as f32 / duration as f32;
    fraction.clamp(0.0, 1.0)
}
