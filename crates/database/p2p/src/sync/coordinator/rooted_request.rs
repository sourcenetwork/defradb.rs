//! What a rooted transport's (pinc) fetch request names.
//!
//! The provider walks a document's composite spine only when every block
//! asked for is a composite; then the receiver's haves leave out the history
//! it holds. A field block asked for takes the depth-cut closure instead, which
//! sends held field history back, and a doubling cut walks the field chains
//! again each round. So a document's fetch names its root, with no cut below
//! the response cap, when the provider can leave out everything the receiver
//! holds: the receiver names haves or present blocks, or holds nothing below
//! the root (gossip handed it only the new head). One request then carries
//! exactly the missing region, or the whole DAG. A receiver that holds blocks
//! below the root but names neither (pushed blocks not merged yet), a
//! branchable collection's blocks (an empty document ID) and a root that is
//! not a composite keep the missing CIDs and the doubling cut, since naming
//! the root would send those held blocks back.
//!
//! Naming the root marks the fetch frontier-only: a capped root-named reply
//! would otherwise be repeated, so every later request asks for the
//! advancing missing frontier at its cut.

use blockstore::Blockstore;
use cid::Cid;
use defra_core::{Block, CrdtDelta};

use super::closure_depth::ClosureDepth;
use super::dag_context::DagFetchContext;
use crate::sync::car::extract_links;

pub(crate) async fn rooted_request(
    blockstore: &dyn Blockstore,
    root_cid: &Cid,
    missing: &[Cid],
    context: &mut DagFetchContext,
    depth: ClosureDepth,
) -> (Vec<Cid>, ClosureDepth) {
    let frontier = (missing.to_vec(), depth);
    if context.doc_id.is_empty() || context.rooted_frontier_only() {
        return frontier;
    }
    let data = match blockstore.get(root_cid).await {
        Ok(Some(data)) => data,
        _ => return rooted(context, root_cid),
    };
    let composite = Block::from_dag_cbor(&data)
        .is_ok_and(|block| matches!(block.delta, CrdtDelta::Composite(_)));
    if !composite {
        return frontier;
    }
    if context.haves().is_empty() && context.present().is_empty() {
        for link in extract_links(&data) {
            if matches!(blockstore.has(&link).await, Ok(true)) {
                return frontier;
            }
        }
    }
    rooted(context, root_cid)
}

fn rooted(context: &mut DagFetchContext, root_cid: &Cid) -> (Vec<Cid>, ClosureDepth) {
    context.set_rooted_frontier_only();
    (vec![*root_cid], ClosureDepth::whole())
}
