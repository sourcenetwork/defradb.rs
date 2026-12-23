//! Whether the node `defradb start` runs signs the blocks it writes.

use defra_core::signing_mode::{effective_block_signing, SigningChoice, SigningSettings};

use super::Config;
use crate::error::Result;

impl Config {
    /// Whether the node signs the blocks it writes with the identity it is
    /// started with. A node whose document ACP is Vera always does, so
    /// `datastore.no_signing` together with it is refused.
    pub fn signs_blocks(&self) -> Result<bool> {
        let choice = if self.datastore.no_signing {
            SigningChoice::Off
        } else {
            SigningChoice::On
        };
        Ok(effective_block_signing(
            choice,
            self.acp.document_type.is_vera(),
            SigningSettings {
                signing: "datastore.no_signing (--no-signing)",
                access_control: "acp.document_type (--document-acp-type, DEFRA_ACP_DOCUMENT_TYPE)",
            },
        )?)
    }
}
