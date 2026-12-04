//! The overlay's paint layer: the view, the chrome it draws, and the shared
//! material, pages, and palette.
//!
//! - [`view`] owns the entity and its state machines.
//! - [`chrome`] turns a view snapshot into elements.
//! - [`material`] is the liquid-glass paint side (lens, shadows, layers).
//! - [`media_page`] and [`perf_page`] are the two card pages.
//! - [`theme`] holds the ink and surface tokens.

pub mod chrome;
pub mod material;
pub mod media_page;
pub mod perf_page;
pub mod theme;
pub mod view;
