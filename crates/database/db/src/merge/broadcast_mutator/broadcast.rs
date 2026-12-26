//! Broadcast helper functions for asynchronous P2P propagation.

use std::sync::Arc;

use events::{Bus, Message, P2PBroadcastDroppedData};
use p2p::sync::{BroadcastResult, SyncCoordinator, BROADCAST_FAILURE_SUMMARY_WINDOW};
use query::mutator::BroadcastStatus;

use crate::block::builder::BlockResult;

fn is_expected_single_failure(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("insufficientpeers")
        || lower.contains("channel send error")
        || lower.contains("channel receive error")
        || lower.contains("topics full")
        || lower.contains("tracks as many topics as it can")
        || lower.contains(&p2p::error::BROADCAST_SLOT_ELAPSED.to_ascii_lowercase())
        || p2p::error::Error::is_connection_loss_reason(&lower)
}

fn is_expected_fire_and_forget_failure(err: &str) -> bool {
    // Combined dual-topic failures (`doc=..., collection=...`) are only
    // expected when both topics failed for expected reasons; otherwise an
    // expected failure on one topic must not mask an unexpected error on the
    // other.
    if let Some((_, rest)) = err.split_once("doc=") {
        if let Some((doc_err, col_err)) = rest.split_once(", collection=") {
            return is_expected_single_failure(doc_err) && is_expected_single_failure(col_err);
        }
    }
    is_expected_single_failure(err)
}

/// A root a committed write announces over gossip: its CID, document ID
/// (empty for a collection block), collection ID and block length.
pub type AnnouncedRoot = (cid::Cid, String, String, usize);

/// What one pending announcement holds besides its block: its broadcast
/// envelope, IDs, signature and coalescer entry.
const ANNOUNCEMENT_OVERHEAD_BYTES: usize = 512;

/// Hands a committed write's gossip to the bounded pending-gossip budget,
/// waiting for room while it is full. If the wait deadline passes first,
/// every root the work would have announced is reported as
/// `p2p-broadcast-dropped`, since gossip never re-announces it (#2489), and
/// counted as a failed broadcast.
pub async fn spawn_gossip_or_report<F>(
    sync: &SyncCoordinator,
    bus: Option<&Arc<dyn Bus>>,
    task_name: &'static str,
    roots: Vec<AnnouncedRoot>,
    work: F,
) where
    F: std::future::Future<Output = ()> + defra_core::thread_bounds::MaybeSend + 'static,
{
    let bytes = roots
        .iter()
        .map(|(.., block_len)| block_len + ANNOUNCEMENT_OVERHEAD_BYTES)
        .sum();
    if sync
        .spawn_non_authoritative_broadcast_task(task_name, bytes, work)
        .await
        .is_ok()
    {
        return;
    }
    for (cid, doc_id, collection_id, _) in roots {
        sync.record_broadcast_outcome(true);
        report_dropped(bus, cid, doc_id, collection_id);
    }
}

/// Tells subscribers a committed write's root was never announced.
fn report_dropped(
    bus: Option<&Arc<dyn Bus>>,
    cid: cid::Cid,
    doc_id: String,
    collection_id: String,
) {
    if let Some(bus) = bus {
        bus.publish(Message::p2p_broadcast_dropped(P2PBroadcastDroppedData {
            cid,
            doc_id,
            collection_id,
        }));
    }
}

/// Log broadcast failures for asynchronous propagation paths as one
/// rate-limited summary per window on the coordinator, with independent
/// windows for expected (`warn!`) and unexpected (`error!`) failures.
pub(crate) fn log_broadcast_failure(sync: &SyncCoordinator, status: &BroadcastStatus) {
    let BroadcastStatus::Failed(err) = status else {
        return;
    };
    let expected = is_expected_fire_and_forget_failure(err);
    let Some(suppressed) =
        sync.admit_broadcast_failure_log(expected, BROADCAST_FAILURE_SUMMARY_WINDOW)
    else {
        tracing::debug!(
            error = %err,
            expected,
            "Fire-and-forget broadcast failed (suppressed into rate-limited summary)"
        );
        return;
    };
    if expected {
        tracing::warn!(
            error = %err,
            suppressed,
            window_secs = BROADCAST_FAILURE_SUMMARY_WINDOW.as_secs(),
            "Fire-and-forget broadcast could not reach peers; document committed locally but was not replicated"
        );
    } else {
        tracing::error!(
            error = %err,
            suppressed,
            window_secs = BROADCAST_FAILURE_SUMMARY_WINDOW.as_secs(),
            "Fire-and-forget broadcast failed — document committed locally but NOT replicated"
        );
    }
}

/// Announce a committed write over gossip once, optionally overriding the
/// creator DID.
///
/// Go publishes a write once, when it commits, and never again: "Retries are
/// for replicators only and should not pollute the pubsub network"
/// (internal/db/p2p/p2p.go SendUpdate). A topic with no subscriber then
/// reaches no one, and a peer that subscribes later learns of the write
/// through a later update's DAG (#2841).
pub async fn broadcast_with_creator(
    sync: &SyncCoordinator,
    bus: Option<&Arc<dyn Bus>>,
    block_result: &BlockResult,
    collection_id: &str,
    collection_name: &str,
    creator_override: Option<&str>,
) -> BroadcastStatus {
    let status = match sync
        .broadcast_local_update_with_creator(
            &block_result.cid,
            &block_result.block,
            &block_result.doc_id,
            collection_id,
            creator_override,
        )
        .await
    {
        Ok(BroadcastResult::LocalOnly) => return BroadcastStatus::Success,
        Ok(BroadcastResult::Success) => {
            tracing::debug!(
                doc_id = %block_result.doc_id,
                cid = %block_result.cid,
                collection = %collection_name,
                "Broadcast document to P2P network"
            );
            BroadcastStatus::Success
        }
        Ok(BroadcastResult::NoSubscribers) => BroadcastStatus::Success,
        Ok(BroadcastResult::PartialDocumentOnly {
            collection_error_is_no_topic_peer: true,
            ..
        })
        | Ok(BroadcastResult::PartialCollectionOnly {
            document_error_is_no_topic_peer: true,
            ..
        }) => BroadcastStatus::Success,
        Ok(BroadcastResult::PartialDocumentOnly {
            collection_error, ..
        }) => {
            tracing::debug!(
                doc_id = %block_result.doc_id,
                collection = %collection_name,
                error = %collection_error,
                "Partial broadcast: document topic succeeded, collection topic failed"
            );
            BroadcastStatus::Failed(format!(
                "Partial: collection topic failed: {}",
                collection_error
            ))
        }
        Ok(BroadcastResult::PartialCollectionOnly { document_error, .. }) => {
            tracing::debug!(
                doc_id = %block_result.doc_id,
                collection = %collection_name,
                error = %document_error,
                "Partial broadcast: collection topic succeeded, document topic failed"
            );
            BroadcastStatus::Failed(format!(
                "Partial: document topic failed: {}",
                document_error
            ))
        }
        Ok(other) => {
            tracing::debug!(
                doc_id = %block_result.doc_id,
                collection = %collection_name,
                result = ?other,
                "Unexpected broadcast result from P2P network"
            );
            BroadcastStatus::Failed(format!("Unexpected broadcast result: {:?}", other))
        }
        Err(e) => {
            tracing::debug!(
                doc_id = %block_result.doc_id,
                collection = %collection_name,
                error = %e,
                "Failed to broadcast document to P2P network - local mutation succeeded"
            );
            BroadcastStatus::Failed(e.to_string())
        }
    };
    if status.is_failed() {
        report_dropped(
            bus,
            block_result.cid,
            block_result.doc_id.clone(),
            collection_id.to_string(),
        );
    }
    sync.record_broadcast_outcome(status.is_failed());
    status
}

#[cfg(test)]
mod tests {
    use super::is_expected_fire_and_forget_failure;

    #[test]
    fn dual_topic_failure_is_unexpected_when_either_side_is_unexpected() {
        assert!(!is_expected_fire_and_forget_failure(
            "failed to publish to both topics: doc=failed to publish to topic: InsufficientPeers, collection=signing failed: key missing"
        ));
        assert!(!is_expected_fire_and_forget_failure(
            "topics full: doc=topics full: tracks as many topics as it can, collection=codec error: bad cbor"
        ));
        assert!(!is_expected_fire_and_forget_failure(
            "failed to publish to both topics: doc=signing failed: key missing, collection=failed to publish to topic: InsufficientPeers"
        ));
    }

    #[test]
    fn dual_topic_failure_is_expected_only_when_both_sides_are_expected() {
        assert!(is_expected_fire_and_forget_failure(
            "topics full: doc=topics full: tracks as many topics as it can, collection=failed to publish to topic: InsufficientPeers"
        ));
        assert!(is_expected_fire_and_forget_failure(
            "topics full: collection topic succeeded, document topic failed: tracks as many topics as it can"
        ));
        assert!(is_expected_fire_and_forget_failure(&format!(
            "failed to publish to topic: {}",
            p2p::error::BROADCAST_SLOT_ELAPSED
        )));
        assert!(!is_expected_fire_and_forget_failure(
            "signing failed: key missing"
        ));
    }
}
