use serde::{Deserialize, Serialize};
use testo::prelude::*;

use crate::test_case::State;

/// Damages a backup the test wrote, as a cut-off copy or a bad disk would:
/// keeps only its first `keep` bytes, then flips every bit of its middle
/// byte when `flip_middle` is set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DamageBackup {
    /// The backup by the name it was kept under; the default one when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<usize>,
    #[serde(default)]
    pub flip_middle: bool,
}

impl Action for DamageBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let path = state
            .backups
            .path(&self.file, false)
            .unwrap_or_else(|e| panic!("no backup directory: {e}"));
        let mut bytes =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        if let Some(keep) = self.keep {
            bytes.truncate(keep);
        }
        if self.flip_middle {
            let middle = bytes.len() / 2;
            bytes[middle] ^= 0xff;
        }
        std::fs::write(&path, bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    }
}
