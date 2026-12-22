//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

#[cfg(test)]
mod cache_replace;
mod client;
pub(crate) mod ops;
mod paged;
pub(crate) mod sweep;

pub use client::ViewError;
