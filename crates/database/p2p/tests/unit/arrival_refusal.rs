//! A push refused for good as it arrives: its sender is answered with the
//! refusal, the refusal is counted, and nothing of the push is stored or
//! fetched (`crates/database/p2p/src/sync/coordinator/receive_gate.rs`
//! `arrival_refusal`, `proofs/tla/ReceiveGate.tla` `Arrive`).

use defra_core::merge::MergeOutcome;

use super::*;
use crate::sync::receive_gate::{ArrivalRefusal, GateBlocks, ReceiveGate};

const COLLECTION: &str = "col-log";

/// A gate that skips nothing, and refuses every head as an unsigned
/// document of a collection under a policy when `refuses`.
struct SignedOnly {
    refuses: bool,
}

#[async_trait]
impl ReceiveGate for SignedOnly {
    async fn allows(
        &self,
        _collection_id: &str,
        _doc_id: &str,
        _head: &[u8],
        _blocks: &dyn GateBlocks,
    ) -> crate::error::Result<bool> {
        Ok(true)
    }

    async fn refusal(
        &self,
        _collection_id: &str,
        _doc_id: &str,
        _head: &[u8],
    ) -> Option<ArrivalRefusal> {
        self.refuses.then_some(ArrivalRefusal::UnsignedUnderPolicy)
    }
}

fn coordinator(
    refuses: bool,
    peer_state: Arc<PeerStateTracker>,
) -> SyncCoordinator<TestBlockstore, NoopTransport> {
    let (coordinator, _events) = create_test_coordinator(
        AccessMode::Open,
        Arc::new(ReplicatorRegistry::new()),
        peer_state,
    );
    coordinator.set_receive_gate(Arc::new(SignedOnly { refuses }));
    coordinator
        .subscriptions
        .collections
        .insert_live(COLLECTION);
    coordinator
}

/// A gate whose catalog read fails, so it can neither allow nor refuse.
struct Unavailable;

#[async_trait]
impl ReceiveGate for Unavailable {
    async fn allows(
        &self,
        _collection_id: &str,
        _doc_id: &str,
        _head: &[u8],
        _blocks: &dyn GateBlocks,
    ) -> crate::error::Result<bool> {
        Err(Error::ReceiveGateUnavailable("catalog read failed".into()))
    }
}

fn request(cid: Cid, block: Vec<u8>) -> PushLogRequest {
    let mut request = PushLogRequest::new(
        "doc".to_string(),
        bytes::Bytes::from(cid.to_bytes()),
        COLLECTION.to_string(),
        "creator".to_string(),
        bytes::Bytes::from(block),
    );
    request.message_id = "push-1".to_string();
    request
}

fn two_stream(cid: Cid, block: Vec<u8>) -> TransportEvent<usize> {
    TransportEvent::TwoStreamRequest {
        peer_id: random_peer_id(),
        request: request(cid, block),
        token: Some(0),
        is_explicit_replicator: true,
        explicit_replay_authorization: None,
    }
}

async fn refused_count(coordinator: &SyncCoordinator<TestBlockstore, NoopTransport>) -> u64 {
    coordinator.sync_status().await.unsigned_documents_refused
}

async fn kept_nothing(
    coordinator: &SyncCoordinator<TestBlockstore, NoopTransport>,
    head: &Cid,
) -> bool {
    !coordinator.manager().blockstore().has(head).await.unwrap()
        && coordinator.manager().pending_dag_snapshot(head).is_none()
}

/// A replicator's push the gate refuses is answered with the refusal, in a
/// signed reply, counted, and leaves nothing behind.
#[nuclei::test(threads = 0)]
async fn a_two_stream_push_refused_as_unsigned_is_answered_and_counted() {
    let coordinator = coordinator(true, Arc::new(PeerStateTracker::new()));
    let ((head_cid, head), _) = gated_document();

    let result = coordinator
        .handle_transport_event(two_stream(head_cid, head))
        .await;

    let Err(error) = result else {
        panic!("a refused push is reported as a refusal");
    };
    assert!(
        matches!(
            &error,
            Error::UnsignedDocumentRefused { collection_id, doc_id }
                if collection_id == COLLECTION && doc_id == "doc"
        ),
        "{error:?}"
    );
    assert!(error.is_arrival_refusal());
    let replies = coordinator.runtime.transport.two_stream_replies();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].message_id, "push-1");
    assert_eq!(
        replies[0].err_message.as_deref(),
        Some(MergeOutcome::UNSIGNED_UNDER_POLICY)
    );
    assert!(replies[0].signature.is_some(), "the refusal is signed");
    assert_eq!(refused_count(&coordinator).await, 1);
    assert!(kept_nothing(&coordinator, &head_cid).await);
}

/// A direct push on the PushLog stream is answered and counted the same way.
#[nuclei::test(threads = 0)]
async fn a_pushlog_request_refused_as_unsigned_is_answered_and_counted() {
    let coordinator = coordinator(true, Arc::new(PeerStateTracker::new()));
    let ((head_cid, head), _) = gated_document();

    let result = coordinator
        .handle_transport_event(TransportEvent::PushLogRequest {
            peer_id: random_peer_id(),
            request: request(head_cid, head),
            token: 0,
        })
        .await;

    assert!(
        matches!(result, Err(Error::UnsignedDocumentRefused { .. })),
        "{result:?}"
    );
    let replies = coordinator.runtime.transport.pushlog_replies();
    assert_eq!(replies.len(), 1);
    assert_eq!(
        replies[0].err_message.as_deref(),
        Some(MergeOutcome::UNSIGNED_UNDER_POLICY)
    );
    assert_eq!(refused_count(&coordinator).await, 1);
    assert!(kept_nothing(&coordinator, &head_cid).await);
}

/// A push the gate does not refuse is taken as before: answered as a
/// success, its head kept and its blocks to be fetched, nothing counted.
#[nuclei::test(threads = 0)]
async fn a_push_the_gate_does_not_refuse_is_handled_as_before() {
    let coordinator = coordinator(false, Arc::new(PeerStateTracker::new()));
    let ((head_cid, head), _) = gated_document();

    coordinator
        .handle_transport_event(two_stream(head_cid, head))
        .await
        .unwrap();

    let replies = coordinator.runtime.transport.two_stream_replies();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].err_message, None);
    assert_eq!(refused_count(&coordinator).await, 0);
    assert!(coordinator
        .manager()
        .pending_dag_snapshot(&head_cid)
        .is_some());
}

/// A head that does not match its CID is not judged: the ingest refuses it
/// with the CID error, and no refusal is counted.
#[nuclei::test(threads = 0)]
async fn a_head_not_matching_its_cid_is_not_refused_as_unsigned() {
    let coordinator = coordinator(true, Arc::new(PeerStateTracker::new()));
    let ((head_cid, _), (_, field)) = gated_document();

    let result = coordinator
        .handle_transport_event(two_stream(head_cid, field))
        .await;

    assert!(
        matches!(result, Err(Error::BlockCidMismatch { .. })),
        "{result:?}"
    );
    assert_eq!(refused_count(&coordinator).await, 0);
}

/// Gossip has no reply: a refused head is dropped and counted, and nothing
/// of it is stored or fetched.
#[nuclei::test(threads = 0)]
async fn a_gossip_head_refused_as_unsigned_is_dropped_and_counted() {
    let peer_state = Arc::new(PeerStateTracker::new());
    let origin = random_peer_id();
    peer_state.peer_connected(origin.as_str());
    let coordinator = coordinator(true, peer_state);
    let ((head_cid, head), _) = gated_document();
    let mut message = PushLogBroadcast::from_request(&request(head_cid, head));
    message.authenticate_source_peer(origin.to_string());
    message.authenticate_origin_peer(origin.to_string());

    coordinator
        .handle_transport_event(TransportEvent::GossipMessage {
            propagation_source: origin,
            message_id: MessageId::new("gossip".to_string()),
            topic: COLLECTION.to_string(),
            message,
        })
        .await
        .unwrap();

    assert_eq!(refused_count(&coordinator).await, 1);
    assert!(kept_nothing(&coordinator, &head_cid).await);
    assert!(coordinator.runtime.transport.pushlog_replies().is_empty());
}

/// A gate that cannot decide still answers its sender: the error goes back
/// as a document failure on both push streams, so the push stays retryable
/// instead of being dropped with the reply token.
#[nuclei::test(threads = 0)]
async fn an_undecided_gate_answers_both_push_streams() {
    let (coordinator, _events) = create_test_coordinator(
        AccessMode::Open,
        Arc::new(ReplicatorRegistry::new()),
        Arc::new(PeerStateTracker::new()),
    );
    coordinator.set_receive_gate(Arc::new(Unavailable));
    coordinator
        .subscriptions
        .collections
        .insert_live(COLLECTION);
    let ((head_cid, head), _) = gated_document();

    let two_stream = coordinator
        .handle_transport_event(two_stream(head_cid, head.clone()))
        .await;
    assert!(
        matches!(two_stream, Err(Error::ReceiveGateUnavailable(_))),
        "{two_stream:?}"
    );
    let replies = coordinator.runtime.transport.two_stream_replies();
    assert_eq!(replies.len(), 1);
    assert_eq!(
        replies[0].err_message.as_deref(),
        Some("receive gate unavailable: catalog read failed")
    );
    assert!(replies[0].signature.is_some(), "the failure is signed");

    let pushlog = coordinator
        .handle_transport_event(TransportEvent::PushLogRequest {
            peer_id: random_peer_id(),
            request: request(head_cid, head),
            token: 0,
        })
        .await;
    assert!(
        matches!(pushlog, Err(Error::ReceiveGateUnavailable(_))),
        "{pushlog:?}"
    );
    let replies = coordinator.runtime.transport.pushlog_replies();
    assert_eq!(replies.len(), 2, "both streams are answered");
    assert_eq!(
        replies[1].err_message.as_deref(),
        Some("receive gate unavailable: catalog read failed")
    );
    assert_eq!(
        coordinator.sync_status().await.unsigned_documents_refused,
        0,
        "a gate that cannot decide counts no refusal"
    );
    assert!(kept_nothing(&coordinator, &head_cid).await);
}
