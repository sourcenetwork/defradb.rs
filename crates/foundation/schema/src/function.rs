//! WASM-backed function fields.

use serde::{Deserialize, Serialize};

/// A virtual field computed by a registered Lens transform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionDescription {
    /// The content-addressed Lens transform that computes the field.
    #[serde(rename = "Transform", default)]
    pub transform: String,
}

impl FunctionDescription {
    /// Create a function field backed by `transform`.
    pub fn new(transform: impl Into<String>) -> Self {
        Self {
            transform: transform.into(),
        }
    }
}
