use blockstore::Blockstore;
use cid::Cid;
use db::merge::schema_history::SchemaHistoryError;
use defra_core::merge::MergeHandler;

use crate::{P2PError, P2PErrorExt as _, P2PResult};

/// Apply fetched definition ancestors before their patches. Fetching a block
/// alone does not register the collection version it describes.
pub(crate) async fn merge_schema_history<B, M>(
    root: Cid,
    blockstore: &B,
    handler: &M,
) -> P2PResult<()>
where
    B: Blockstore,
    M: MergeHandler,
{
    db::merge::schema_history::merge_schema_history(root, blockstore, handler)
        .await
        .map_err(|error| match error {
            SchemaHistoryError::Missing(_) => P2PError::not_found(error.to_string()),
            SchemaHistoryError::Decode { .. }
            | SchemaHistoryError::NotDefinition(_)
            | SchemaHistoryError::Cycle(_) => P2PError::invalid_input(error.to_string()),
            SchemaHistoryError::Read { .. }
            | SchemaHistoryError::Merge { .. }
            | SchemaHistoryError::NotApplied { .. } => P2PError::internal(error.to_string()),
        })
}

#[cfg(test)]
#[path = "../tests/unit/schema_history.rs"]
mod tests;
