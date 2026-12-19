//! Filter evaluation logic
//!
//! This module contains the core evaluation functionality for filters:
//! - `operators`: Comparison, equality, pattern matching, array operators

mod operators;

pub use operators::{blob_identity, eval_op, like_pattern_match, values_equal};
