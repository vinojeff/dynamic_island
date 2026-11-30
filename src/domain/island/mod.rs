//! Geometry and policy for the pill. No window, no thread, no I/O.
//!
//! The view asks this module at each decision and then paints the answer:
//!
//! 1. [`stage_frame`] places the fixed 420 by 360 stage on the primary display.
//! 2. [`hover_at`] classifies a window-local pointer. A line uses the full
//!    width and an 8px band; a capsule or card uses the 220 by 80 band.
//!    [`over_card`] is the larger [`CARD_WIDTH`] by [`CARD_HEIGHT`] (420 by 288)
//!    hit, used only by the card-idle timer.
//! 3. [`after_hover`] and [`after_body_click`] name the next [`IslandState`].
//!    A card ignores hover. A line ignores clicks. The view adds the dwell
//!    (`DWELL_MS`) and the leave delay (`HOVER_LEAVE_MS`) around those answers.
//! 4. [`resting`] plus a lerp in the view turns a state pair into a [`Morph`].
//!    Anything involving [`IslandState::Line`] lasts [`TUCK_MS`]; capsule and
//!    card last [`MORPH_MS`]. `detail` stays 0 while the card is closed.
//! 5. [`wheel_of`] then [`step_tab`] swaps [`Tab::Media`] and [`Tab::Perf`].
//!    A vertical wheel without Alt is volume, decided in `volume`.
//! 6. [`needs_topmost_raise`] and [`wants_exclusive_hide`] plus [`HideLatch`]
//!    are the tray thread's whole z-order policy.
//! 7. [`slide_top`] names the top edge of the screen a horizontal drag has
//!    crossed into, from the physical monitor spans the view enumerates.
//!
//! Sizes are logical pixels. Integer frame fields stay exact; the morph uses
//! `f32` because it is interpolated.
//!
//! [`marquee_alphas`] is the capsule line's edge fade. The view passes each
//! glyph's real advance, in ems, and paints that alpha. A dark strip is not a fade.


mod geometry;
mod marquee;
mod morph;
mod policy;

pub use geometry::*;
pub use marquee::*;
pub use morph::*;
pub use policy::*;

#[cfg(test)]
mod tests;
