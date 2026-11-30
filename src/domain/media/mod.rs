//! SMTC snapshot, transport, seek, and the cover cache.
//!
//! The view's 1s loop calls [`current`] on `background_executor` and copies
//! the [`NowPlaying`] back through `view.update`. A seek drag in progress
//! drops that copy so the clock keeps following the pointer.
//!
//! `RequestAsync().join()` runs a `WinRT` operation to completion on the
//! calling thread. [`send`] must not be joined that way: a player can leave
//! `TrySkipNextAsync` unfinished and freeze the caller. Transport is started
//! and a later poll reads the session. [`seek`] is the one call that does
//! wait, and it runs only on pointer-up (or a 5s arrow nudge), exactly once.
//! A refusal stores [`SEEK_REFUSED`]; the bar then paints read-only.
//!
//! [`CoverCache`] is an `OnceLock<Mutex<_>>` shared by the poll threads. It
//! is a 20-entry LRU keyed by title and artist. A hit moves the key to the
//! back; past twenty, the front entry is dropped.


mod cover;
mod smtc;
mod timeline;

pub use cover::*;
pub use smtc::*;
pub use timeline::*;

#[cfg(test)]
mod tests;
