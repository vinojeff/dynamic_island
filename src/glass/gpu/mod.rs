//! The private D3D11 device the glass warp renders on, the pipeline it draws
//! with, and the one-shot warp entry.
//!
//! The device is created once per process and shared through an `Arc`. It is
//! separate from GPUI's renderer: the glass warp owns its own device and never
//! touches the window handle. [`shader::GlassGpu`] holds the compiled warp
//! pipeline and [`warp_rgba`] uploads a crop, blurs it, refracts it, and reads
//! it back.

// The warp pipeline is reachable from `RawGlass::warp` through
// [`warp_with`]; `warp_rgba` is also called directly by the GPU tests.

pub mod device;
pub mod shader;
mod warp;

pub(crate) use device::Device;
pub(crate) use shader::GlassGpu;
pub(crate) use warp::{warp_with, WarpBackend};
#[allow(unused_imports, reason = "the app path goes through `warp_with`; only the GPU tests call the raw entry")]
pub(crate) use warp::warp_rgba;
