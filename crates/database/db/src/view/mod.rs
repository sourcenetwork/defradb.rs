//! Views: adding, refreshing and collecting them, and the materialized-view
//! refresh itself.

mod cache_replace;
mod client;
mod lens_scope;
pub(crate) mod ops;
mod selection;

pub use client::ViewError;
