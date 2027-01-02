//! Vector indexing.
//!
//! Layered so a future index kind supplies only a new engine: `store` holds the
//! persistence port and its adapters, `engine` the index kinds, `quantize` the
//! sampling, clustering and quantization they train with. Metric and distance
//! primitives live in `defra_core::vector`. Nothing below `store` knows what a
//! database is.
pub mod budget;
pub mod codec;
pub mod documents;
pub mod engine;
pub(crate) mod epoch_cleanup;
pub mod index;
pub mod merge_workers;
pub mod params;
pub mod pending;
pub mod quantize;
pub mod rebuild_task;
pub mod store;
