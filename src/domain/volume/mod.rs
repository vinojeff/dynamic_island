#![allow(clippy::ref_as_ptr, clippy::inline_always)]
//! Master volume for the hover capsule, split into a pure rule and an STA.
//!
//! The 32ms loop on the GPUI thread calls [`wheel_applies`] first. A card, a
//! missing endpoint, or a line swallows the wheel. A vertical wheel that
//! passes then goes through [`accumulate_wheel`]: touchpad pixels pile up
//! until 40px (`PIXEL_STEP`), which is one [`WHEEL_STEP`] (2%). A step that
//! would not move the endpoint (already 0% or 100%) produces no command.
//! Rolling up from mute is [`VolumeCommand::SetLevel`]; the STA clears mute
//! when the scalar rises from zero.
//!
//! [`Endpoint`] is the only owner of `IAudioEndpointVolume`. The interface is
//! created on its thread and is not `Send`, so the compiler refuses to move
//! it. The UI sends [`VolumeCommand`] and drains [`Reading`]. `OnNotify` on
//! that same thread copies the scalar and the mute bit into a `Reading`. It
//! does not call back into the view.
//!
//! The same thread re-reads the default render endpoint every [`DEVICE_POLL`].
//! A changed device id drops the old callback, activates the new endpoint, and
//! publishes a reading with a higher `device_epoch`. A Bluetooth headset gets
//! `bluetooth_headset` set; the view turns a rising epoch into the connection
//! hint. The class checks live in [`is_bluetooth_enumerator`] and
//! [`is_headset_form_factor`]; [`announces_connection`] decides the hint.
//!
//! Drop drops the command sender before joining. The STA is blocked in
//! `recv_timeout`; joining first deadlocks. The view keeps the overlay up for
//! [`OVERLAY_HOLD`] (1500ms) after the last accepted step. `VOLUME_HOLD_MS`
//! in `island` is a different constant and is not this timer.

use std::time::Duration;

use windows::Win32::Media::Audio::{Handset, Headphones, Headset};

/// How long the wheel overlay stays up after the last accepted step.
pub const OVERLAY_HOLD: Duration = Duration::from_millis(1_500);

/// How long the pointer must rest on the capsule before the slider appears.
pub const SLIDER_SHOW_AFTER: Duration = Duration::from_millis(300);

/// How long the pointer must stay off the capsule and slider before it hides.
pub const SLIDER_HIDE_AFTER: Duration = Duration::from_millis(300);

/// Minimum gap between slider `Set` commands while the thumb is dragged.
pub const SLIDER_THROTTLE: Duration = Duration::from_millis(30);

/// One wheel notch, as a fraction of the master scalar.
pub const WHEEL_STEP: f32 = 0.02;

/// Touchpad pixels that accumulate into one [`WHEEL_STEP`].
const PIXEL_STEP: f32 = 40.0;

/// Master volume the capsule can show.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct VolumeState {
    /// `0.0..=1.0`. Values outside that range are not representable.
    pub level: f32,
    /// Endpoint is muted. A muted endpoint can still report a non-zero level.
    pub muted: bool,
    /// A render endpoint was opened. When false the capsule hides volume UI.
    pub available: bool,
    /// Wheel overlay is showing.
    pub overlay: bool,
    /// Vertical slider is showing.
    pub slider: bool,
}

impl VolumeState {
    /// No endpoint yet. The capsule must not offer volume controls.
    #[must_use]
    pub const fn unavailable() -> Self {
        Self {
            level: 0.0,
            muted: false,
            available: false,
            overlay: false,
            slider: false,
        }
    }

    /// Whole percent for the overlay label. `1.0` is 100.
    #[must_use]
    pub fn percent(self) -> u8 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let percent = (self.level.clamp(0.0, 1.0) * 100.0).round() as u8;
        percent.min(100)
    }

    /// Which speaker glyph to draw.
    #[must_use]
    pub const fn icon(self) -> VolumeIcon {
        if self.muted || self.level <= 0.0 {
            VolumeIcon::Muted
        } else if self.level < 0.5 {
            VolumeIcon::Low
        } else {
            VolumeIcon::High
        }
    }
}

/// Speaker glyph. Muted wins over the level.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VolumeIcon {
    /// Crossed speaker. Level is zero or the endpoint is muted.
    Muted,
    /// One wave. Level is below one half.
    Low,
    /// Two waves. Level is at least one half.
    High,
}

/// A change the UI asks the endpoint thread to apply.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VolumeCommand {
    /// Set the scalar. The endpoint thread unmutes when this crosses up from mute.
    SetLevel(f32),
    /// Flip mute without changing the scalar.
    ToggleMute,
}

/// What one wheel event did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelStep {
    /// The command to send, if the accumulator crossed a step.
    pub command: Option<VolumeCommand>,
    /// Accumulator after this event.
    pub pending: f32,
}

/// Fold one wheel delta into the pending step.
///
/// `delta_y` is positive upward. Lines are already notches; pixels accumulate
/// until they reach [`PIXEL_STEP`]. A step that would not change the endpoint
/// returns no command, including rolling past 0% or 100%. Rolling upward from
/// mute or zero unmutes by setting the scalar.
#[must_use]
pub fn accumulate_wheel(level: f32, muted: bool, pending: f32, delta_y: f32, pixels: bool) -> WheelStep {
    let delta = if pixels { delta_y / PIXEL_STEP } else { delta_y };
    let pending = pending + delta;
    let steps = pending.trunc();
    if steps == 0.0 {
        return WheelStep { command: None, pending };
    }
    let next = (level + steps * WHEEL_STEP).clamp(0.0, 1.0);
    let pending = pending - steps;
    if (next - level).abs() < f32::EPSILON && !(muted && steps > 0.0) {
        return WheelStep { command: None, pending };
    }
    WheelStep {
        command: Some(VolumeCommand::SetLevel(next)),
        pending,
    }
}

/// Whether a slider drag may emit `Set` now.
///
/// A click always emits. A drag emits on the first move and then at most once
/// per [`SLIDER_THROTTLE`].
#[must_use]
pub const fn slider_due(last_emit_ms: Option<u64>, now_ms: u64, dragging: bool) -> bool {
    if !dragging {
        return true;
    }
    match last_emit_ms {
        None => true,
        Some(last) => now_ms.saturating_sub(last) >= 30,
    }
}

/// Map a click on a vertical track to a scalar. `0.0` is the bottom.
#[must_use]
pub fn slider_level(offset_from_top: f32, height: f32) -> f32 {
    if height <= f32::EPSILON {
        return 0.0;
    }
    (1.0 - offset_from_top / height).clamp(0.0, 1.0)
}

/// The wheel overlay covers the capsule, but not an open card.
#[must_use]
pub const fn wheel_applies(card_open: bool, available: bool) -> bool {
    available && !card_open
}

/// The slider is only offered while the capsule is showing media, not a notice.
#[must_use]
pub const fn slider_applies(card_open: bool, available: bool, notice: bool) -> bool {
    available && !card_open && !notice
}

/// A snapshot the endpoint thread can send across threads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    /// `0.0..=1.0` master scalar.
    pub level: f32,
    /// Endpoint mute flag.
    pub muted: bool,
    /// `false` when no render device could be opened.
    pub available: bool,
    /// Endpoint generation. `0` means no device; each change adds one.
    pub device_epoch: u64,
    /// The default render endpoint is a Bluetooth headset.
    pub bluetooth_headset: bool,
}

impl Reading {
    /// No device. The capsule hides volume UI.
    #[must_use]
    pub const fn unavailable() -> Self {
        Self {
            level: 0.0,
            muted: false,
            available: false,
            device_epoch: 0,
            bluetooth_headset: false,
        }
    }

    /// No device at a later generation. The epoch move lets the view hide the
    /// overlay without mistaking the loss for the initial baseline.
    const fn missing(device_epoch: u64) -> Self {
        Self {
            level: 0.0,
            muted: false,
            available: false,
            device_epoch,
            bluetooth_headset: false,
        }
    }
}

/// Whether the default endpoint changed to a usable Bluetooth headset.
///
/// The first reading only sets the baseline: an app that starts with the
/// headset already connected must not greet the user.
#[must_use]
pub fn announces_connection(previous: Option<u64>, reading: &Reading) -> bool {
    previous.is_some_and(|epoch| reading.device_epoch > epoch)
        && reading.bluetooth_headset
        && reading.available
}

/// Whether a device enumerator names a Bluetooth transport.
///
/// Windows reports `BTHENUM` for classic Bluetooth and `BTHLE` for LE Audio;
/// both, and any future `BTH` variant, count.
#[must_use]
pub fn is_bluetooth_enumerator(name: &str) -> bool {
    name.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("BTH"))
}

/// Whether an endpoint form factor is worn on the ears.
#[must_use]
pub fn is_headset_form_factor(form_factor: i32) -> bool {
    form_factor == Headphones.0 || form_factor == Headset.0 || form_factor == Handset.0
}

mod endpoint;

pub use endpoint::*;

#[cfg(test)]
mod tests;
