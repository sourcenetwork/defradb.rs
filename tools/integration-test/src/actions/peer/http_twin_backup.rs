//! The HTTP requests of the store backups.

use defra_p2p_adapter::rpc::StoreBackupOperation;
use http::Method as M;
use serde_json::json;

use super::http_twin::Twin;

pub(super) fn twin(operation: &StoreBackupOperation) -> Twin {
    match operation {
        StoreBackupOperation::Create => Twin::new(M::POST, "storage/backups"),
        StoreBackupOperation::List => Twin::new(M::GET, "storage/backups"),
        StoreBackupOperation::Purge { keep } => {
            Twin::new(M::POST, "storage/backups/purge").json(&json!({ "keep": keep }))
        }
    }
}
