mod blocks_absent;
mod leave_unsettled;
mod parked_chunk_replay;
mod receive_collection_version;
mod stage_doc_sync;
mod verify_signature;
mod wait_for_blocks;

use std::sync::Arc;

use blockstore::Blockstore;

use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

pub use blocks_absent::BlocksAbsent;
pub use leave_unsettled::LeaveUnsettled;
pub use parked_chunk_replay::ParkedChunkReplay;
pub use receive_collection_version::ReceiveCollectionVersion;
pub use stage_doc_sync::StageDocSync;
pub use verify_signature::VerifyBlockSignature;
pub use wait_for_blocks::WaitForBlocks;

/// Whether the node's P2P blockstore holds each block in `cids`, merged or not.
fn held<O>(common: &Common, cids: &[Text], state: &State) -> Result<Vec<bool>, Failure>
where
    O: Op,
{
    let core = state.node(common.node())?.core().ok_or_else(|| {
        Failure::unsupported(format!("{} on a node in another process", O::name()))
    })?;
    let cids = cids
        .iter()
        .map(|cid| {
            cid::Cid::try_from(cid.as_str())
                .map_err(|e| Failure::operation(format!("{}: {e}", O::name())))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let blocks = blockstore::DefraBlockstore::new(Arc::clone(core.database().store()), true);
    state
        .block_on(blocks.has_many(&cids))
        .map_err(|e| Failure::operation(e.to_string()))
}
