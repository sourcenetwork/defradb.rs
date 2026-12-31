//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

mod cache_replace;
mod client;
pub(crate) mod ops;
pub(crate) mod selection;

pub use client::ViewError;
