//! The private D3D11 device the glass warp renders on.
//!
//! The device is created once per process and shared through an `Arc`. It is
//! separate from GPUI's renderer: the glass warp owns its own device and never
//! touches the window handle. [`shader::GlassGpu`] holds the compiled warp
//! pipeline; textures and draws arrive in a later task.

pub mod device;
pub mod shader;

#[allow(unused_imports)]
pub(crate) use device::Device;
#[allow(unused_imports)]
pub(crate) use shader::GlassGpu;
