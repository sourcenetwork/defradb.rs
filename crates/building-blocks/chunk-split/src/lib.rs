//! Splits a `@chunk` text into chunks and names each by its hash.

mod error;
pub mod hash;
pub mod split;

pub use error::{Error, Result};
