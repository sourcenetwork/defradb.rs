use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cid::Cid;
use multihash_codetable::{Code, MultihashDigest};

use super::{DynResponseToken, DynTransport};
use crate::error::{Error, Result};
use crate::message::{
    BranchableSyncReply, BranchableSyncRequest, DocSyncReply, DocSyncRequest, HeldCids,
    ManageMutateOp, ManageQueryOp, ManageQueryReply, ManageQueryRequest, ManageReply,
    ManageRequest, PushLogBroadcast, PushLogReply, PushLogRequest, PushSEArtifactsRequest,
    QuerySEArtifactsReply, QuerySEArtifactsRequest,
};
use crate::replicator::ReplicatorInfo;
use crate::topics::DefraTopic;
use crate::transport::{
    DisconnectGateSnapshot, InboundClassSnapshot, MessageId, P2PTransport, PeerAddr,
    PeerConnectionInfo, PeerFetchStats, PeerId, TransportEvent,
};
use crate::QueryId;

struct DropToken {
    id: u64,
    dropped: Arc<AtomicBool>,
}

impl Drop for DropToken {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[derive(Clone)]
struct StubTransport {
    peer_id: PeerId,
    spent_token: Arc<AtomicU64>,
    defaulted_calls: Arc<AtomicUsize>,
}

impl StubTransport {
    fn new() -> Self {
        Self {
            peer_id: PeerId::new("stub-peer".to_string()),
            spent_token: Arc::new(AtomicU64::new(0)),
            defaulted_calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl P2PTransport for StubTransport {
    type ResponseToken = DropToken;

    fn local_peer_id(&self) -> &PeerId {
        &self.peer_id
    }

    fn local_public_key_proto(&self) -> &[u8] {
        b"stub-key"
    }

    fn sign(&self, _data: &[u8]) -> Result<Vec<u8>> {
        Ok(vec![1, 2, 3])
    }

    async fn dial(&self, _peer_id: &PeerId, _addrs: Vec<PeerAddr>) -> Result<()> {
        Ok(())
    }

    async fn disconnect(&self, _peer_id: &PeerId) -> Result<()> {
        Ok(())
    }

    fn parse_dial_addr(&self, addr: &str) -> Result<(PeerId, Vec<PeerAddr>)> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok((
            PeerId::new(addr.to_string()),
            vec![PeerAddr::new(addr.to_string())],
        ))
    }

    async fn connected_peers(&self) -> Result<Vec<PeerId>> {
        Ok(Vec::new())
    }

    async fn inbound_budget(&self) -> Result<Vec<InboundClassSnapshot>> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![InboundClassSnapshot {
            class: "stub",
            capacity_bytes: 1,
            held_bytes: 0,
            held_bytes_high_water: 0,
            busy_resets: 0,
            oversized_resets: 0,
        }])
    }

    async fn disconnect_gate(&self) -> Result<Option<DisconnectGateSnapshot>> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some(DisconnectGateSnapshot::default()))
    }

    async fn fetch_stats(&self) -> Result<Vec<PeerFetchStats>> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![PeerFetchStats::default()])
    }

    async fn peer_connection(&self, _peer_id: &PeerId) -> Result<Option<PeerConnectionInfo>> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some(PeerConnectionInfo {
            path: "direct",
            remote_address: None,
            open_connections: 1,
            rtt_micros: None,
            bytes_sent: None,
            bytes_received: None,
            dialed_by_us: None,
            connected_for_secs: None,
        }))
    }

    async fn listen_addresses(&self) -> Result<Vec<PeerAddr>> {
        Ok(Vec::new())
    }

    async fn poll_until_connected(&self, _peer_id: &PeerId, _timeout: Duration) -> Result<()> {
        Ok(())
    }

    async fn peer_addresses(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn subscribe(&self, _topic: DefraTopic) -> Result<bool> {
        Ok(true)
    }

    async fn unsubscribe(&self, _topic: DefraTopic) -> Result<bool> {
        Ok(true)
    }

    async fn publish(&self, _topic: DefraTopic, _msg: PushLogBroadcast) -> Result<MessageId> {
        Ok(MessageId::new("msg".to_string()))
    }

    async fn publish_raw(&self, _topic: String, _data: Vec<u8>) -> Result<MessageId> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(MessageId::new("raw".to_string()))
    }

    fn max_raw_publish(&self) -> Option<usize> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Some(4096)
    }

    async fn subscribe_raw(&self, _topic: String) -> Result<bool> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }

    async fn register_pubsub_rpc_topic(&self, _topic: String) -> Result<()> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn topic_peers(&self, _topic: DefraTopic) -> Result<Vec<PeerId>> {
        Ok(Vec::new())
    }

    async fn send_pushlog_response(
        &self,
        token: Self::ResponseToken,
        _reply: PushLogReply,
    ) -> Result<()> {
        self.spent_token.store(token.id, Ordering::SeqCst);
        Ok(())
    }

    async fn send_two_stream_request(
        &self,
        _peer_id: &PeerId,
        _req: PushLogRequest,
    ) -> Result<PushLogReply> {
        Ok(PushLogReply::success("msg"))
    }

    async fn send_doc_sync_request(&self, _peer_id: &PeerId, _req: DocSyncRequest) -> Result<()> {
        Ok(())
    }

    async fn send_branchable_sync_request(
        &self,
        _peer_id: &PeerId,
        _req: BranchableSyncRequest,
    ) -> Result<()> {
        Ok(())
    }

    async fn send_car_response_token(
        &self,
        _token: Self::ResponseToken,
        _car_data: Vec<u8>,
    ) -> Result<()> {
        Ok(())
    }

    async fn send_doc_sync_response_token(
        &self,
        _token: Self::ResponseToken,
        _reply: DocSyncReply,
    ) -> Result<()> {
        Ok(())
    }

    async fn send_branchable_sync_response_token(
        &self,
        _token: Self::ResponseToken,
        _reply: BranchableSyncReply,
    ) -> Result<()> {
        Ok(())
    }

    async fn send_se_artifacts(
        &self,
        _peer_id: &PeerId,
        _req: PushSEArtifactsRequest,
    ) -> Result<()> {
        Ok(())
    }

    async fn send_se_query_request(
        &self,
        _peer_id: &PeerId,
        _req: QuerySEArtifactsRequest,
    ) -> Result<()> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn send_se_query_response(
        &self,
        _peer_id: &PeerId,
        _token: Option<Self::ResponseToken>,
        _reply: QuerySEArtifactsReply,
    ) -> Result<()> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn send_manage_request(&self, _peer_id: &PeerId, _req: ManageRequest) -> Result<()> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn send_manage_response(
        &self,
        _peer_id: &PeerId,
        _token: Option<Self::ResponseToken>,
        _reply: ManageReply,
    ) -> Result<()> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn send_manage_query_request(
        &self,
        _peer_id: &PeerId,
        _req: ManageQueryRequest,
    ) -> Result<()> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn send_manage_query_response(
        &self,
        _peer_id: &PeerId,
        _token: Option<Self::ResponseToken>,
        _reply: ManageQueryReply,
    ) -> Result<()> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn sync_blocks(
        &self,
        _root: Cid,
        _providers: Vec<PeerId>,
        _missing: Vec<Cid>,
    ) -> Result<QueryId> {
        Ok(QueryId(1))
    }

    async fn sync_blocks_within(
        &self,
        _root: Cid,
        _providers: Vec<PeerId>,
        _missing: Vec<Cid>,
        _max_depth: u32,
        _held: HeldCids,
    ) -> Result<QueryId> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(QueryId(77))
    }

    async fn cancel_sync(&self, _query_id: QueryId) -> Result<bool> {
        Ok(false)
    }

    async fn create_replicator(&self, _peer_id: &PeerId, _collections: Vec<String>) -> Result<()> {
        Ok(())
    }

    async fn create_replicator_info(&self, _peer_id: &PeerId, _info: ReplicatorInfo) -> Result<()> {
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn set_replicator_info_at(
        &self,
        _peer_id: &PeerId,
        info: Option<ReplicatorInfo>,
        generation: u64,
        removal: Option<Vec<String>>,
    ) -> Result<Option<ReplicatorInfo>> {
        assert_eq!(generation, 42);
        assert_eq!(removal, Some(vec!["posts".to_owned()]));
        self.defaulted_calls.fetch_add(1, Ordering::SeqCst);
        Ok(info)
    }

    async fn delete_replicator(&self, _peer_id: &PeerId) -> Result<()> {
        Ok(())
    }

    async fn list_replicators(&self) -> Result<Vec<ReplicatorInfo>> {
        Ok(Vec::new())
    }

    async fn get_replicator(&self, _peer_id: &PeerId) -> Result<Option<ReplicatorInfo>> {
        Ok(None)
    }

    async fn remove_replicator_collections(
        &self,
        _peer_id: &PeerId,
        _collections: Vec<String>,
    ) -> Result<bool> {
        Ok(false)
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn from_transport_does_not_double_wrap_and_downcasts() {
    let first = DynTransport::from_transport(StubTransport::new());
    let second = DynTransport::from_transport(first.clone());
    assert!(Arc::ptr_eq(&first.inner, &second.inner));
    assert!(first.downcast_ref::<StubTransport>().is_some());
    assert!(second.downcast_ref::<StubTransport>().is_some());
}

#[test]
fn dyn_response_token_round_trip_and_no_double_box() {
    let token = DynResponseToken::new(42_usize);
    let rewrapped = DynResponseToken::new(token);
    let recovered = rewrapped.into_inner::<usize>().unwrap();
    assert_eq!(recovered, 42);
}

#[test]
fn dyn_response_token_into_inner_self_preserves_inner_token() {
    let token = DynResponseToken::new(17_usize);
    let same = token.into_inner::<DynResponseToken>().unwrap();
    assert_eq!(same.into_inner::<usize>().unwrap(), 17);
}

#[test]
fn dyn_response_token_drop_runs_inner_drop() {
    let dropped = Arc::new(AtomicBool::new(false));
    let token = DynResponseToken::new(DropToken {
        id: 7,
        dropped: dropped.clone(),
    });
    assert!(!dropped.load(Ordering::SeqCst));
    drop(token);
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn dyn_response_token_mismatch_returns_typed_err_and_drops_inner() {
    let dropped = Arc::new(AtomicBool::new(false));
    let token = DynResponseToken::new(DropToken {
        id: 9,
        dropped: dropped.clone(),
    });
    let err = token.into_inner::<usize>().unwrap_err();
    assert!(matches!(err, Error::ResponseTokenMismatch { .. }));
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn transport_event_into_dyn_preserves_and_drops_tokens() {
    let dropped = Arc::new(AtomicBool::new(false));
    let event = TransportEvent::DocSyncRequest {
        peer_id: PeerId::new("peer-1".to_string()),
        request: DocSyncRequest::new(vec!["doc-1".to_string()]),
        token: Some(DropToken {
            id: 55,
            dropped: dropped.clone(),
        }),
    };
    let erased = event.into_dyn();
    let TransportEvent::DocSyncRequest {
        token: Some(token), ..
    } = erased
    else {
        panic!("expected DocSyncRequest with token");
    };
    assert!(!dropped.load(Ordering::SeqCst));
    let inner = token.into_inner::<DropToken>().unwrap();
    assert_eq!(inner.id, 55);
    drop(inner);
    assert!(dropped.load(Ordering::SeqCst));
}

#[nuclei::test]
async fn dyn_transport_forwards_token_and_rejects_mismatch_without_panic() {
    let stub = StubTransport::new();
    let dyn_transport = DynTransport::from_transport(stub.clone());
    let dropped = Arc::new(AtomicBool::new(false));
    let ok_token = DynResponseToken::new(DropToken {
        id: 99,
        dropped: dropped.clone(),
    });
    let reply = PushLogReply::success("msg");

    dyn_transport
        .send_pushlog_response(ok_token, reply.clone())
        .await
        .unwrap();
    assert_eq!(stub.spent_token.load(Ordering::SeqCst), 99);
    assert!(dropped.load(Ordering::SeqCst));

    let bad_token = DynResponseToken::new(123_usize);
    let err = dyn_transport
        .send_pushlog_response(bad_token, reply)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::ResponseTokenMismatch { .. }));
}

#[nuclei::test]
async fn dyn_transport_forwards_every_defaulted_method_override() {
    let stub = StubTransport::new();
    let dyn_transport = DynTransport::from_transport(stub.clone());
    let peer = PeerId::new("peer-1".to_string());
    let cid = Cid::new_v1(0x71, Code::Sha2_256.digest(b"block"));

    assert!(dyn_transport.parse_dial_addr("peer-1").is_ok());
    assert_eq!(dyn_transport.inbound_budget().await.unwrap().len(), 1);
    assert!(dyn_transport.disconnect_gate().await.unwrap().is_some());
    assert_eq!(dyn_transport.fetch_stats().await.unwrap().len(), 1);
    assert!(dyn_transport
        .peer_connection(&peer)
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        dyn_transport.publish_raw("t".into(), vec![]).await.unwrap(),
        MessageId::new("raw".to_string())
    );
    assert_eq!(dyn_transport.max_raw_publish(), Some(4096));
    assert!(dyn_transport.subscribe_raw("t".into()).await.unwrap());
    dyn_transport
        .register_pubsub_rpc_topic("t".into())
        .await
        .unwrap();
    dyn_transport
        .send_se_query_request(&peer, QuerySEArtifactsRequest::new("c", vec![]))
        .await
        .unwrap();
    dyn_transport
        .send_se_query_response(&peer, None, QuerySEArtifactsReply::success("m", vec![]))
        .await
        .unwrap();
    dyn_transport
        .send_manage_request(
            &peer,
            ManageRequest::new(
                ManageMutateOp::CollectionAdd {
                    collection_ids: vec![],
                },
                vec![],
            ),
        )
        .await
        .unwrap();
    dyn_transport
        .send_manage_response(&peer, None, ManageReply::success("m"))
        .await
        .unwrap();
    dyn_transport
        .send_manage_query_request(
            &peer,
            ManageQueryRequest::new(ManageQueryOp::CollectionList, vec![]),
        )
        .await
        .unwrap();
    dyn_transport
        .send_manage_query_response(&peer, None, ManageQueryReply::error("m", "err"))
        .await
        .unwrap();
    assert_eq!(
        dyn_transport
            .sync_blocks_within(cid, vec![peer.clone()], vec![cid], 1, HeldCids::default())
            .await
            .unwrap(),
        QueryId(77)
    );
    dyn_transport
        .create_replicator_info(&peer, ReplicatorInfo::from_raw("p".into(), vec![], vec![]))
        .await
        .unwrap();

    let info = ReplicatorInfo::from_raw("p".into(), vec!["users".into()], vec![]);
    let applied = dyn_transport
        .set_replicator_info_at(&peer, Some(info), 42, Some(vec!["posts".into()]))
        .await
        .unwrap();
    assert!(applied.is_some());
    assert_eq!(stub.defaulted_calls.load(Ordering::SeqCst), 18);
}
