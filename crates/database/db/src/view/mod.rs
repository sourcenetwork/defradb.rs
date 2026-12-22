//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

pub(crate) mod builds;
#[cfg(test)]
mod cache_replace;
mod client;
pub(crate) mod ops;
mod paged;

pub use client::ViewError;
