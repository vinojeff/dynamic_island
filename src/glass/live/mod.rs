//! Real-time backdrop capture for the liquid glass.
//!
//! The wallpaper builder samples a file once per change; this module samples
//! the composited desktop instead. Windows Graphics Capture delivers a frame
//! only when the desktop changes, and the handler crops the stage plus the lens
//! margin before reading anything back.
//!
//! Everything except the capture handler is pure: crop math, downsampling,
//! luma smoothing, environment parsing, and the session state machine. The view
//! feeds events and runs the returned [`Action`]; it never touches the capture
//! thread.

mod capture;
mod crop;
mod machine;

pub(crate) use capture::*;
#[allow(unused_imports)]
pub(crate) use crop::*;
pub(crate) use machine::*;

#[cfg(test)]
mod tests;
