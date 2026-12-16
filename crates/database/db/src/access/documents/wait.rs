//! What a block received from a peer waits for before it is merged: the
//! policy, when the node holds no revision of it; the operations it pins;
//! and the create of its document, when it builds on a first block that
//! waits for its create. Such a block is held back, not stored as a head,
//! so a local write never builds on something the node cannot judge.
//!
//! A document's first block is not held back: its pinned view is its
//! create, which waits for the block to bind the document to its creator.
//! It is stored and judged as waiting until the create arrives.

use cid::Cid;
use defra_core::block::Block;

use super::error::Result;
use super::judge::kept;
use super::record::BlockRecord;
use crate::access::relationships::{missing_operations, Stores};

/// One thing a received block waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Missing {
    Policy,
    Operation(Cid),
    Create,
}

/// What the block `cid` of `doc_id`, under `policy_id`, waits for before it
/// can be judged; empty when nothing.
pub(crate) async fn missing(
    systemstore: &datastore::NamespaceView,
    policy_id: &str,
    doc_id: &str,
    cid: &Cid,
    block: &Block,
) -> Result<Vec<Missing>> {
    let held = crate::access::dac::revision::holds_policy(systemstore, policy_id)
        .await
        .map_err(super::DocumentError::from)?;
    if !held {
        return Ok(vec![Missing::Policy]);
    }
    let record = BlockRecord::of(doc_id, cid, block, String::new())?;
    if record.first {
        return Ok(Vec::new());
    }
    let stores = Stores::of(systemstore);
    let mut missing: Vec<Missing> = missing_operations(&stores, policy_id, &record.pin)
        .await?
        .into_iter()
        .map(Missing::Operation)
        .collect();
    for parent in &record.parents {
        if kept(&stores, policy_id, doc_id, parent)
            .await?
            .is_some_and(|verdict| verdict.starts_with(b"w"))
        {
            missing.push(Missing::Create);
            break;
        }
    }
    Ok(missing)
}
