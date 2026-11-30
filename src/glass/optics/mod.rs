//! Pure liquid-glass optics: a rounded-rect SDF, the reference shader's
//! exponential edge layers, and one CPU resampling pass that displaces the
//! wallpaper crop along the SDF normal.
//!
//! The model is a faithful CPU port of the fragment shader in
//! `dashersw/liquid-glass-js` (`container.js`) — the look this shell is
//! matched against:
//!
//! 1. `d` is the positive inward distance from the silhouette, in logical
//!    pixels.
//! 2. Three exponential layers stack along the outward normal:
//!    `edge = exp(-d * EDGE_DISTANCE) * EDGE_INTENSITY`,
//!    `rim  = exp(-d * RIM_DISTANCE) * RIM_INTENSITY`, and (only while
//!    [`CENTER_WARP`] is on) `base = (1 - exp(-d * BASE_DISTANCE)) *
//!    BASE_INTENSITY`.
//! 3. A corner term peaks within a few pixels of each rounded corner, and a
//!    tangential ripple rides the rim gain (zero at the target settings).
//! 4. The total intensity is added to *page* UV, so a wide page pulls farther
//!    horizontally than vertically; the crop is at page scale, so the
//!    displacement in crop pixels is `intensity * page * image_scale`.
//! 5. The crop is Gaussian-blurred before sampling. The reference blurs the
//!    same texture at the displaced coordinate; at its `blurRadius / 2` sigma
//!    the two orders are indistinguishable. There is no painted rim, scrim,
//!    sheen, or dispersion: the bright edge in the reference is refracted
//!    content, not a decoration.
//!
//! `wallpaper::RawGlass` warps here before the image reaches GPUI, so the
//! lens paints once and the UI thread never resamples. Nothing in this module
//! touches GPUI or the window.

mod blur;
mod sdf;
mod warp;

#[allow(unused_imports)]
pub use blur::*;
pub use sdf::*;
pub use warp::*;

#[cfg(test)]
mod tests;
