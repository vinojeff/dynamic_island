//! The liquid-glass pipeline.
//!
//! [`optics`] is the pure refraction math, [`wallpaper`] the static backdrop,
//! [`live`] the Windows Graphics Capture path, and [`queue`] the warp handoff
//! the view drains.

pub mod gpu;
pub mod live;
pub mod optics;
pub mod queue;
pub mod wallpaper;
