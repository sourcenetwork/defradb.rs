//! Whether the node `defradb start` runs signs the blocks it writes.

use super::Config;

impl Config {
    /// Whether the node signs the blocks it writes with the identity it is
    /// started with.
    pub fn signs_blocks(&self) -> bool {
        !self.datastore.no_signing
    }
}
