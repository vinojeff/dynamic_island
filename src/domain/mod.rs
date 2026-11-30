//! Pure decisions: geometry, policy, and the content the shapes display.
//!
//! Nothing here opens a window or spawns a thread that paints. The binary
//! calls these modules and applies the answers.

pub mod clock;
pub mod island;
pub mod media;
pub mod notice;
pub mod perf;
pub mod volume;
