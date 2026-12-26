//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

pub(crate) mod cache_replace;
mod client;
pub(crate) mod ops;
mod selection;

pub use client::ViewError;
