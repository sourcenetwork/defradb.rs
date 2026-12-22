//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

pub(crate) mod builds;
#[cfg(test)]
mod cache_replace;
mod client;
mod lens_scope;
pub(crate) mod ops;
mod paged;
pub(crate) mod sweep;

pub use client::ViewError;
