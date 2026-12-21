//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

#[cfg(test)]
mod cache_replace;
mod client;
pub(crate) mod ops;

pub use client::ViewError;
