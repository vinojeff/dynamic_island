//! The private D3D11 device the glass warp renders on, the pipeline it draws
//! with, and the one-shot warp entry.
//!
//! The device is created once per process and shared through an `Arc`. It is
//! separate from GPUI's renderer: the glass warp owns its own device and never
//! touches the window handle. [`shader::GlassGpu`] holds the compiled warp
//! pipeline and [`warp_rgba`] uploads a crop, blurs it, refracts it, and reads
//! it back.

// The warp entry is exercised by the crate's own test module; the wallpaper
// path that calls it outside `cfg(test)` lands in the next task. Until then
// the plain library build sees the whole pipeline as unreachable.
#![allow(dead_code)]

pub mod device;
pub mod shader;
mod warp;

pub(crate) use device::Device;
pub(crate) use shader::GlassGpu;
#[allow(unused_imports, reason = "reached through the test module for now")]
pub(crate) use warp::warp_rgba;
