//! Applying a collection version received from a peer, oldest definition
//! first: fetching a definition block alone does not register the version it
//! describes, and a patch applies only on top of the version it follows.

use blockstore::Blockstore;
use cid::Cid;
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use defra_core::{Block, CrdtDelta};
use rapidhash::{HashSetExt, RapidHashSet};

/// Why a collection version's history could not be applied.
#[derive(Debug, thiserror::Error)]
pub enum SchemaHistoryError {
    #[error("read schema block {cid}: {reason}")]
    Read { cid: Box<Cid>, reason: String },
    #[error("schema predecessor block {0}")]
    Missing(Box<Cid>),
    #[error("decode schema block {cid}: {reason}")]
    Decode { cid: Box<Cid>, reason: String },
    #[error("block {0} is not a collection definition")]
    NotDefinition(Box<Cid>),
    #[error("cycle in schema history at {0}")]
    Cycle(Box<Cid>),
    #[error("merge schema block {cid}: {reason}")]
    Merge { cid: Box<Cid>, reason: String },
    #[error("schema block {cid} was not applied: {outcome}")]
    NotApplied { cid: Box<Cid>, outcome: String },
}

/// Merge the definition `root` and every definition it follows, each after
/// the ones it follows, through `handler` as schema blocks. Every block must
/// already be in `blockstore`.
pub async fn merge_schema_history<B, M>(
    root: Cid,
    blockstore: &B,
    handler: &M,
) -> Result<(), SchemaHistoryError>
where
    B: Blockstore,
    M: MergeHandler,
{
    let mut pending = vec![(root, false)];
    let mut visiting = RapidHashSet::new();
    let mut merged = RapidHashSet::new();
    while let Some((cid, apply)) = pending.pop() {
        if merged.contains(&cid) {
            continue;
        }
        let data = blockstore
            .get(&cid)
            .await
            .map_err(|error| SchemaHistoryError::Read {
                cid: Box::new(cid),
                reason: error.to_string(),
            })?
            .ok_or_else(|| SchemaHistoryError::Missing(Box::new(cid)))?;
        let block = Block::from_dag_cbor(&data).map_err(|error| SchemaHistoryError::Decode {
            cid: Box::new(cid),
            reason: error.to_string(),
        })?;
        if !matches!(block.delta, CrdtDelta::CollectionDefinition(_)) {
            return Err(SchemaHistoryError::NotDefinition(Box::new(cid)));
        }
        if !apply {
            if !visiting.insert(cid) {
                return Err(SchemaHistoryError::Cycle(Box::new(cid)));
            }
            pending.push((cid, true));
            pending.extend(
                block
                    .heads
                    .unwrap_or_default()
                    .into_iter()
                    .rev()
                    .map(|head| (head, false)),
            );
            continue;
        }
        let outcome = handler
            .handle_block(&cid, &data, BlockMetadata::schema_sync())
            .await
            .map_err(|error| SchemaHistoryError::Merge {
                cid: Box::new(cid),
                reason: error.to_string(),
            })?;
        if !matches!(outcome, MergeOutcome::Merged) {
            return Err(SchemaHistoryError::NotApplied {
                cid: Box::new(cid),
                outcome: format!("{outcome:?}"),
            });
        }
        visiting.remove(&cid);
        merged.insert(cid);
    }
    Ok(())
}
