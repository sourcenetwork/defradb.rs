//! The one place that decides what a peer may receive.
//!
//! Document sync, block requests and collection history call
//! [`SyncCoordinator::may_serve_to`]; no path carries its own copy of the rule.

use super::dag_context::block_context_from_data;
use super::SyncCoordinator;
use crate::access::{BlockAcpMeta, PeerReadVerdict, ReplyBudget};
use blockstore::Blockstore;
use cid::Cid;

impl SyncCoordinator {
    /// The budget one reply spends on the gate's questions, from now.
    pub(super) fn reply_budget(&self) -> ReplyBudget {
        #[cfg(test)]
        if let Some(limit) = self.peer_read_reply_limit {
            return ReplyBudget::with_limit(limit);
        }
        ReplyBudget::start()
    }

    /// Whether `peer_id` may receive `doc_id`, whose heads here are `heads`,
    /// spending `budget`.
    ///
    /// The document's collection is the one its first readable head block
    /// names.
    pub(super) async fn may_serve_doc(
        &self,
        peer_id: &str,
        doc_id: &str,
        heads: &[Cid],
        budget: &ReplyBudget,
    ) -> bool {
        if self.peer_read.is_none() {
            return true;
        }
        for cid in heads {
            let data = match self.manager.blockstore().get(cid).await {
                Ok(Some(data)) => data,
                Ok(None) => continue,
                Err(error) => {
                    tracing::debug!(
                        %peer_id,
                        doc_id = %doc_id,
                        %cid,
                        %error,
                        "peer read: head block unreadable, refusing"
                    );
                    return false;
                }
            };
            let Some(collection_id) = block_context_from_data(&data).collection_id else {
                tracing::debug!(
                    %peer_id,
                    doc_id = %doc_id,
                    "peer read: head block names no collection, refusing"
                );
                return false;
            };
            return self
                .may_serve_to(peer_id, &collection_id, Some(doc_id), budget)
                .await;
        }
        if heads.is_empty() {
            return true;
        }
        tracing::debug!(
            %peer_id,
            doc_id = %doc_id,
            "peer read: heads held without any readable block, refusing"
        );
        false
    }

    /// Whether `peer_id` may receive a block attributed to `meta`, spending
    /// `budget`.
    ///
    /// A block owned by several documents is served when the peer may receive
    /// any one of them, because equal field values share one block.
    pub(super) async fn may_serve_block_to(
        &self,
        peer_id: &str,
        meta: &BlockAcpMeta,
        budget: &ReplyBudget,
    ) -> bool {
        if self.peer_read.is_none() {
            return true;
        }
        if meta.doc_ids.is_empty() {
            return self
                .may_serve_to(peer_id, &meta.collection_id, None, budget)
                .await;
        }
        for doc_id in &meta.doc_ids {
            if self
                .may_serve_to(peer_id, &meta.collection_id, Some(doc_id), budget)
                .await
            {
                return true;
            }
        }
        false
    }

    /// Whether an installed validator decides anything for `collection_id`.
    pub(super) async fn governed_by_peer_read(&self, collection_id: &str) -> bool {
        let Some(gate) = self.peer_read.as_ref() else {
            return false;
        };
        gate.governs(collection_id).await
    }

    /// Whether `peer_id` may receive `doc_id` of `collection_id`, spending
    /// `budget`.
    ///
    /// It runs after every other check this node makes and only narrows: a
    /// refusal stands whatever the other checks allowed, including a rooted
    /// CAR grant, a replicator registration and an open access mode. `doc_id`
    /// `None` names a collection commit, which names no document. A spent
    /// budget refuses without asking, and refuses the rest of what the
    /// validator governs in that reply; the peer gets it when it asks again.
    pub(super) async fn may_serve_to(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        budget: &ReplyBudget,
    ) -> bool {
        let Some(gate) = self.peer_read.as_ref() else {
            return true;
        };
        gate.decide(peer_id, collection_id, doc_id, budget).await != PeerReadVerdict::Refused
    }
}
