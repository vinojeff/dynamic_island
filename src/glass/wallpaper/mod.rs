//! The wallpaper backdrop the liquid-glass shell bends.
//!
//! GPUI has no backdrop blur and the dock's window cannot sample what sits
//! behind it, so the backdrop is built once from the wallpaper file itself: a
//! crisp crop of the stage plus a margin, saturated on the background
//! executor, then warped under the shell by the glass view. The crop is
//! rebuilt when the fingerprint moves — the wallpaper file (path, size,
//! mtime) or the stage rect (the dock slides across monitors with different
//! origins and DPI scales).
//!
//! Scope notes: `WallpaperStyle` and `TileWallpaper` from the desktop registry
//! select the Windows placement (fill, fit, center, stretch, tile). `Span`
//! across multiple monitors is approximated as fill on the primary display.
//! Per-monitor wallpapers are not honored; [`SystemParametersInfoW`] reports
//! the shared path and the dock lives on the primary display. Live video
//! wallpapers (Wallpaper Engine) never change a file, so the glass keeps the
//! last sampled frame at full sharpness.
//!
//! This is the fallback path now: while live capture runs, the wallpaper is
//! sampled at most once to seed the static slot.


mod fingerprint;
mod pixels;
mod placement;

pub use fingerprint::*;
pub use pixels::*;
pub use placement::*;

#[cfg(test)]
mod tests;
