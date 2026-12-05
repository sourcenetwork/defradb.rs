//! DefraDB CLI library
//!
//! This library provides the core functionality for the DefraDB CLI.
//! It is primarily used by the `defra` binary but can also be used for testing.

pub mod cli;
pub mod commands;
pub mod config;
pub mod error;
pub use error::{Error, Result};
pub mod logging;
#[cfg(test)]
#[path = "nac_adapter_tests.rs"]
mod nac_adapter_tests;
#[cfg(feature = "postgres")]
pub(crate) mod pg_schema;
