//! PushLog request handling (both standard and two-stream).

use blockstore::Blockstore;
use cid::Cid;

use super::super::SyncCoordinator;
use crate::error::Result;
use crate::message::{PushLogBroadcast, PushLogReply};
use crate::signing::sign_with_transport;
use crate::sync::receive_gate::ArrivalRefusal;
use crate::transport::{P2PTransport, PeerId};
use crate::ExplicitReplayAuthorization;

/// Build the PushLogReply for a `process_pushlog` outcome.
///
/// Invariant (#1088 M1): a success reply implies the block is either merged or
/// registered as pending — no path may ack success after discarding state.
/// Backpressure failures (pending-DAG capacity, rate limit) reply the
/// byte-exact `RATE_LIMITED_MESSAGE` the pusher matches to drive its
/// retry/backoff. Nack-on-overload is the Go-aligned behavior: Go's direct
/// replicator channel drives its retryInterval ladder off error replies
/// (`replicator.go`), so these overload nacks are orthogonal to the trust/ACP
/// bypasses fa4a84f7 aligned with Go when it removed the #592 nacks.
fn build_pushlog_reply(
    message_id: &str,
    process_result: &Result<()>,
    accepts_retry_after: bool,
) -> PushLogReply {
    let reply = match process_result {
        Ok(()) => PushLogReply::success(message_id),
        Err(crate::error::Error::UnsignedDocumentRefused { .. }) => {
            PushLogReply::error(message_id, ArrivalRefusal::UnsignedUnderPolicy.message())
        }
        Err(e) => match e.backpressure_reply_message() {
            Some(nack) => PushLogReply::error(message_id, nack),
            None => PushLogReply::error(message_id, &e.to_string()),
        },
    };
    // A duplicate CID needs a retry, not a pause for every document on the peer.
    if process_result.as_ref().is_err_and(|error| {
        error.is_rate_limited() || matches!(error, crate::error::Error::PendingDagCapacity { .. })
    }) {
        reply.with_retry_after(accepts_retry_after, std::time::Duration::from_secs(2))
    } else {
        reply
    }
}

fn verify_embedded_replay_capability(
    request: &crate::message::PushLogRequest,
    source_peer_id: &str,
    target_peer_id: &str,
) -> Option<ExplicitReplayAuthorization> {
    let capability = request.explicit_replay_capability.as_deref()?;
    match crate::verify_explicit_replay_capability(
        capability,
        source_peer_id,
        target_peer_id,
        &request.collection_id,
    ) {
        Ok(authorization) => Some(authorization),
        Err(error) => {
            tracing::warn!(
                peer_id = source_peer_id,
                creator = %request.creator,
                collection_id = %request.collection_id,
                error = %error,
                "Rejected explicit replay capability for two-stream PushLog"
            );
            None
        }
    }
}

impl<B, T> SyncCoordinator<B, T>
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    pub(super) async fn handle_pushlog_request(
        &self,
        peer_id: PeerId,
        request: crate::message::PushLogRequest,
        token: T::ResponseToken,
    ) -> Result<()> {
        tracing::debug!(
            peer_id = %peer_id,
            doc_id = %request.doc_id,
            collection_id = %request.collection_id,
            "Received PushLog request"
        );

        // A followed document takes its pushes as it takes its gossip: an
        // update too large for gossip arrives this way (#2820).
        let access = if self.is_followed_document(&request.doc_id) {
            Ok(())
        } else {
            self.check_pushlog_access_str(peer_id.as_str(), &request.collection_id)
                .await
        };
        if let Err(e) = access {
            tracing::warn!(
                peer_id = %peer_id,
                collection_id = %request.collection_id,
                doc_id = %request.doc_id,
                "Rejecting PushLog request from unauthorized peer"
            );
            let reply = PushLogReply::error(
                &request.message_id,
                &format!(
                    "access denied: not authorized for collection {}",
                    request.collection_id
                ),
            );
            if let Err(send_err) = self
                .runtime
                .transport
                .send_pushlog_response(token, reply)
                .await
            {
                tracing::warn!(
                    peer_id = %peer_id,
                    error = %send_err,
                    "Failed to send access denied response"
                );
            }
            return Err(e);
        }

        let is_explicit_replicator =
            self.is_registered_replicator(peer_id.as_str(), &request.collection_id);

        // Parse CID - if invalid, send error response
        let cid = match Cid::try_from(request.cid.as_ref()) {
            Ok(cid) => {
                self.access.peer_state.peer_has_cid(peer_id.as_str(), cid);
                cid
            }
            Err(e) => {
                let error_msg = format!("Failed to parse CID: {}", e);
                tracing::warn!(
                    peer_id = %peer_id,
                    cid_bytes_len = request.cid.len(),
                    error = %e,
                    "Failed to parse CID from PushLog request - sending error response"
                );
                let reply = PushLogReply::error(&request.message_id, &error_msg);
                if let Err(send_err) = self
                    .runtime
                    .transport
                    .send_pushlog_response(token, reply)
                    .await
                {
                    tracing::warn!(
                        peer_id = %peer_id,
                        error = %send_err,
                        "Failed to send error response for invalid CID"
                    );
                }
                return Err(crate::error::Error::InvalidCid(error_msg));
            }
        };

        tracing::trace!(?cid, "Parsed valid CID from PushLog request");

        let broadcast = PushLogBroadcast::from_request(&request);
        // A push refused for good is answered with the refusal. A document
        // the receive gate skips is a deliberate skip: the push is answered
        // as handled. Either way nothing of it is stored or fetched.
        // A gate that cannot decide still answers: its error goes back to the
        // sender as a document failure, so the push stays retryable.
        let process_result = if let Some(refusal) = self.arrival_refusal(&broadcast).await {
            Err(refusal)
        } else {
            match self.gate_arrival(&broadcast).await {
                Ok(true) => {
                    self.manager
                        .process_pushlog_from_dag_provider(
                            &broadcast,
                            Some(peer_id.as_str()),
                            is_explicit_replicator,
                            None,
                        )
                        .await
                }
                Ok(false) => Ok(()),
                Err(error) => Err(error),
            }
        };

        if let Some(e) = process_result
            .as_ref()
            .err()
            .filter(|error| !error.is_arrival_refusal())
        {
            tracing::warn!(
                peer_id = %peer_id,
                doc_id = %request.doc_id,
                collection_id = %request.collection_id,
                cid = %cid,
                error = %e,
                "PushLog request processing failed"
            );
        }

        let reply = build_pushlog_reply(
            &request.message_id,
            &process_result,
            request.supports_retry_after,
        );

        if let Err(e) = self
            .runtime
            .transport
            .send_pushlog_response(token, reply)
            .await
        {
            tracing::warn!(
                peer_id = %peer_id,
                doc_id = %request.doc_id,
                error = %e,
                "Failed to send PushLog response"
            );
        } else {
            tracing::trace!(
                peer_id = %peer_id,
                doc_id = %request.doc_id,
                "Sent PushLog response"
            );
        }

        process_result
    }

    pub(super) async fn handle_two_stream_request(
        &self,
        peer_id: PeerId,
        request: crate::message::PushLogRequest,
        token: Option<T::ResponseToken>,
        is_explicit_replicator: bool,
        explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
    ) -> Result<()> {
        tracing::debug!(
            peer_id = %peer_id,
            doc_id = %request.doc_id,
            collection_id = %request.collection_id,
            message_id = %request.message_id,
            "Received PushLog request via two-stream protocol (Go compatibility)"
        );

        // Go's direct replicator comm channel calls `processPushlogRequest`
        // with `isReplicator=true`, which skips the receiver-side pre-merge
        // collection access check. This two-stream protocol is that direct
        // replicator channel in Rust. Keep pubsub PushLog ingress guarded
        // above, and keep merge-time ACP/explicit replay checks downstream.

        // Parse CID
        let cid = match Cid::try_from(request.cid.as_ref()) {
            Ok(cid) => {
                self.access.peer_state.peer_has_cid(peer_id.as_str(), cid);
                cid
            }
            Err(e) => {
                let error_msg = format!("Failed to parse CID: {}", e);
                tracing::warn!(
                    peer_id = %peer_id,
                    cid_bytes_len = request.cid.len(),
                    error = %e,
                    "Failed to parse CID from two-stream request - sending error response"
                );
                let mut reply = PushLogReply::error(&request.message_id, &error_msg);
                if let Err(sign_err) = sign_with_transport(&self.runtime.transport, &mut reply) {
                    tracing::error!(error = %sign_err, "Failed to sign invalid CID response");
                }
                self.send_two_stream_reply(&peer_id, reply, token).await;
                return Err(crate::error::Error::InvalidCid(error_msg));
            }
        };

        tracing::trace!(?cid, "Parsed valid CID from two-stream request");

        let explicit_replay_authorization = explicit_replay_authorization.or_else(|| {
            verify_embedded_replay_capability(
                &request,
                peer_id.as_str(),
                self.runtime.transport.local_peer_id().as_str(),
            )
        });
        // Like handle_pushlog_request, consult the receiver's registration
        // for this peer and collection. This ordinary flag applies to a new
        // root, not an upgrade of an already pending root.
        let is_explicit_replicator = is_explicit_replicator
            || explicit_replay_authorization.is_some()
            || self.is_registered_replicator(peer_id.as_str(), &request.collection_id);
        let broadcast = PushLogBroadcast::from_request(&request);
        // A replicator's direct push meets the receive gate too.
        let process_result = if let Some(refusal) = self.arrival_refusal(&broadcast).await {
            Err(refusal)
        } else {
            match self.gate_arrival(&broadcast).await {
                Ok(true) => {
                    self.manager
                        .process_pushlog_from_dag_provider(
                            &broadcast,
                            Some(peer_id.as_str()),
                            is_explicit_replicator,
                            explicit_replay_authorization,
                        )
                        .await
                }
                Ok(false) => Ok(()),
                Err(error) => Err(error),
            }
        };

        let mut reply = build_pushlog_reply(
            &request.message_id,
            &process_result,
            request.supports_retry_after,
        );

        if let Err(e) = sign_with_transport(&self.runtime.transport, &mut reply) {
            tracing::error!(
                peer_id = %peer_id,
                error = %e,
                "Failed to sign two-stream response"
            );
            return Err(e);
        }

        self.send_two_stream_reply(&peer_id, reply, token).await;

        process_result
    }

    /// Send a two-stream reply on the request stream; a request that carried
    /// no stream has nowhere to be answered.
    pub(in crate::sync::coordinator) async fn send_two_stream_reply(
        &self,
        peer_id: &PeerId,
        reply: PushLogReply,
        token: Option<T::ResponseToken>,
    ) {
        let send_result = match token {
            Some(token) => {
                self.runtime
                    .transport
                    .send_pushlog_response(token, reply)
                    .await
            }
            None => Err(crate::transport::no_reply_stream("two-stream")),
        };

        if let Err(e) = send_result {
            if e.is_connection_like() {
                tracing::debug!(
                    peer_id = %peer_id,
                    error = %e,
                    "Peer disconnected before the two-stream response could be sent"
                );
            } else {
                tracing::warn!(
                    peer_id = %peer_id,
                    error = %e,
                    "Failed to send two-stream response"
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/sync_pushlog.rs"]
mod tests;
