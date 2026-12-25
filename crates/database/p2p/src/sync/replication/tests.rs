use super::handlers::{handle_block_received, process_event, process_merge_batch};
use super::*;
use crate::access::AccessMode;
use crate::error::Result as P2PResult;
use crate::message::{
    BranchableSyncReply, BranchableSyncRequest, DocSyncReply, DocSyncRequest, PushLogBroadcast,
    PushLogReply, PushLogRequest, PushSEArtifactsRequest,
};
use crate::replicator::EqOnlyFilterMatcher;
use crate::rt::mpsc;
use crate::sync::manager::SyncEvent;
use crate::sync::merge::{
    BlockMetadata, MergeBlock, MergeErrorDisposition, MergeHandler, MergeOutcome,
    RecoveredBlockMetadata,
};
use crate::topics::DefraTopic;
use crate::transport::{MessageId, P2PTransport, PeerAddr, PeerId, TransportEvent};
use crate::ExplicitReplayAuthorization;
use crate::QueryId;
use crate::ReplicatorInfo;
use async_trait::async_trait;
use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use regolith::sync::OnceCell;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use storage::RegolithStore;

#[path = "continuation_tests.rs"]
mod continuation_tests;

#[path = "forward_tests.rs"]
mod forward_tests;

fn test_cid() -> Cid {
    Cid::from_str("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi").unwrap()
}

/// Generate distinct test CIDs by hashing different data.
fn make_cid(data: &[u8]) -> Cid {
    use multihash_codetable::{Code, MultihashDigest};
    let hash = Code::Sha2_256.digest(data);
    Cid::new_v1(0x55, hash) // 0x55 = raw codec
}

/// Test merge handler that tracks calls
struct TestMergeHandler {
    call_count: AtomicUsize,
    last_explicit_replicator: AtomicBool,
    should_succeed: bool,
    should_skip: bool,
}

impl TestMergeHandler {
    fn new(should_succeed: bool, should_skip: bool) -> Self {
        Self {
            call_count: AtomicUsize::new(0),
            last_explicit_replicator: AtomicBool::new(false),
            should_succeed,
            should_skip,
        }
    }

    fn calls(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }

    fn last_explicit_replicator(&self) -> bool {
        self.last_explicit_replicator.load(Ordering::SeqCst)
    }
}

struct SlowMergeHandler {
    call_count: AtomicUsize,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
}

impl SlowMergeHandler {
    fn new() -> Self {
        Self {
            call_count: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }

    fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }

    fn record_in_flight(&self, current: usize) {
        let mut observed = self.max_in_flight.load(Ordering::SeqCst);
        while current > observed {
            match self.max_in_flight.compare_exchange(
                observed,
                current,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(next) => observed = next,
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("TestError: {0}")]
struct TestError(String);

#[derive(Clone)]
struct NoopTransport {
    peer_id: PeerId,
    pubkey: Vec<u8>,
    publish_calls: Arc<AtomicUsize>,
    sync_blocks_calls: Arc<AtomicUsize>,
    replicators: Arc<kovan::Atom<Vec<ReplicatorInfo>>>,
    pushlog_requests: Arc<kovan_queue::seg_queue::SegQueue<(PeerId, PushLogRequest)>>,
}

impl NoopTransport {
    fn new() -> Self {
        Self {
            peer_id: PeerId::new("local-peer".to_string()),
            pubkey: vec![1, 2, 3],
            publish_calls: Arc::new(AtomicUsize::new(0)),
            sync_blocks_calls: Arc::new(AtomicUsize::new(0)),
            replicators: Arc::new(kovan::Atom::new(Vec::new())),
            pushlog_requests: Arc::new(kovan_queue::seg_queue::SegQueue::new()),
        }
    }

    fn publish_calls(&self) -> usize {
        self.publish_calls.load(Ordering::SeqCst)
    }

    fn set_replicators(&self, replicators: Vec<ReplicatorInfo>) {
        self.replicators.store(replicators);
    }

    fn take_pushlog_requests(&self) -> Vec<(PeerId, PushLogRequest)> {
        let mut requests = Vec::new();
        while let Some(request) = self.pushlog_requests.pop() {
            requests.push(request);
        }
        requests
    }

    async fn next_pushlog_request(&self) -> (PeerId, PushLogRequest) {
        loop {
            // Wait on the pop itself: a push that has claimed a cell but not
            // published it yet must not be mistaken for an empty queue.
            match self.pushlog_requests.try_pop() {
                Ok(request) => return request,
                Err(_) => crate::rt::yield_now().await,
            }
        }
    }
}

/// A `sync_blocks` request as issued: (providers, missing).
type RecordedSyncRequest = (Vec<PeerId>, Vec<Cid>);

/// A gate the test releases to let the handler's awaits finish.
#[derive(Clone, Default)]
struct Gate(Arc<regolith::sync::Notify>);

impl Gate {
    fn release(&self) {
        self.0.notify_waiters();
    }

    async fn wait(&self) {
        self.0.notified().await;
    }
}

/// A head provider that holds every document-heads lookup open until its gate
/// is released, so a test can observe the handler suspended in that await.
struct GatedHeads {
    gate: Gate,
    lookups: Arc<AtomicUsize>,
}

#[async_trait]
impl crate::sync::head_provider::DocumentHeadProvider for GatedHeads {
    async fn get_document_heads(&self, _doc_id: &str) -> P2PResult<Vec<Cid>> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.gate.wait().await;
        Ok(Vec::new())
    }

    async fn get_collection_heads(&self, _collection_id: &str) -> P2PResult<Vec<Cid>> {
        Ok(Vec::new())
    }
}

#[derive(Clone)]
struct PollFetchTransport {
    peer_id: PeerId,
    pubkey: Vec<u8>,
    blockstore: Arc<DefraBlockstore>,
    child_cid: Cid,
    child_data: Vec<u8>,
    source_blockstore: Option<Arc<DefraBlockstore>>,
    car_request_calls: Arc<AtomicUsize>,
    car_requested_cids: Arc<AtomicUsize>,
    car_present_blocks: Arc<AtomicUsize>,
    car_served_blocks: Arc<AtomicUsize>,
    car_filtered_blocks: Arc<AtomicUsize>,
    car_served_bytes: Arc<AtomicUsize>,
    sync_blocks_calls: Arc<AtomicUsize>,
    sync_requested_cids: Arc<AtomicUsize>,
    sync_requests: Arc<OnceCell<RecordedSyncRequest>>,
    /// Holds every `sync_blocks` request open, so a test can read state as of
    /// the first request.
    request_gate: Option<Gate>,
    sync_present_blocks: Arc<AtomicUsize>,
    sync_served_blocks: Arc<AtomicUsize>,
    sync_served_bytes: Arc<AtomicUsize>,
    sync_completion: Arc<kovan::AtomOption<crate::sync::manager::BlockSyncCompletionTracker>>,
    disconnected_peers: Arc<kovan::Atom<Vec<String>>>,
}

impl PollFetchTransport {
    fn new(blockstore: Arc<DefraBlockstore>, child_cid: Cid, child_data: Vec<u8>) -> Self {
        Self {
            peer_id: PeerId::new("local-peer".to_string()),
            pubkey: vec![1, 2, 3],
            blockstore,
            child_cid,
            child_data,
            source_blockstore: None,
            car_request_calls: Arc::new(AtomicUsize::new(0)),
            car_requested_cids: Arc::new(AtomicUsize::new(0)),
            car_present_blocks: Arc::new(AtomicUsize::new(0)),
            car_served_blocks: Arc::new(AtomicUsize::new(0)),
            car_filtered_blocks: Arc::new(AtomicUsize::new(0)),
            car_served_bytes: Arc::new(AtomicUsize::new(0)),
            sync_blocks_calls: Arc::new(AtomicUsize::new(0)),
            sync_requested_cids: Arc::new(AtomicUsize::new(0)),
            sync_requests: Arc::new(OnceCell::new()),
            request_gate: None,
            sync_present_blocks: Arc::new(AtomicUsize::new(0)),
            sync_served_blocks: Arc::new(AtomicUsize::new(0)),
            sync_served_bytes: Arc::new(AtomicUsize::new(0)),
            sync_completion: Arc::new(kovan::AtomOption::none()),
            disconnected_peers: Arc::new(kovan::Atom::new(Vec::new())),
        }
    }

    fn with_car_source(
        blockstore: Arc<DefraBlockstore>,
        source_blockstore: Arc<DefraBlockstore>,
    ) -> Self {
        Self {
            peer_id: PeerId::new("local-peer".to_string()),
            pubkey: vec![1, 2, 3],
            blockstore,
            child_cid: test_cid(),
            child_data: Vec::new(),
            source_blockstore: Some(source_blockstore),
            car_request_calls: Arc::new(AtomicUsize::new(0)),
            car_requested_cids: Arc::new(AtomicUsize::new(0)),
            car_present_blocks: Arc::new(AtomicUsize::new(0)),
            car_served_blocks: Arc::new(AtomicUsize::new(0)),
            car_filtered_blocks: Arc::new(AtomicUsize::new(0)),
            car_served_bytes: Arc::new(AtomicUsize::new(0)),
            sync_blocks_calls: Arc::new(AtomicUsize::new(0)),
            sync_requested_cids: Arc::new(AtomicUsize::new(0)),
            sync_requests: Arc::new(OnceCell::new()),
            request_gate: None,
            sync_present_blocks: Arc::new(AtomicUsize::new(0)),
            sync_served_blocks: Arc::new(AtomicUsize::new(0)),
            sync_served_bytes: Arc::new(AtomicUsize::new(0)),
            sync_completion: Arc::new(kovan::AtomOption::none()),
            disconnected_peers: Arc::new(kovan::Atom::new(Vec::new())),
        }
    }

    fn car_request_calls(&self) -> usize {
        self.car_request_calls.load(Ordering::SeqCst)
    }

    fn car_served_blocks(&self) -> usize {
        self.car_served_blocks.load(Ordering::SeqCst)
    }

    fn car_requested_cids(&self) -> usize {
        self.car_requested_cids.load(Ordering::SeqCst)
    }

    fn car_present_blocks(&self) -> usize {
        self.car_present_blocks.load(Ordering::SeqCst)
    }

    fn car_filtered_blocks(&self) -> usize {
        self.car_filtered_blocks.load(Ordering::SeqCst)
    }

    fn car_served_bytes(&self) -> usize {
        self.car_served_bytes.load(Ordering::SeqCst)
    }

    fn sync_blocks_calls(&self) -> usize {
        self.sync_blocks_calls.load(Ordering::SeqCst)
    }

    /// A transport that holds its block requests open until released.
    fn with_gate(mut self, gate: Gate) -> Self {
        self.request_gate = Some(gate);
        self
    }

    /// The `sync_blocks` requests issued, as (providers, missing).
    fn sync_requests(&self) -> Option<RecordedSyncRequest> {
        self.sync_requests.get().cloned()
    }

    fn sync_requested_cids(&self) -> usize {
        self.sync_requested_cids.load(Ordering::SeqCst)
    }

    fn sync_present_blocks(&self) -> usize {
        self.sync_present_blocks.load(Ordering::SeqCst)
    }

    fn sync_served_blocks(&self) -> usize {
        self.sync_served_blocks.load(Ordering::SeqCst)
    }

    fn sync_served_bytes(&self) -> usize {
        self.sync_served_bytes.load(Ordering::SeqCst)
    }

    fn set_sync_completion(&self, completion: crate::sync::manager::BlockSyncCompletionTracker) {
        self.sync_completion.store_some(completion);
    }

    fn signal_sync_complete(&self, query_id: QueryId) {
        let completion = self
            .sync_completion
            .load()
            .map(|completion| completion.clone());
        crate::rt::spawn(async move {
            // The real transport emits completion after `sync_blocks` returns
            // and the poll owner registers its waiter.
            crate::rt::yield_now().await;
            if let Some(completion) = completion {
                completion.complete(query_id, true);
            }
        })
        .detach();
    }
}

#[async_trait]
impl P2PTransport for PollFetchTransport {
    type ResponseToken = ();

    fn local_peer_id(&self) -> &PeerId {
        &self.peer_id
    }

    fn local_public_key_proto(&self) -> &[u8] {
        &self.pubkey
    }

    fn sign(&self, _data: &[u8]) -> P2PResult<Vec<u8>> {
        Ok(vec![0])
    }

    async fn dial(&self, _peer_id: &PeerId, _addrs: Vec<PeerAddr>) -> P2PResult<()> {
        Ok(())
    }

    async fn disconnect(&self, peer_id: &PeerId) -> P2PResult<()> {
        self.disconnected_peers.rcu(|peers| {
            let mut next = peers.clone();
            next.push(peer_id.to_string());
            next
        });
        Ok(())
    }

    async fn connected_peers(&self) -> P2PResult<Vec<PeerId>> {
        // This transport's fetch methods synchronously serve requests from the
        // fixed source used by the tests, so model that source as connected.
        Ok(vec![PeerId::new("source-peer".to_string())])
    }

    async fn listen_addresses(&self) -> P2PResult<Vec<PeerAddr>> {
        Ok(Vec::new())
    }

    async fn poll_until_connected(&self, _peer_id: &PeerId, _timeout: Duration) -> P2PResult<()> {
        Ok(())
    }

    async fn peer_addresses(&self) -> P2PResult<Vec<String>> {
        Ok(Vec::new())
    }

    async fn topic_peers(&self, _topic: DefraTopic) -> P2PResult<Vec<PeerId>> {
        Ok(Vec::new())
    }

    async fn subscribe(&self, _topic: DefraTopic) -> P2PResult<bool> {
        Ok(true)
    }

    async fn unsubscribe(&self, _topic: DefraTopic) -> P2PResult<bool> {
        Ok(true)
    }

    async fn publish(&self, _topic: DefraTopic, _msg: PushLogBroadcast) -> P2PResult<MessageId> {
        Ok(MessageId::new("noop".to_string()))
    }

    async fn send_pushlog_response(
        &self,
        _token: Self::ResponseToken,
        _reply: PushLogReply,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_two_stream_request(
        &self,
        _peer_id: &PeerId,
        _req: PushLogRequest,
    ) -> P2PResult<PushLogReply> {
        Ok(PushLogReply::success("noop"))
    }

    async fn send_doc_sync_request(
        &self,
        _peer_id: &PeerId,
        _req: DocSyncRequest,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_branchable_sync_request(
        &self,
        _peer_id: &PeerId,
        _req: BranchableSyncRequest,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_car_response_token(
        &self,
        _token: Self::ResponseToken,
        _car_data: Vec<u8>,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_doc_sync_response_token(
        &self,
        _token: Self::ResponseToken,
        _reply: DocSyncReply,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_branchable_sync_response_token(
        &self,
        _token: Self::ResponseToken,
        _reply: BranchableSyncReply,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_se_artifacts(
        &self,
        _peer_id: &PeerId,
        _req: PushSEArtifactsRequest,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn sync_blocks(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
    ) -> P2PResult<QueryId> {
        self.sync_blocks_within(
            root,
            providers,
            missing,
            0,
            crate::message::HeldCids::default(),
        )
        .await
    }

    /// Serves a block sync as a rooted provider does: the blocks the
    /// receiver names present are walked through, never sent.
    async fn sync_blocks_within(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        _max_depth: u32,
        held: crate::message::HeldCids,
    ) -> P2PResult<QueryId> {
        let _ = self.sync_requests.set((providers, missing.clone()));
        if let Some(gate) = &self.request_gate {
            gate.wait().await;
        }
        let present = &held.present;
        self.sync_blocks_calls.fetch_add(1, Ordering::SeqCst);
        self.sync_requested_cids
            .fetch_add(missing.len(), Ordering::SeqCst);
        // A rooted transport answers a request naming the root with the
        // root's closure, as pinc does.
        if missing.is_empty() || missing == [root] {
            if let Some(source) = &self.source_blockstore {
                let collected =
                    crate::sync::car::collect_dag_blocks_from_roots(source.as_ref(), &[root])
                        .await?;
                for (cid, data) in collected.blocks {
                    if present.contains(&cid) {
                        continue;
                    }
                    self.sync_present_blocks.fetch_add(1, Ordering::SeqCst);
                    self.blockstore
                        .put(&cid, &data)
                        .await
                        .map_err(|e| crate::error::Error::BlockstoreError(e.to_string()))?;
                    self.sync_served_blocks.fetch_add(1, Ordering::SeqCst);
                    self.sync_served_bytes
                        .fetch_add(data.len(), Ordering::SeqCst);
                }
            } else {
                self.sync_present_blocks.fetch_add(1, Ordering::SeqCst);
                self.blockstore
                    .put(&self.child_cid, &self.child_data)
                    .await
                    .map_err(|e| crate::error::Error::BlockstoreError(e.to_string()))?;
                self.sync_served_blocks.fetch_add(1, Ordering::SeqCst);
                self.sync_served_bytes
                    .fetch_add(self.child_data.len(), Ordering::SeqCst);
            }
            let query_id = QueryId(1);
            self.signal_sync_complete(query_id);
            return Ok(query_id);
        }
        for cid in missing {
            let data = if let Some(source) = &self.source_blockstore {
                source
                    .get(&cid)
                    .await
                    .map_err(|e| crate::error::Error::BlockstoreError(e.to_string()))?
            } else if cid == self.child_cid {
                Some(self.child_data.clone().into())
            } else {
                None
            };
            let Some(data) = data else {
                continue;
            };
            self.sync_present_blocks.fetch_add(1, Ordering::SeqCst);
            self.blockstore
                .put(&cid, &data)
                .await
                .map_err(|e| crate::error::Error::BlockstoreError(e.to_string()))?;
            self.sync_served_blocks.fetch_add(1, Ordering::SeqCst);
            self.sync_served_bytes
                .fetch_add(data.len(), Ordering::SeqCst);
        }
        let query_id = QueryId(1);
        self.signal_sync_complete(query_id);
        Ok(query_id)
    }

    async fn cancel_sync(&self, _query_id: QueryId) -> P2PResult<bool> {
        Ok(true)
    }

    async fn create_replicator(
        &self,
        _peer_id: &PeerId,
        _collections: Vec<String>,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn delete_replicator(&self, _peer_id: &PeerId) -> P2PResult<()> {
        Ok(())
    }

    async fn list_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
        Ok(Vec::new())
    }

    async fn get_replicator(&self, _peer_id: &PeerId) -> P2PResult<Option<ReplicatorInfo>> {
        Ok(None)
    }

    async fn remove_replicator_collections(
        &self,
        _peer_id: &PeerId,
        _collections: Vec<String>,
    ) -> P2PResult<bool> {
        Ok(false)
    }

    async fn shutdown(&self) -> P2PResult<()> {
        Ok(())
    }
}

#[async_trait]
impl P2PTransport for NoopTransport {
    type ResponseToken = ();

    fn local_peer_id(&self) -> &PeerId {
        &self.peer_id
    }

    fn local_public_key_proto(&self) -> &[u8] {
        &self.pubkey
    }

    fn sign(&self, _data: &[u8]) -> P2PResult<Vec<u8>> {
        Ok(vec![0])
    }

    async fn dial(&self, _peer_id: &PeerId, _addrs: Vec<PeerAddr>) -> P2PResult<()> {
        Ok(())
    }

    async fn disconnect(&self, _peer_id: &PeerId) -> P2PResult<()> {
        Ok(())
    }

    async fn connected_peers(&self) -> P2PResult<Vec<PeerId>> {
        Ok(Vec::new())
    }

    async fn listen_addresses(&self) -> P2PResult<Vec<PeerAddr>> {
        Ok(Vec::new())
    }

    async fn poll_until_connected(&self, _peer_id: &PeerId, _timeout: Duration) -> P2PResult<()> {
        Ok(())
    }

    async fn peer_addresses(&self) -> P2PResult<Vec<String>> {
        Ok(Vec::new())
    }

    async fn topic_peers(&self, _topic: DefraTopic) -> P2PResult<Vec<PeerId>> {
        Ok(Vec::new())
    }

    async fn subscribe(&self, _topic: DefraTopic) -> P2PResult<bool> {
        Ok(true)
    }

    async fn unsubscribe(&self, _topic: DefraTopic) -> P2PResult<bool> {
        Ok(true)
    }

    async fn publish(&self, _topic: DefraTopic, _msg: PushLogBroadcast) -> P2PResult<MessageId> {
        self.publish_calls.fetch_add(1, Ordering::SeqCst);
        Ok(MessageId::new("noop".to_string()))
    }

    async fn send_pushlog_response(
        &self,
        _token: Self::ResponseToken,
        _reply: PushLogReply,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_two_stream_request(
        &self,
        peer_id: &PeerId,
        req: PushLogRequest,
    ) -> P2PResult<PushLogReply> {
        self.pushlog_requests.push((peer_id.clone(), req));
        Ok(PushLogReply::success("noop"))
    }

    async fn send_doc_sync_request(
        &self,
        _peer_id: &PeerId,
        _req: DocSyncRequest,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_branchable_sync_request(
        &self,
        _peer_id: &PeerId,
        _req: BranchableSyncRequest,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_car_response_token(
        &self,
        _token: Self::ResponseToken,
        _car_data: Vec<u8>,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_doc_sync_response_token(
        &self,
        _token: Self::ResponseToken,
        _reply: DocSyncReply,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_branchable_sync_response_token(
        &self,
        _token: Self::ResponseToken,
        _reply: BranchableSyncReply,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn send_se_artifacts(
        &self,
        _peer_id: &PeerId,
        _req: PushSEArtifactsRequest,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn sync_blocks(
        &self,
        _root: Cid,
        _providers: Vec<PeerId>,
        _missing: Vec<Cid>,
    ) -> P2PResult<QueryId> {
        self.sync_blocks_calls.fetch_add(1, Ordering::SeqCst);
        Ok(QueryId(0))
    }

    async fn cancel_sync(&self, _query_id: QueryId) -> P2PResult<bool> {
        Ok(true)
    }

    async fn create_replicator(
        &self,
        _peer_id: &PeerId,
        _collections: Vec<String>,
    ) -> P2PResult<()> {
        Ok(())
    }

    async fn delete_replicator(&self, _peer_id: &PeerId) -> P2PResult<()> {
        Ok(())
    }

    async fn list_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
        Ok(self.replicators.load_clone())
    }

    async fn get_replicator(&self, _peer_id: &PeerId) -> P2PResult<Option<ReplicatorInfo>> {
        Ok(None)
    }

    async fn remove_replicator_collections(
        &self,
        _peer_id: &PeerId,
        _collections: Vec<String>,
    ) -> P2PResult<bool> {
        Ok(false)
    }

    async fn shutdown(&self) -> P2PResult<()> {
        Ok(())
    }
}

struct RetryThenMergeHandler {
    call_count: AtomicUsize,
    yielding_root: Option<Cid>,
    yield_turns: usize,
    yielded_calls: AtomicUsize,
}

struct ErrorThenMergeHandler {
    call_count: AtomicUsize,
    disposition: MergeErrorDisposition,
}

impl ErrorThenMergeHandler {
    fn new(disposition: MergeErrorDisposition) -> Self {
        Self {
            call_count: AtomicUsize::new(0),
            disposition,
        }
    }
}

impl RetryThenMergeHandler {
    fn new() -> Self {
        Self {
            call_count: AtomicUsize::new(0),
            yielding_root: None,
            yield_turns: 0,
            yielded_calls: AtomicUsize::new(0),
        }
    }

    fn yielding(root: Cid, turns: usize) -> Self {
        Self {
            yielding_root: Some(root),
            yield_turns: turns,
            ..Self::new()
        }
    }
}

/// Merge handler that always returns a deterministic content rejection.
struct RejectingMergeHandler {
    reason: String,
}

impl RejectingMergeHandler {
    fn new(reason: &str) -> Self {
        Self {
            reason: reason.to_string(),
        }
    }
}

#[async_trait]
impl MergeHandler for RejectingMergeHandler {
    type Error = TestError;

    async fn handle_block(
        &self,
        _cid: &Cid,
        _block_data: &[u8],
        _metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        Ok(MergeOutcome::rejected(self.reason.clone()))
    }
}

#[async_trait]
impl MergeHandler for RetryThenMergeHandler {
    type Error = TestError;

    async fn handle_block(
        &self,
        cid: &Cid,
        _block_data: &[u8],
        _metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        let attempt = self.call_count.fetch_add(1, Ordering::SeqCst);
        if let Some(root) = self.yielding_root {
            return if *cid == root
                && self.yielded_calls.fetch_add(1, Ordering::SeqCst) < self.yield_turns
            {
                Ok(MergeOutcome::Yielded)
            } else {
                Ok(MergeOutcome::Merged)
            };
        }
        if attempt == 0 {
            Ok(MergeOutcome::retryable_skip("pending ACP"))
        } else {
            Ok(MergeOutcome::Merged)
        }
    }
}

#[async_trait]
impl MergeHandler for ErrorThenMergeHandler {
    type Error = TestError;

    fn error_disposition(&self, _error: &Self::Error) -> MergeErrorDisposition {
        self.disposition
    }

    async fn handle_block(
        &self,
        _cid: &Cid,
        _block_data: &[u8],
        _metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        if self.call_count.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(TestError("classified merge failure".to_string()))
        } else {
            Ok(MergeOutcome::Merged)
        }
    }
}

#[async_trait]
impl MergeHandler for TestMergeHandler {
    type Error = TestError;

    async fn handle_block(
        &self,
        _cid: &Cid,
        _block_data: &[u8],
        metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        self.last_explicit_replicator
            .store(metadata.is_explicit_replicator, Ordering::SeqCst);

        if !self.should_succeed {
            return Err(TestError("merge failed".to_string()));
        }

        if self.should_skip {
            Ok(MergeOutcome::terminal_skip("test skip reason"))
        } else {
            Ok(MergeOutcome::Merged)
        }
    }
}

#[async_trait]
impl MergeHandler for SlowMergeHandler {
    type Error = TestError;

    async fn handle_block(
        &self,
        _cid: &Cid,
        _block_data: &[u8],
        _metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.record_in_flight(current);
        crate::rt::time::sleep(Duration::from_millis(50)).await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(MergeOutcome::Merged)
    }
}

/// Batch-aware merge handler that tracks per-block and batch calls separately.
struct BatchTestHandler {
    per_block_calls: AtomicUsize,
    batch_calls: AtomicUsize,
    batch_block_count: AtomicUsize,
    fail_at_index: Option<usize>,
    reject_at_index: Option<(usize, String)>,
}

impl BatchTestHandler {
    fn new() -> Self {
        Self {
            per_block_calls: AtomicUsize::new(0),
            batch_calls: AtomicUsize::new(0),
            batch_block_count: AtomicUsize::new(0),
            fail_at_index: None,
            reject_at_index: None,
        }
    }

    fn with_failure_at(index: usize) -> Self {
        Self {
            per_block_calls: AtomicUsize::new(0),
            batch_calls: AtomicUsize::new(0),
            batch_block_count: AtomicUsize::new(0),
            fail_at_index: Some(index),
            reject_at_index: None,
        }
    }

    /// Returns `MergeOutcome::Rejected` for the block at `index`, leaving
    /// every other block in the batch a normal merge — exercises that a
    /// batch-mixed Rejected outcome does not stop siblings from merging.
    fn with_rejection_at(index: usize, reason: &str) -> Self {
        Self {
            per_block_calls: AtomicUsize::new(0),
            batch_calls: AtomicUsize::new(0),
            batch_block_count: AtomicUsize::new(0),
            fail_at_index: None,
            reject_at_index: Some((index, reason.to_string())),
        }
    }

    fn per_block_calls(&self) -> usize {
        self.per_block_calls.load(Ordering::SeqCst)
    }

    fn batch_calls(&self) -> usize {
        self.batch_calls.load(Ordering::SeqCst)
    }

    fn batch_block_count(&self) -> usize {
        self.batch_block_count.load(Ordering::SeqCst)
    }
}

struct RejectingAuthorizationHandler {
    validation_calls: AtomicUsize,
    batch_calls: AtomicUsize,
}

impl RejectingAuthorizationHandler {
    fn new() -> Self {
        Self {
            validation_calls: AtomicUsize::new(0),
            batch_calls: AtomicUsize::new(0),
        }
    }

    fn validation_calls(&self) -> usize {
        self.validation_calls.load(Ordering::SeqCst)
    }

    fn batch_calls(&self) -> usize {
        self.batch_calls.load(Ordering::SeqCst)
    }
}

struct RecoveryMetadataHandler {
    recover_calls: AtomicUsize,
    handle_calls: AtomicUsize,
}

impl RecoveryMetadataHandler {
    fn new() -> Self {
        Self {
            recover_calls: AtomicUsize::new(0),
            handle_calls: AtomicUsize::new(0),
        }
    }

    fn recover_calls(&self) -> usize {
        self.recover_calls.load(Ordering::SeqCst)
    }

    fn handle_calls(&self) -> usize {
        self.handle_calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MergeHandler for BatchTestHandler {
    type Error = TestError;

    async fn handle_block(
        &self,
        _cid: &Cid,
        _block_data: &[u8],
        _metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        self.per_block_calls.fetch_add(1, Ordering::SeqCst);
        Ok(MergeOutcome::Merged)
    }

    async fn handle_block_batch(
        &self,
        blocks: &[MergeBlock],
    ) -> Vec<Result<MergeOutcome, Self::Error>> {
        self.batch_calls.fetch_add(1, Ordering::SeqCst);
        self.batch_block_count
            .fetch_add(blocks.len(), Ordering::SeqCst);

        blocks
            .iter()
            .enumerate()
            .map(|(i, _block)| {
                if self.fail_at_index == Some(i) {
                    Err(TestError("batch block failed".to_string()))
                } else if let Some((reject_index, reason)) = &self.reject_at_index {
                    if *reject_index == i {
                        Ok(MergeOutcome::rejected(reason.clone()))
                    } else {
                        Ok(MergeOutcome::Merged)
                    }
                } else {
                    Ok(MergeOutcome::Merged)
                }
            })
            .collect()
    }
}

#[async_trait]
impl MergeHandler for RejectingAuthorizationHandler {
    type Error = TestError;

    async fn validate_authorization(
        &self,
        authorization: Option<&ExplicitReplayAuthorization>,
        _block: &MergeBlock,
    ) -> Result<(), Self::Error> {
        self.validation_calls.fetch_add(1, Ordering::SeqCst);
        if authorization.is_some() {
            Err(TestError("authorization rejected".to_string()))
        } else {
            Ok(())
        }
    }

    async fn handle_block(
        &self,
        _cid: &Cid,
        _block_data: &[u8],
        _metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        Ok(MergeOutcome::Merged)
    }

    async fn handle_block_batch(
        &self,
        blocks: &[MergeBlock],
    ) -> Vec<Result<MergeOutcome, Self::Error>> {
        self.batch_calls.fetch_add(1, Ordering::SeqCst);
        blocks.iter().map(|_| Ok(MergeOutcome::Merged)).collect()
    }
}

#[async_trait]
impl MergeHandler for RecoveryMetadataHandler {
    type Error = TestError;

    async fn recover_block_metadata(
        &self,
        _cid: &Cid,
        _block_data: &[u8],
    ) -> Result<Option<RecoveredBlockMetadata>, Self::Error> {
        self.recover_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some(RecoveredBlockMetadata::new(
            "doc-recovered",
            "col-recovered",
            "did:key:creator",
        )))
    }

    async fn handle_block(
        &self,
        _cid: &Cid,
        _block_data: &[u8],
        metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        self.handle_calls.fetch_add(1, Ordering::SeqCst);
        if !metadata.is_recovery {
            return Err(TestError(
                "metadata should remain in recovery mode".to_string(),
            ));
        }
        if metadata.doc_id != Some("doc-recovered")
            || metadata.collection_id != Some("col-recovered")
            || metadata.creator != Some("did:key:creator")
        {
            return Err(TestError(
                "recovered metadata was not forwarded".to_string(),
            ));
        }
        Ok(MergeOutcome::Merged)
    }
}

#[nuclei::test(threads = 0)]
async fn test_process_block_received_success() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    // Store a block
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();

    let handler = Arc::new(TestMergeHandler::new(true, false));

    // Create a simple event
    let (tx, _rx) = mpsc::channel(1);
    tx.send(SyncEvent::BlockReceived {
        cid,
        doc_id: "doc1".to_string(),
        collection_id: "col1".to_string(),
        creator: "peer1".to_string(),
        sender_peer: None,
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
    })
    .await
    .unwrap();
    drop(tx); // Close channel

    // We can't easily test the full loop without a coordinator
    // but we can verify the handler trait works
    let result = handler
        .handle_block(
            &cid,
            b"test data",
            BlockMetadata::normal("doc1", "col1", "peer1", None, false),
        )
        .await;
    assert!(result.is_ok());
    assert!(result.unwrap().is_merged());
    assert_eq!(handler.calls(), 1);
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.p2p.replicator_revocation_pending")]
async fn a_queued_explicit_replicator_push_loses_the_bypass_after_revocation() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();
    let registered_single_cid = make_cid(b"registered single");
    let registered_batch_cid = make_cid(b"registered batch");
    let revoked_batch_cid = make_cid(b"revoked batch");
    for root in [
        registered_single_cid,
        registered_batch_cid,
        revoked_batch_cid,
    ] {
        blockstore.put(&root, b"test data").await.unwrap();
    }

    let replicators = Arc::new(crate::ReplicatorRegistry::new());
    replicators.add_replicator("col1", "sender1");
    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        replicators.clone(),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let registered_handler = TestMergeHandler::new(true, false);
    let registered_single = process_event(
        &coordinator,
        dag_ready_event(registered_single_cid),
        &registered_handler,
        &ReplicationConfig::default(),
    )
    .await;
    assert!(matches!(
        registered_single,
        ReplicationResult::Merged { .. }
    ));
    assert!(registered_handler.last_explicit_replicator());
    let registered = process_merge_batch(
        &coordinator,
        vec![dag_ready_event(registered_batch_cid)],
        &registered_handler,
        &ReplicationConfig::default(),
    )
    .await;
    assert!(matches!(
        registered.as_slice(),
        [ReplicationResult::Merged { .. }]
    ));
    assert!(registered_handler.last_explicit_replicator());

    replicators.remove_replicator("col1", "sender1");
    let revoked_handler = TestMergeHandler::new(true, false);
    let revoked = process_merge_batch(
        &coordinator,
        vec![dag_ready_event(revoked_batch_cid)],
        &revoked_handler,
        &ReplicationConfig::default(),
    )
    .await;
    assert!(matches!(
        revoked.as_slice(),
        [ReplicationResult::Merged { .. }]
    ));
    assert!(!revoked_handler.last_explicit_replicator());

    let handler = TestMergeHandler::new(true, false);
    let result = process_event(
        &coordinator,
        dag_ready_event(cid),
        &handler,
        &ReplicationConfig::default(),
    )
    .await;

    assert!(matches!(result, ReplicationResult::Merged { .. }));
    assert!(
        !handler.last_explicit_replicator(),
        "merge must recheck the replicator registry"
    );
}

#[nuclei::test(threads = 0)]
async fn test_handler_skip() {
    let cid = test_cid();
    let handler = TestMergeHandler::new(true, true); // succeed but skip

    let result = handler
        .handle_block(
            &cid,
            b"test",
            BlockMetadata::normal("doc", "col", "peer", None, false),
        )
        .await;
    assert!(result.is_ok());
    let outcome = result.unwrap();
    assert!(outcome.is_skipped());
    match outcome {
        MergeOutcome::Skipped { reason, terminal } => {
            assert_eq!(reason, "test skip reason");
            assert!(terminal);
        }
        _ => panic!("Expected Skipped outcome"),
    }
}

#[nuclei::test(threads = 0)]
async fn test_handler_error() {
    let cid = test_cid();
    let handler = TestMergeHandler::new(false, false); // fail

    let result = handler
        .handle_block(
            &cid,
            b"test",
            BlockMetadata::normal("doc", "col", "peer", None, false),
        )
        .await;
    assert!(result.is_err());
}

#[nuclei::test(threads = 0)]
async fn test_handler_recovery_mode() {
    let cid = test_cid();
    let handler = TestMergeHandler::new(true, false);

    // Recovery mode - metadata is None
    let metadata = BlockMetadata::recovery();
    assert!(metadata.is_recovery);
    assert!(metadata.is_incomplete());
    assert!(metadata.doc_id.is_none());

    let result = handler.handle_block(&cid, b"test", metadata).await;
    assert!(result.is_ok());
}

#[nuclei::test(threads = 0)]
async fn test_retryable_skip_remains_unmerged_until_replayed() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();

    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let config = ReplicationConfig {
        continue_on_error: true,
        rebroadcast_on_merge: false,
        batch_size: 1,
    };
    let handler = RetryThenMergeHandler::new();

    let first = handle_block_received(
        &coordinator,
        &handler,
        &config,
        cid,
        BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true),
    )
    .await;

    match first {
        ReplicationResult::Skipped {
            terminal: false,
            ref reason,
            ..
        } => assert_eq!(reason, "pending ACP"),
        other => panic!("expected retryable skip, got {:?}", other),
    }
    assert!(
        !blockstore.is_merged(&cid).await.unwrap(),
        "retryable skip must leave the CID unmerged"
    );

    let second = handle_block_received(
        &coordinator,
        &handler,
        &config,
        cid,
        BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true),
    )
    .await;

    match second {
        ReplicationResult::Merged { .. } => {}
        other => panic!("expected replay merge, got {:?}", other),
    }
    assert!(
        blockstore.is_merged(&cid).await.unwrap(),
        "successful replay should mark the CID as merged"
    );
}

/// Seed a coordinator whose manager has a durable pending-DAG store
/// installed and a live registration for `cid`, mirroring a push-driven
/// registration awaiting merge.
async fn coordinator_with_live_pending_dag(
    blockstore: Arc<DefraBlockstore>,
    cid: Cid,
) -> (
    crate::sync::coordinator::SyncCoordinator,
    Arc<crate::sync::pending_store::PendingDagStore>,
) {
    use crate::sync::pending_store::PendingDagStorage;

    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let pending_store = Arc::new(crate::sync::pending_store::PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    pending_store
        .put(
            &cid,
            &crate::sync::pending_store::PersistedPendingDag {
                doc_id: "doc1".to_string(),
                collection_id: "col1".to_string(),
                head_priority: None,
                creator: "peer1".to_string(),
                source_peer: Some("sender1".to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: true,
                explicit_replay_authorization: None,
            },
        )
        .await
        .expect("persist live pending dag record");

    // install_pending_dag_store loads the persisted view from the store
    // at install time, so the record must already be `put` above.
    coordinator
        .manager()
        .install_pending_dag_store(pending_store.clone())
        .await;

    (coordinator, pending_store)
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn test_rejected_merge_quarantines_and_leaves_block_unmerged() {
    use crate::sync::pending_store::PendingDagStorage;

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();

    let (coordinator, pending_store) =
        coordinator_with_live_pending_dag(blockstore.clone(), cid).await;
    assert_eq!(
        coordinator.manager().resync_persisted_pending_dags().await,
        1
    );
    assert_eq!(coordinator.pending_dag_count(), 1);

    let handler = RejectingMergeHandler::new("unique constraint violation");
    let result = handle_block_received(
        &coordinator,
        &handler,
        &ReplicationConfig::default(),
        cid,
        BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true),
    )
    .await;

    match result {
        ReplicationResult::Quarantined {
            cid: result_cid,
            reason,
            ..
        } => {
            assert_eq!(result_cid, cid);
            assert_eq!(reason, "unique constraint violation");
        }
        other => panic!("expected Quarantined, got {:?}", other),
    }

    assert!(
        !blockstore.is_merged(&cid).await.unwrap(),
        "quarantine must not mark the block merged (mark_as_merged must not run)"
    );
    assert!(
        pending_store.is_quarantined(&cid).await.unwrap(),
        "quarantine store must be populated"
    );
    assert!(
        pending_store.load_all().await.unwrap().is_empty(),
        "live durable record must be removed after quarantine"
    );
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn terminal_merge_error_quarantines_and_releases_pending_slot() {
    use crate::sync::pending_store::PendingDagStorage;

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();
    let (coordinator, pending_store) =
        coordinator_with_live_pending_dag(blockstore.clone(), cid).await;
    assert_eq!(
        coordinator.manager().resync_persisted_pending_dags().await,
        1
    );
    assert_eq!(coordinator.pending_dag_count(), 1);

    let result = handle_block_received(
        &coordinator,
        &ErrorThenMergeHandler::new(MergeErrorDisposition::Terminal),
        &ReplicationConfig::default(),
        cid,
        BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true),
    )
    .await;

    assert!(
        matches!(result, ReplicationResult::Quarantined { cid: result_cid, .. } if result_cid == cid)
    );
    assert!(pending_store.load_all().await.unwrap().is_empty());
    assert!(pending_store.is_quarantined(&cid).await.unwrap());
    let status = coordinator.sync_status().await;
    assert_eq!(status.pending_dags, 0);
    assert_eq!(status.persisted_pending_dags, 0);
    assert_eq!(status.pending_dag_terminal_quarantined, 1);
    assert_eq!(status.quarantined_pending_dags, 1);
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn batched_terminal_merge_error_quarantines_and_releases_pending_slot() {
    use crate::sync::pending_store::PendingDagStorage;

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();
    let (coordinator, pending_store) =
        coordinator_with_live_pending_dag(blockstore.clone(), cid).await;
    assert_eq!(
        coordinator.manager().resync_persisted_pending_dags().await,
        1
    );

    let results = process_merge_batch(
        &coordinator,
        vec![dag_ready_event(cid)],
        &ErrorThenMergeHandler::new(MergeErrorDisposition::Terminal),
        &ReplicationConfig::default(),
    )
    .await;

    assert!(matches!(
        results.as_slice(),
        [ReplicationResult::Quarantined { cid: result_cid, .. }] if *result_cid == cid
    ));
    assert_eq!(coordinator.pending_dag_count(), 0);
    assert!(pending_store.load_all().await.unwrap().is_empty());
    assert!(pending_store.is_quarantined(&cid).await.unwrap());
}

#[nuclei::test(threads = 0)]
async fn retryable_merge_error_retains_pending_slot_and_can_converge() {
    use crate::sync::pending_store::PendingDagStorage;

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();
    let (coordinator, pending_store) =
        coordinator_with_live_pending_dag(blockstore.clone(), cid).await;
    assert_eq!(
        coordinator.manager().resync_persisted_pending_dags().await,
        1
    );
    let handler = ErrorThenMergeHandler::new(MergeErrorDisposition::Retryable);
    let metadata = || BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true);

    let first = handle_block_received(
        &coordinator,
        &handler,
        &ReplicationConfig::default(),
        cid,
        metadata(),
    )
    .await;
    assert!(matches!(first, ReplicationResult::Failed { .. }));
    assert_eq!(pending_store.load_all().await.unwrap().len(), 1);
    assert!(!pending_store.is_quarantined(&cid).await.unwrap());

    let second = handle_block_received(
        &coordinator,
        &handler,
        &ReplicationConfig::default(),
        cid,
        metadata(),
    )
    .await;
    assert!(matches!(second, ReplicationResult::Merged { .. }));
    assert!(pending_store.load_all().await.unwrap().is_empty());
}

#[nuclei::test(threads = 0)]
async fn test_transient_merge_error_stays_failed_and_does_not_quarantine() {
    use crate::sync::pending_store::PendingDagStorage;

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();

    let (coordinator, pending_store) =
        coordinator_with_live_pending_dag(blockstore.clone(), cid).await;

    let handler = TestMergeHandler::new(false, false); // handle_block returns Err
    let result = handle_block_received(
        &coordinator,
        &handler,
        &ReplicationConfig::default(),
        cid,
        BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true),
    )
    .await;

    match result {
        ReplicationResult::Failed {
            cid: result_cid, ..
        } => assert_eq!(result_cid, cid),
        other => panic!("expected Failed, got {:?}", other),
    }

    assert!(!blockstore.is_merged(&cid).await.unwrap());
    assert!(
        !pending_store.is_quarantined(&cid).await.unwrap(),
        "a transient failure must not quarantine the root"
    );
    assert_eq!(
        pending_store.load_all().await.unwrap().len(),
        1,
        "durable record must remain live after a transient failure"
    );
}

fn dag_ready_event(cid: Cid) -> SyncEvent {
    SyncEvent::DagReady {
        root_cid: cid,
        doc_id: "doc1".to_string(),
        collection_id: "col1".to_string(),
        creator: "peer1".to_string(),
        sender_peer: Some("sender1".to_string()),
        is_explicit_replicator: true,
        explicit_replay_authorization: None,
    }
}

#[nuclei::test(threads = 0)]
async fn dag_ready_merge_failure_retains_receiver_obligation() {
    use crate::sync::pending_store::PendingDagStorage;

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();
    let (coordinator, pending_store) =
        coordinator_with_live_pending_dag(blockstore.clone(), cid).await;

    assert_eq!(
        coordinator.manager().resync_persisted_pending_dags().await,
        1
    );
    assert_eq!(coordinator.pending_dag_count(), 1);
    let result = process_event(
        &coordinator,
        dag_ready_event(cid),
        &TestMergeHandler::new(false, false),
        &ReplicationConfig::default(),
    )
    .await;

    assert!(matches!(result, ReplicationResult::Failed { .. }));
    assert_eq!(
        coordinator.pending_dag_count(),
        1,
        "a transient merge failure must remain owned by the receiver clock"
    );
    assert_eq!(pending_store.load_all().await.unwrap().len(), 1);
    assert!(!blockstore.is_merged(&cid).await.unwrap());
    assert!(
        coordinator
            .manager()
            .claim_due_pending_dag_retries(crate::rt::time::Instant::now())
            .iter()
            .any(|(due_cid, _)| *due_cid == cid),
        "the receiver clock must own merge re-drive after a transient failure"
    );
}

#[nuclei::test(threads = 0)]
async fn batched_dag_ready_merge_failure_retains_receiver_obligation() {
    use crate::sync::pending_store::PendingDagStorage;

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();
    let (coordinator, pending_store) =
        coordinator_with_live_pending_dag(blockstore.clone(), cid).await;

    assert_eq!(
        coordinator.manager().resync_persisted_pending_dags().await,
        1
    );
    assert_eq!(coordinator.pending_dag_count(), 1);
    let results = process_merge_batch(
        &coordinator,
        vec![dag_ready_event(cid)],
        &BatchTestHandler::with_failure_at(0),
        &ReplicationConfig::default(),
    )
    .await;

    assert!(matches!(
        results.as_slice(),
        [ReplicationResult::Failed { .. }]
    ));
    assert_eq!(
        coordinator.pending_dag_count(),
        1,
        "batching must not create a second terminal-cleanup owner"
    );
    assert_eq!(pending_store.load_all().await.unwrap().len(), 1);
    assert!(!blockstore.is_merged(&cid).await.unwrap());
}

#[nuclei::test(threads = 0)]
async fn test_batch_rejected_block_not_marked_merged_while_sibling_merges() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let rejected_cid = make_cid(b"batch-reject");
    let merged_cid = make_cid(b"batch-merge");
    blockstore
        .put(&rejected_cid, b"batch-reject")
        .await
        .unwrap();
    blockstore.put(&merged_cid, b"batch-merge").await.unwrap();

    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let events = vec![
        SyncEvent::BlockReceived {
            cid: rejected_cid,
            doc_id: "doc-reject".to_string(),
            collection_id: "col1".to_string(),
            creator: "peer1".to_string(),
            sender_peer: None,
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
        },
        SyncEvent::BlockReceived {
            cid: merged_cid,
            doc_id: "doc-merge".to_string(),
            collection_id: "col1".to_string(),
            creator: "peer1".to_string(),
            sender_peer: None,
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
        },
    ];
    let handler = BatchTestHandler::with_rejection_at(0, "unique constraint violation");

    let results = process_merge_batch(
        &coordinator,
        events,
        &handler,
        &ReplicationConfig::default(),
    )
    .await;

    assert_eq!(results.len(), 2);
    match &results[0] {
        ReplicationResult::Quarantined {
            cid: result_cid,
            reason,
            ..
        } => {
            assert_eq!(*result_cid, rejected_cid);
            assert_eq!(reason, "unique constraint violation");
        }
        other => panic!(
            "expected Quarantined for the rejected block, got {:?}",
            other
        ),
    }
    assert!(matches!(
        &results[1],
        ReplicationResult::Merged { cid, .. } if *cid == merged_cid
    ));

    assert!(
        !blockstore.is_merged(&rejected_cid).await.unwrap(),
        "a Rejected block in a batch must not be marked merged, even though a sibling merged in the same call"
    );
    assert!(
        blockstore.is_merged(&merged_cid).await.unwrap(),
        "the sibling block must still merge normally"
    );
}

#[nuclei::test(threads = 0)]
async fn test_recovery_refuses_blocks_without_recovered_metadata() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();

    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let handler = TestMergeHandler::new(true, false);
    let result = handle_block_received(
        &coordinator,
        &handler,
        &ReplicationConfig::default(),
        cid,
        BlockMetadata::recovery(),
    )
    .await;

    match result {
        ReplicationResult::Failed { error, .. } => {
            assert!(error.contains("Recovery metadata incomplete"));
        }
        other => panic!("expected recovery metadata failure, got {:?}", other),
    }
    assert_eq!(
        handler.calls(),
        0,
        "recovery must fail before merge when metadata cannot be recovered"
    );
}

#[nuclei::test(threads = 0)]
async fn two_stream_pushlog_merge_denial_leaves_block_unmerged() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = make_cid(b"two-stream-acp-denied");
    blockstore
        .put(&cid, b"two-stream-acp-denied")
        .await
        .unwrap();

    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Controlled,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    // Two-stream PushLog ingress intentionally trusts the transport enough
    // to accept the block, but document ACP is still enforced by the merge
    // handler. A merge-time denial must leave the block unmerged so it can
    // be retried only if policy state changes.
    let handler = TestMergeHandler::new(false, false);
    let result = handle_block_received(
        &coordinator,
        &handler,
        &ReplicationConfig::default(),
        cid,
        BlockMetadata::normal(
            "doc1",
            "collection1",
            "did:key:z6MkrUnauthorizedPush",
            Some("unauthorized-peer"),
            false,
        ),
    )
    .await;

    assert!(matches!(result, ReplicationResult::Failed { .. }));
    assert_eq!(handler.calls(), 1);
    assert!(
        !blockstore.is_merged(&cid).await.unwrap(),
        "merge-time ACP denial must not mark a two-stream PushLog block as merged"
    );
}

#[nuclei::test(threads = 0)]
async fn test_recovery_forwards_handler_recovered_metadata() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();

    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let handler = RecoveryMetadataHandler::new();
    let result = handle_block_received(
        &coordinator,
        &handler,
        &ReplicationConfig::default(),
        cid,
        BlockMetadata::recovery(),
    )
    .await;

    assert!(matches!(result, ReplicationResult::Merged { .. }));
    assert_eq!(handler.recover_calls(), 1);
    assert_eq!(handler.handle_calls(), 1);
}

#[nuclei::test(threads = 0)]
async fn test_pushlog_dag_needs_fetch_uses_poll_fetcher_when_sender_known() {
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload};

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    let child_block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "name".to_string(),
            priority: 1,
            collection_version_id: "schema1".to_string(),
            data: b"value".to_vec(),
        }),
        vec![],
        vec![],
    );
    let child_data = child_block.to_dag_cbor().unwrap();
    let child_cid = child_block.generate_cid().unwrap();

    let root_block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema1".to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new("name", child_cid)],
    );
    let root_data = root_block.to_dag_cbor().unwrap();
    let root_cid = root_block.generate_cid().unwrap();

    blockstore.put(&root_cid, &root_data).await.unwrap();

    let transport = PollFetchTransport::new(blockstore.clone(), child_cid, child_data);
    let transport_handle = transport.clone();
    let (coordinator, mut events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        transport,
        blockstore.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();
    transport_handle.set_sync_completion(coordinator.manager().block_sync_completion_tracker());

    coordinator
        .handle_transport_event(TransportEvent::TwoStreamRequest {
            peer_id: PeerId::new("source-peer".to_string()),
            request: PushLogRequest::new(
                "doc1".to_string(),
                bytes::Bytes::from(root_cid.to_bytes()),
                "col1".to_string(),
                "creator-1".to_string(),
                bytes::Bytes::from(root_data),
            ),
            token: None,
            is_explicit_replicator: true,
            explicit_replay_authorization: None,
        })
        .await
        .unwrap();

    assert_eq!(
        coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
        1
    );

    let dag_needs_fetch = crate::rt::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("DagNeedsFetch should arrive")
        .expect("event should be present");

    assert_eq!(coordinator.pending_dag_count(), 1);

    let result = process_event(
        &coordinator,
        dag_needs_fetch,
        &TestMergeHandler::new(true, false),
        &ReplicationConfig::default(),
    )
    .await;

    assert!(matches!(
        result,
        ReplicationResult::DagFetchStarted { root_cid: cid } if cid == root_cid
    ));

    let event = crate::rt::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("DagReady should arrive")
        .expect("event should be present");

    match &event {
        SyncEvent::DagReady {
            root_cid: cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            ..
        } => {
            assert_eq!(*cid, root_cid);
            assert_eq!(doc_id, "doc1");
            assert_eq!(collection_id, "col1");
            assert_eq!(creator, "creator-1");
            assert_eq!(sender_peer.as_deref(), Some("source-peer"));
            assert!(
                *is_explicit_replicator,
                "poll fetcher should preserve push-driven explicit replicator trust"
            );
        }
        other => panic!("expected DagReady, got {:?}", other),
    }
    assert_eq!(transport_handle.sync_blocks_calls(), 1);
    assert!(blockstore.has(&child_cid).await.unwrap());

    let merge_result = process_event(
        &coordinator,
        event,
        &TestMergeHandler::new(true, false),
        &ReplicationConfig::default(),
    )
    .await;

    assert!(matches!(
        merge_result,
        ReplicationResult::Merged { cid, .. } if cid == root_cid
    ));
    assert_eq!(coordinator.pending_dag_count(), 0);
}

#[derive(Debug)]
struct ReceiverOwnershipArm {
    pushlogs_scheduled: usize,
    pushlogs_transmitted: usize,
    announced_bytes: usize,
    pending_high_water: usize,
    persisted_pending_high_water: usize,
    car_requests: usize,
    car_requested_cids: usize,
    car_present_blocks: usize,
    car_served_blocks: usize,
    car_filtered_blocks: usize,
    car_served_bytes: usize,
    selective_requests: usize,
    selective_requested_cids: usize,
    selective_present_blocks: usize,
    selective_served_blocks: usize,
    selective_served_bytes: usize,
    provider_rotations: u64,
    sender_retry_dispatches: u64,
    retry_dispatches: u64,
    retry_suppressions: u64,
    exhausted_roots: u64,
    capacity_nacks: u64,
    registered_terminal: u64,
    merged_terminal: u64,
    quarantined_terminal: u64,
    pending_at_quiescence: usize,
    persisted_pending_at_quiescence: usize,
    retained_handles_at_quiescence: usize,
    source_has_current_head: bool,
    receiver_had_current_head_after_first_wave: bool,
    receiver_has_current_head: bool,
}

/// Run one frozen sender-ownership arm through the real receiving coordinator.
///
/// The full-DAG arm presents a legacy field descendant and then the composite
/// document head before the collection head. The receiver stores the field
/// without treating it as a head, but the valid composite dependency still
/// saturates a one-root admission bound before the collection hint arrives.
/// The head-hint arm presents only the collection root and lets the CAR fetcher
/// acquire the entire DAG under that one durable obligation.
async fn run_receiver_ownership_arm(expand_dag: bool) -> ReceiverOwnershipArm {
    use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};
    use defra_core::{
        Block, CollectionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload,
    };

    let signature_data = defra_core::cbor::to_vec(&"signature-metadata").unwrap();
    let signature_cid = defra_core::block::generate_cid_from_bytes(&signature_data).unwrap();
    let field = Block::new_with_options(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "value".to_string(),
            priority: 1,
            collection_version_id: "schema".to_string(),
            data: b"current".to_vec(),
        }),
        vec![],
        vec![],
        None,
        Some(signature_cid),
    );
    let field_data = field.to_dag_cbor().unwrap();
    let field_cid = field.generate_cid().unwrap();
    let composite = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema".to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new("value", field_cid)],
    );
    let composite_data = composite.to_dag_cbor().unwrap();
    let composite_cid = composite.generate_cid().unwrap();
    let root = Block::new(
        CrdtDelta::Collection(CollectionDeltaPayload {
            collection_version_id: "schema".to_string(),
            priority: 1,
        }),
        vec![],
        vec![DAGLink::new("doc", composite_cid)],
    );
    let root_data = root.to_dag_cbor().unwrap();
    let root_cid = root.generate_cid().unwrap();

    let source_store = Arc::new(RegolithStore::in_memory().unwrap());
    let source = Arc::new(DefraBlockstore::new(source_store, true));
    source.put(&signature_cid, &signature_data).await.unwrap();
    source.put(&field_cid, &field_data).await.unwrap();
    source.put(&composite_cid, &composite_data).await.unwrap();
    source.put(&root_cid, &root_data).await.unwrap();
    source.mark_as_merged(&root_cid).await.unwrap();

    let receiver_store = Arc::new(RegolithStore::in_memory().unwrap());
    let receiver = Arc::new(DefraBlockstore::new(receiver_store, true));
    let transport = PollFetchTransport::with_car_source(receiver.clone(), source.clone());
    let transport_handle = transport.clone();
    let config = crate::sync::SyncConfig {
        max_pending_dags: 1,
        ..Default::default()
    };
    let (coordinator, mut events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        transport,
        receiver.clone(),
        crate::network::test_network(),
        config,
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();
    transport_handle.set_sync_completion(coordinator.manager().block_sync_completion_tracker());
    let pending_store = Arc::new(PendingDagStore::new(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )));
    coordinator
        .install_pending_dag_store(pending_store.clone())
        .await;

    let peer_id = PeerId::new("source-peer".to_string());
    let request = |doc_id: &str, cid: Cid, data: Vec<u8>| TransportEvent::TwoStreamRequest {
        peer_id: peer_id.clone(),
        request: PushLogRequest::new(
            doc_id.to_string(),
            bytes::Bytes::from(cid.to_bytes()),
            "collection".to_string(),
            "creator".to_string(),
            bytes::Bytes::from(data),
        ),
        token: None,
        is_explicit_replicator: true,
        explicit_replay_authorization: None,
    };

    let mut announced_bytes = 0usize;
    let mut pushlogs_transmitted = 0usize;
    let first_event = if expand_dag {
        announced_bytes += field_data.len();
        pushlogs_transmitted += 1;
        coordinator
            .handle_transport_event(request("doc", field_cid, field_data.clone()))
            .await
            .unwrap();
        assert!(
            crate::rt::time::timeout(Duration::from_millis(25), events.recv())
                .await
                .is_err(),
            "legacy field dependency must not become a pending head"
        );
        announced_bytes += composite_data.len();
        pushlogs_transmitted += 1;
        coordinator
            .handle_transport_event(request("doc", composite_cid, composite_data.clone()))
            .await
            .unwrap();
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
            1
        );
        crate::rt::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .expect("composite pending event should arrive")
            .expect("composite pending event should be present")
    } else {
        announced_bytes += root_data.len();
        pushlogs_transmitted += 1;
        coordinator
            .handle_transport_event(request("", root_cid, root_data.clone()))
            .await
            .unwrap();
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
            1
        );
        crate::rt::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .expect("root pending event should arrive")
            .expect("root pending event should be present")
    };

    assert_eq!(coordinator.pending_dag_count(), 1);
    assert_eq!(coordinator.manager().persisted_pending_count(), 1);

    if expand_dag {
        announced_bytes += root_data.len();
        pushlogs_transmitted += 1;
        let error = coordinator
            .handle_transport_event(request("", root_cid, root_data.clone()))
            .await
            .expect_err("full-DAG feedback must hit the fixed admission bound");
        assert!(matches!(
            error,
            crate::error::Error::PendingDagCapacity { max: 1 }
        ));
    }

    let handler = TestMergeHandler::new(true, false);
    let started = process_event(
        &coordinator,
        first_event,
        &handler,
        &ReplicationConfig::default(),
    )
    .await;
    assert!(matches!(started, ReplicationResult::DagFetchStarted { .. }));
    let ready = crate::rt::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("CAR completion should emit DagReady")
        .expect("DagReady should be present");
    let merged = process_event(&coordinator, ready, &handler, &ReplicationConfig::default()).await;
    assert!(matches!(merged, ReplicationResult::Merged { .. }));

    let receiver_had_current_head_after_first_wave = receiver.is_merged(&root_cid).await.unwrap();
    let mut sender_retry_dispatches = 0;

    // The frozen full-DAG sender retains its logical-head marker after the
    // actionable capacity nack. Once the composite obligation drains, exercise
    // that marker's retry/re-offer path and require the same final state as the
    // head-hint arm. This establishes amplification and an avoidable durable
    // retry cycle without claiming that a fair old sender can never recover.
    if expand_dag {
        sender_retry_dispatches += 1;
        announced_bytes += root_data.len();
        pushlogs_transmitted += 1;
        coordinator
            .handle_transport_event(request("", root_cid, root_data.clone()))
            .await
            .expect("sender retry should re-offer the nacked logical head");
        let _ =
            coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now());
        let retry_pending = crate::rt::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .expect("retried root pending event should arrive")
            .expect("retried root pending event should be present");
        let retry_started = process_event(
            &coordinator,
            retry_pending,
            &handler,
            &ReplicationConfig::default(),
        )
        .await;
        match retry_started {
            // The first composite-root recovery already acquired the shared
            // dependency frontier, so the collection re-offer normally merges
            // without another CAR owner.
            ReplicationResult::Merged { .. } => {}
            ReplicationResult::DagFetchStarted { .. } => {
                let retry_ready = crate::rt::time::timeout(Duration::from_secs(1), events.recv())
                    .await
                    .expect("retried CAR completion should emit DagReady")
                    .expect("retried DagReady should be present");
                let retry_merged = process_event(
                    &coordinator,
                    retry_ready,
                    &handler,
                    &ReplicationConfig::default(),
                )
                .await;
                assert!(matches!(retry_merged, ReplicationResult::Merged { .. }));
            }
            other => panic!("retried logical head did not converge: {other:?}"),
        }
    }

    let persisted = pending_store.load_all().await.unwrap();
    coordinator.shutdown().await;
    let status = coordinator.sync_status().await;
    ReceiverOwnershipArm {
        pushlogs_scheduled: if expand_dag { 4 } else { 1 },
        pushlogs_transmitted,
        announced_bytes,
        pending_high_water: status.pending_dag_high_water as usize,
        persisted_pending_high_water: status.persisted_pending_dag_high_water as usize,
        car_requests: transport_handle.car_request_calls(),
        car_requested_cids: transport_handle.car_requested_cids(),
        car_present_blocks: transport_handle.car_present_blocks(),
        car_served_blocks: transport_handle.car_served_blocks(),
        car_filtered_blocks: transport_handle.car_filtered_blocks(),
        car_served_bytes: transport_handle.car_served_bytes(),
        selective_requests: transport_handle.sync_blocks_calls(),
        selective_requested_cids: transport_handle.sync_requested_cids(),
        selective_present_blocks: transport_handle.sync_present_blocks(),
        selective_served_blocks: transport_handle.sync_served_blocks(),
        selective_served_bytes: transport_handle.sync_served_bytes(),
        provider_rotations: status.provider_rotations,
        sender_retry_dispatches,
        retry_dispatches: status.pending_dag_retry_dispatched,
        retry_suppressions: status.pending_dag_retry_suppressed,
        exhausted_roots: status.pending_dag_fetch_exhausted,
        capacity_nacks: status.pending_dag_capacity_shed,
        registered_terminal: status.pending_dag_registered,
        merged_terminal: status.pending_dag_terminal_merged,
        quarantined_terminal: status.pending_dag_terminal_quarantined,
        pending_at_quiescence: status.pending_dags,
        persisted_pending_at_quiescence: persisted.len(),
        retained_handles_at_quiescence: status.retained_background_tasks,
        source_has_current_head: source.is_merged(&root_cid).await.unwrap(),
        receiver_had_current_head_after_first_wave,
        receiver_has_current_head: receiver.is_merged(&root_cid).await.unwrap(),
    }
}

/// Deterministic ownership A/B with the same two-peer topology, logical DAG,
/// admission bound, and CAR transport. The frozen full-DAG sender produces a
/// capacity nack and misses the logical head on the first wave. Its retained
/// sender marker then retries the head and eventually drains. One head hint
/// completes on the first wave with no sender retry cycle.
#[nuclei::test(threads = 0)]
async fn ownership_ab_full_dag_amplifies_admission_and_requires_sender_retry() {
    let full_dag = run_receiver_ownership_arm(true).await;
    let head_hint = run_receiver_ownership_arm(false).await;

    assert_eq!(full_dag.pushlogs_scheduled, 4);
    assert_eq!(head_hint.pushlogs_scheduled, 1);
    assert_eq!(full_dag.pushlogs_transmitted, 4);
    assert_eq!(head_hint.pushlogs_transmitted, 1);
    assert!(full_dag.announced_bytes > head_hint.announced_bytes);
    assert_eq!(full_dag.pending_high_water, 1);
    assert_eq!(head_hint.pending_high_water, 1);
    assert_eq!(full_dag.persisted_pending_high_water, 1);
    assert_eq!(head_hint.persisted_pending_high_water, 1);
    assert_eq!(full_dag.car_requests, 0);
    assert_eq!(head_hint.car_requests, 0);
    assert_eq!(full_dag.car_requested_cids, 0);
    assert_eq!(head_hint.car_requested_cids, 0);
    assert_eq!(full_dag.car_present_blocks, 0);
    assert_eq!(head_hint.car_present_blocks, 0);
    assert_eq!(full_dag.car_served_blocks, 0);
    assert_eq!(head_hint.car_served_blocks, 0);
    assert_eq!(full_dag.car_filtered_blocks, 0);
    assert_eq!(head_hint.car_filtered_blocks, 0);
    assert_eq!(full_dag.car_served_bytes, 0);
    assert_eq!(head_hint.car_served_bytes, 0);
    assert_eq!(full_dag.selective_requests, 1);
    assert_eq!(head_hint.selective_requests, 3);
    assert_eq!(full_dag.selective_requested_cids, 1);
    assert_eq!(head_hint.selective_requested_cids, 3);
    assert_eq!(full_dag.selective_present_blocks, 1);
    assert_eq!(head_hint.selective_present_blocks, 3);
    assert_eq!(full_dag.selective_served_blocks, 1);
    assert_eq!(head_hint.selective_served_blocks, 3);
    assert!(full_dag.selective_served_bytes > 0);
    assert!(head_hint.selective_served_bytes > full_dag.selective_served_bytes);
    assert_eq!(full_dag.provider_rotations, 0);
    assert_eq!(head_hint.provider_rotations, 0);
    assert_eq!(full_dag.sender_retry_dispatches, 1);
    assert_eq!(head_hint.sender_retry_dispatches, 0);
    assert_eq!(full_dag.retry_dispatches, 2);
    assert_eq!(head_hint.retry_dispatches, 1);
    assert_eq!(full_dag.retry_suppressions, 0);
    assert_eq!(head_hint.retry_suppressions, 0);
    assert_eq!(full_dag.exhausted_roots, 0);
    assert_eq!(head_hint.exhausted_roots, 0);
    assert_eq!(full_dag.capacity_nacks, 1);
    assert_eq!(head_hint.capacity_nacks, 0);
    assert_eq!(full_dag.registered_terminal, 2);
    assert_eq!(head_hint.registered_terminal, 1);
    assert_eq!(full_dag.merged_terminal, 2);
    assert_eq!(head_hint.merged_terminal, 1);
    assert_eq!(full_dag.quarantined_terminal, 0);
    assert_eq!(head_hint.quarantined_terminal, 0);
    assert_eq!(full_dag.pending_at_quiescence, 0);
    assert_eq!(head_hint.pending_at_quiescence, 0);
    assert_eq!(full_dag.persisted_pending_at_quiescence, 0);
    assert_eq!(head_hint.persisted_pending_at_quiescence, 0);
    assert_eq!(full_dag.retained_handles_at_quiescence, 0);
    assert_eq!(head_hint.retained_handles_at_quiescence, 0);
    assert!(full_dag.source_has_current_head);
    assert!(head_hint.source_has_current_head);
    assert!(!full_dag.receiver_had_current_head_after_first_wave);
    assert!(head_hint.receiver_had_current_head_after_first_wave);
    assert!(full_dag.receiver_has_current_head);
    assert!(head_hint.receiver_has_current_head);
}

#[nuclei::test(threads = 0)]
async fn test_replication_result_merged_but_not_marked() {
    // Test that MergedButNotMarked is a distinct result type
    let cid = test_cid();
    let result = ReplicationResult::MergedButNotMarked {
        cid,
        error: "mark_as_merged failed".to_string(),
    };

    // Verify the result contains the expected data
    match result {
        ReplicationResult::MergedButNotMarked { cid: c, error } => {
            assert_eq!(c, cid);
            assert!(error.contains("mark_as_merged"));
        }
        _ => panic!("Expected MergedButNotMarked"),
    }
}

#[nuclei::test(threads = 0)]
async fn test_replication_result_merged_but_broadcast_failed() {
    // Test that MergedButBroadcastFailed is a distinct result type
    let cid = test_cid();
    let result = ReplicationResult::MergedButBroadcastFailed {
        cid,
        doc_id: "doc123".to_string(),
        collection_id: "col1".to_string(),
        broadcast_error: "no peers connected".to_string(),
    };

    // Verify the result contains the expected data
    match result {
        ReplicationResult::MergedButBroadcastFailed {
            cid: c,
            doc_id,
            collection_id,
            broadcast_error,
        } => {
            assert_eq!(c, cid);
            assert_eq!(doc_id, "doc123");
            assert_eq!(collection_id, "col1");
            assert!(broadcast_error.contains("no peers"));
        }
        _ => panic!("Expected MergedButBroadcastFailed"),
    }
}

#[nuclei::test(threads = 0)]
async fn test_run_serializes_duplicate_cids() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();

    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let (tx, rx) = mpsc::channel(2);
    for _ in 0..2 {
        tx.send(SyncEvent::BlockReceived {
            cid,
            doc_id: "doc1".to_string(),
            collection_id: "col1".to_string(),
            creator: "peer1".to_string(),
            sender_peer: Some("sender1".to_string()),
            is_explicit_replicator: true,
            explicit_replay_authorization: None,
        })
        .await
        .unwrap();
    }
    drop(tx);

    let handler = Arc::new(SlowMergeHandler::new());
    let (result_tx, mut result_rx) = mpsc::channel(64);

    ReplicationLoop::run(
        Arc::new(coordinator),
        rx.into(),
        handler.clone(),
        ReplicationConfig::default(),
        move |result| {
            let _ = result_tx.try_send(result.clone());
        },
    )
    .await;

    let mut results = Vec::new();
    for _ in 0..2 {
        results.push(
            crate::rt::time::timeout(Duration::from_secs(1), result_rx.recv())
                .await
                .expect("result should arrive")
                .expect("result channel should remain open"),
        );
    }

    assert_eq!(handler.calls(), 1, "duplicate CID should merge once");
    assert_eq!(
        handler.max_in_flight(),
        1,
        "duplicate CID merges must not overlap"
    );
    assert!(results
        .iter()
        .any(|result| matches!(result, ReplicationResult::Merged { cid: c, .. } if *c == cid)));
    assert!(results.iter().any(|result| {
        matches!(
            result,
            ReplicationResult::Skipped {
                cid: c,
                terminal: true,
                reason,
                ..
            } if *c == cid && reason == "already merged"
        )
    }));
}

/// A merge claims nothing in the process queue: while another task owns the
/// CID's fetch or ingest, the merge runs at once. One merge per CID comes
/// from the merge transaction's race on the block's applied key.
#[nuclei::test(threads = 0)]
async fn a_merge_does_not_wait_for_the_owner_of_the_cid_fetch() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();
    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();
    let fetch_owner = coordinator
        .manager()
        .process_queue()
        .try_acquire_nowait(&cid)
        .unwrap();

    let handler = TestMergeHandler::new(true, false);
    let event = SyncEvent::BlockReceived {
        cid,
        doc_id: "doc1".to_string(),
        collection_id: "col1".to_string(),
        creator: "peer1".to_string(),
        sender_peer: Some("sender1".to_string()),
        is_explicit_replicator: true,
        explicit_replay_authorization: None,
    };
    let result = crate::rt::time::timeout(
        Duration::from_secs(5),
        super::handlers::process_one_event(
            &coordinator,
            event,
            &handler,
            &ReplicationConfig::default(),
        ),
    )
    .await
    .expect("a merge must not wait for the owner of the CID's fetch");

    assert!(
        matches!(result, ReplicationResult::Merged { cid: merged, .. } if merged == cid),
        "{result:?}"
    );
    assert_eq!(handler.calls(), 1);
    assert!(
        coordinator.manager().process_queue().is_active(&cid),
        "the fetch owner keeps its claim"
    );
    drop(fetch_owner);
    assert!(!coordinator.manager().process_queue().is_active(&cid));
}

// =========================================================================
// Batch merge tests
// =========================================================================

#[nuclei::test(threads = 0)]
async fn test_run_uses_one_observable_batch_merge_pipeline() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let (tx, rx) = mpsc::channel(2);
    for i in 0..2 {
        let data = format!("canonical-batch-{i}");
        let cid = make_cid(data.as_bytes());
        blockstore.put(&cid, data.as_bytes()).await.unwrap();
        tx.send(SyncEvent::BlockReceived {
            cid,
            doc_id: format!("doc{i}"),
            collection_id: "col1".to_string(),
            creator: "peer1".to_string(),
            sender_peer: None,
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
        })
        .await
        .unwrap();
    }
    drop(tx);

    let handler = Arc::new(BatchTestHandler::new());
    let observed_merges = Arc::new(AtomicUsize::new(0));
    let observed_merges_for_loop = observed_merges.clone();
    ReplicationLoop::run(
        Arc::new(coordinator),
        rx.into(),
        handler.clone(),
        ReplicationConfig::default(),
        move |result| {
            if matches!(result, ReplicationResult::Merged { .. }) {
                observed_merges_for_loop.fetch_add(1, Ordering::SeqCst);
            }
        },
    )
    .await;

    assert_eq!(handler.batch_calls(), 1);
    assert_eq!(handler.batch_block_count(), 2);
    assert_eq!(handler.per_block_calls(), 0);
    assert_eq!(observed_merges.load(Ordering::SeqCst), 2);
}

#[nuclei::test(threads = 0)]
async fn test_process_next_batch_caps_drain_at_config_batch_size() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let (tx, rx) = mpsc::channel(16);
    for i in 0..10 {
        let data = format!("block{}", i);
        let cid = make_cid(data.as_bytes());
        blockstore.put(&cid, data.as_bytes()).await.unwrap();
        tx.send(SyncEvent::BlockReceived {
            cid,
            doc_id: format!("doc{}", i),
            collection_id: "col1".to_string(),
            creator: "peer1".to_string(),
            sender_peer: None,
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
        })
        .await
        .unwrap();
    }

    let config = ReplicationConfig {
        continue_on_error: true,
        rebroadcast_on_merge: false,
        batch_size: 3,
    };
    let handler = BatchTestHandler::new();

    let mut events = crate::sync::SyncEventReceiver::from(rx);
    let results =
        ReplicationLoop::process_next_batch(&coordinator, &mut events, &handler, &config).await;

    assert_eq!(results.len(), 3);
    assert_eq!(handler.batch_calls(), 1);
    assert_eq!(handler.batch_block_count(), 3);
    assert_eq!(
        std::iter::from_fn(|| events.try_recv().ok()).count(),
        7,
        "remaining backlog must stay queued"
    );
}

#[nuclei::test(threads = 0)]
async fn test_process_merge_batch_rebroadcasts_when_config_enabled() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = make_cid(b"rebroadcast-batch");
    blockstore.put(&cid, b"rebroadcast-batch").await.unwrap();

    let transport = NoopTransport::new();
    let transport_handle = transport.clone();
    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        transport,
        blockstore.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let events = vec![SyncEvent::BlockReceived {
        cid,
        doc_id: "doc1".to_string(),
        collection_id: "col1".to_string(),
        creator: "peer1".to_string(),
        sender_peer: None,
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
    }];
    let config = ReplicationConfig {
        continue_on_error: true,
        rebroadcast_on_merge: true,
        batch_size: 50,
    };
    let handler = BatchTestHandler::new();
    // Rebroadcast requires at least one connected peer; peerless nodes skip
    // gossip broadcasts (#3940).
    coordinator.peer_state().peer_connected("remote-peer");

    let results = process_merge_batch(&coordinator, events, &handler, &config).await;

    assert!(matches!(
        results.as_slice(),
        [ReplicationResult::Merged { cid: merged_cid, .. }] if *merged_cid == cid
    ));
    assert_eq!(
        transport_handle.publish_calls(),
        2,
        "document and collection topics should be rebroadcast"
    );
}

#[nuclei::test(threads = 0)]
async fn merged_head_forwards_to_configured_replicator_without_gossip_rebroadcast() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = make_cid(b"forward-merged-head");
    let block = b"forward-merged-head";
    blockstore.put(&cid, block).await.unwrap();

    let transport = NoopTransport::new();
    let transport_handle = transport.clone();
    let downstream = PeerId::new("downstream-peer".to_string());
    transport_handle.set_replicators(vec![ReplicatorInfo::from_raw(
        downstream.to_string(),
        vec!["col1".to_string()],
        Vec::new(),
    )]);
    let (mut coordinator, _events) =
        crate::sync::coordinator::SyncCoordinator::with_access_control(
            transport,
            blockstore,
            crate::network::test_network(),
            crate::sync::SyncConfig::default(),
            AccessMode::Open,
            Arc::new(crate::ReplicatorRegistry::new()),
            Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
            Arc::new(EqOnlyFilterMatcher),
        )
        .await
        .unwrap();
    coordinator.peer_state().peer_connected(downstream.as_str());
    let (failure_tx, mut failure_rx) = crate::rt::mpsc::channel(8);
    coordinator.set_failure_channel(failure_tx);
    crate::rt::spawn(async move {
        while let Some(mut event) = failure_rx.recv().await {
            if let Some(durable_tx) = event.durable_tx.take() {
                let generation = Some(event.marker_generation.unwrap_or(1));
                let _ = durable_tx.send(generation);
            }
        }
    })
    .detach();

    let events = vec![SyncEvent::BlockReceived {
        cid,
        doc_id: "doc1".to_string(),
        collection_id: "col1".to_string(),
        creator: "did:key:creator".to_string(),
        sender_peer: Some("upstream-peer".to_string()),
        is_explicit_replicator: true,
        explicit_replay_authorization: None,
    }];
    let results = process_merge_batch(
        &coordinator,
        events,
        &BatchTestHandler::new(),
        &ReplicationConfig::default(),
    )
    .await;

    assert!(matches!(
        results.as_slice(),
        [ReplicationResult::Merged { cid: merged_cid, .. }] if *merged_cid == cid
    ));
    let (requested_peer, request) = crate::rt::time::timeout(
        Duration::from_secs(1),
        transport_handle.next_pushlog_request(),
    )
    .await
    .expect("merged head should be forwarded to the configured downstream replicator");

    assert_eq!(requested_peer, downstream);
    assert_eq!(request.cid.as_ref(), cid.to_bytes());
    assert_eq!(request.block.as_ref(), block);
    assert_eq!(request.creator, "did:key:creator");
    assert!(transport_handle.take_pushlog_requests().is_empty());
    assert_eq!(transport_handle.publish_calls(), 0);
}

#[nuclei::test(threads = 0)]
async fn rapid_collection_commits_publish_only_the_current_head() {
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta};

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let transport = NoopTransport::new();
    let transport_handle = transport.clone();
    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        transport,
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let head = |priority| {
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema".to_string(),
                priority,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let data = block.to_dag_cbor().unwrap();
        let cid = block.generate_cid().unwrap();
        (cid, data)
    };
    // A peer is subscribed: with none, a write is announced at once and
    // never coalesced (#2841).
    coordinator.peer_state().peer_connected("remote-peer");
    coordinator
        .peer_state()
        .peer_subscribed("remote-peer", "collection".to_string());
    let first = head(1);
    let second = head(2);
    let current = head(3);

    let (first_result, second_result, current_result) = futures::join!(
        coordinator.broadcast_local_update(&first.0, &first.1, "", "collection"),
        coordinator.broadcast_local_update(&second.0, &second.1, "", "collection"),
        coordinator.broadcast_local_update(&current.0, &current.1, "", "collection"),
    );
    assert!(first_result.is_ok());
    assert!(second_result.is_ok());
    assert!(current_result.is_ok());
    assert_eq!(
        transport_handle.publish_calls(),
        1,
        "one current collection head must be published once to its collection topic only"
    );
    assert_eq!(coordinator.sync_status().await.broadcast_coalesced_total, 2);
}

#[nuclei::test(threads = 0)]
async fn test_batch_validates_explicit_replay_before_merge() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = make_cid(b"auth-rejected");
    blockstore.put(&cid, b"auth-rejected").await.unwrap();
    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();

    let handler = RejectingAuthorizationHandler::new();
    let events = vec![SyncEvent::BlockReceived {
        cid,
        doc_id: "doc1".to_string(),
        collection_id: "col1".to_string(),
        creator: "did:key:authorizer".to_string(),
        sender_peer: Some("source-peer".to_string()),
        is_explicit_replicator: true,
        explicit_replay_authorization: Some(ExplicitReplayAuthorization {
            source_peer_id: "source-peer".to_string(),
            target_peer_id: "target-peer".to_string(),
            collection_id: "col1".to_string(),
            authorizer_did: "did:key:authorizer".to_string(),
            expires_at: u64::MAX,
            capability: None,
        }),
    }];

    let results = process_merge_batch(
        &coordinator,
        events,
        &handler,
        &ReplicationConfig::default(),
    )
    .await;

    assert!(matches!(
        results.as_slice(),
        [ReplicationResult::Failed { error, .. }] if error.contains("authorization rejected")
    ));
    assert_eq!(handler.validation_calls(), 1);
    assert_eq!(handler.batch_calls(), 0);
}

#[nuclei::test(threads = 0)]
async fn test_default_handle_block_batch_calls_per_block() {
    // The default handle_block_batch delegates to handle_block per block.
    let handler = TestMergeHandler::new(true, false);
    let blocks: Vec<MergeBlock> = (0..5)
        .map(|i| {
            let data = format!("block{}", i);
            MergeBlock {
                cid: make_cid(data.as_bytes()),
                block_data: bytes::Bytes::from(data.into_bytes()),
                doc_id: format!("doc{}", i),
                collection_id: "col1".to_string(),
                creator: "peer1".to_string(),
                sender_peer: None,
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                verified_creator: None,
            }
        })
        .collect();

    let results = handler.handle_block_batch(&blocks).await;

    assert_eq!(results.len(), 5);
    assert!(results.iter().all(|r| r.as_ref().unwrap().is_merged()));
    assert_eq!(
        handler.calls(),
        5,
        "default impl should call handle_block per block"
    );
}

#[nuclei::test(threads = 0)]
async fn test_batch_handler_receives_all_blocks_at_once() {
    // A custom handle_block_batch override gets all blocks in one call.
    let handler = BatchTestHandler::new();
    let blocks: Vec<MergeBlock> = (0..10)
        .map(|i| {
            let data = format!("block{}", i);
            MergeBlock {
                cid: make_cid(data.as_bytes()),
                block_data: bytes::Bytes::from(data.into_bytes()),
                doc_id: format!("doc{}", i),
                collection_id: "col1".to_string(),
                creator: "peer1".to_string(),
                sender_peer: None,
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                verified_creator: None,
            }
        })
        .collect();

    let results = handler.handle_block_batch(&blocks).await;

    assert_eq!(results.len(), 10);
    assert!(results.iter().all(|r| r.as_ref().unwrap().is_merged()));
    assert_eq!(handler.batch_calls(), 1, "batch should be called once");
    assert_eq!(
        handler.batch_block_count(),
        10,
        "batch should receive all 10 blocks"
    );
    assert_eq!(
        handler.per_block_calls(),
        0,
        "handle_block should NOT be called"
    );
}

#[nuclei::test(threads = 0)]
async fn test_batch_handler_partial_failure() {
    // When one block in a batch fails, the rest still get results.
    let handler = BatchTestHandler::with_failure_at(2);
    let blocks: Vec<MergeBlock> = (0..5)
        .map(|i| {
            let data = format!("block{}", i);
            MergeBlock {
                cid: make_cid(data.as_bytes()),
                block_data: bytes::Bytes::from(data.into_bytes()),
                doc_id: format!("doc{}", i),
                collection_id: "col1".to_string(),
                creator: "peer1".to_string(),
                sender_peer: None,
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                verified_creator: None,
            }
        })
        .collect();

    let results = handler.handle_block_batch(&blocks).await;

    assert_eq!(results.len(), 5);
    assert!(results[0].is_ok());
    assert!(results[1].is_ok());
    assert!(results[2].is_err());
    assert!(results[3].is_ok());
    assert!(results[4].is_ok());
}

#[nuclei::test(threads = 0)]
async fn test_batch_handler_empty_batch() {
    let handler = BatchTestHandler::new();
    let results = handler.handle_block_batch(&[]).await;

    assert!(results.is_empty());
    assert_eq!(handler.batch_calls(), 1, "batch called even when empty");
    assert_eq!(handler.batch_block_count(), 0);
}

#[nuclei::test(threads = 0)]
async fn test_batch_handler_single_block() {
    // Single-block batch should still go through handle_block_batch.
    let handler = BatchTestHandler::new();
    let blocks = vec![MergeBlock {
        cid: make_cid(b"single"),
        block_data: bytes::Bytes::from_static(b"single"),
        doc_id: "doc0".to_string(),
        collection_id: "col1".to_string(),
        creator: "peer1".to_string(),
        sender_peer: None,
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        verified_creator: None,
    }];

    let results = handler.handle_block_batch(&blocks).await;

    assert_eq!(results.len(), 1);
    assert!(results[0].as_ref().unwrap().is_merged());
    assert_eq!(handler.batch_calls(), 1);
    assert_eq!(handler.batch_block_count(), 1);
}

#[nuclei::test(threads = 0)]
async fn test_merge_block_metadata_preserved() {
    // Verify that MergeBlock fields are accessible to the batch handler.
    let handler = TestMergeHandler::new(true, false);
    let cid = make_cid(b"metadata-test");
    let blocks = vec![MergeBlock {
        cid,
        block_data: bytes::Bytes::from_static(b"test data"),
        doc_id: "my-doc".to_string(),
        collection_id: "my-collection".to_string(),
        creator: "my-peer".to_string(),
        sender_peer: None,
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        verified_creator: None,
    }];

    // The default impl passes metadata through to handle_block.
    // We can't inspect the metadata inside TestMergeHandler, but we can
    // verify the call succeeds and the block round-trips correctly.
    let results = handler.handle_block_batch(&blocks).await;
    assert_eq!(results.len(), 1);
    assert!(results[0].as_ref().unwrap().is_merged());
    assert_eq!(blocks[0].doc_id, "my-doc");
    assert_eq!(blocks[0].collection_id, "my-collection");
    assert_eq!(blocks[0].creator, "my-peer");
}

#[nuclei::test(threads = 0)]
async fn test_default_batch_propagates_errors() {
    // The default handle_block_batch should propagate per-block errors.
    let handler = TestMergeHandler::new(false, false); // all blocks fail
    let blocks: Vec<MergeBlock> = (0..3)
        .map(|i| {
            let data = format!("block{}", i);
            MergeBlock {
                cid: make_cid(data.as_bytes()),
                block_data: bytes::Bytes::from(data.into_bytes()),
                doc_id: format!("doc{}", i),
                collection_id: "col1".to_string(),
                creator: "peer1".to_string(),
                sender_peer: None,
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                verified_creator: None,
            }
        })
        .collect();

    let results = handler.handle_block_batch(&blocks).await;

    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|r| r.is_err()));
    assert_eq!(
        handler.calls(),
        3,
        "default impl calls handle_block for each"
    );
}

#[nuclei::test(threads = 0)]
async fn test_default_batch_mixed_skip_and_merge() {
    // Test that skip outcomes are preserved through the batch.
    let handler = TestMergeHandler::new(true, true); // all blocks skip
    let blocks: Vec<MergeBlock> = (0..3)
        .map(|i| {
            let data = format!("block{}", i);
            MergeBlock {
                cid: make_cid(data.as_bytes()),
                block_data: bytes::Bytes::from(data.into_bytes()),
                doc_id: format!("doc{}", i),
                collection_id: "col1".to_string(),
                creator: "peer1".to_string(),
                sender_peer: None,
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                verified_creator: None,
            }
        })
        .collect();

    let results = handler.handle_block_batch(&blocks).await;

    assert_eq!(results.len(), 3);
    for result in &results {
        assert!(result.as_ref().unwrap().is_skipped());
    }
}

async fn coordinator_with_block(cid: Cid) -> crate::sync::coordinator::SyncCoordinator {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    blockstore.put(&cid, b"test data").await.unwrap();
    let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        NoopTransport::new(),
        blockstore,
        crate::network::test_network(),
        crate::sync::SyncConfig::default(),
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();
    coordinator
}

fn blocks_received(
    coordinator: &crate::sync::coordinator::SyncCoordinator,
    sender: &str,
) -> crate::sync::SyncOutcomes {
    coordinator
        .peer_state()
        .history(sender)
        .map(|history| history.blocks_received)
        .unwrap_or_default()
}

#[nuclei::test(threads = 0)]
async fn merged_block_records_block_received_from_sender() {
    let cid = test_cid();
    let coordinator = coordinator_with_block(cid).await;
    let config = ReplicationConfig {
        rebroadcast_on_merge: false,
        ..ReplicationConfig::default()
    };

    let result = handle_block_received(
        &coordinator,
        &TestMergeHandler::new(true, false),
        &config,
        cid,
        BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true),
    )
    .await;

    assert!(matches!(result, ReplicationResult::Merged { .. }));
    let received = blocks_received(&coordinator, "sender1");
    assert_eq!((received.succeeded, received.failed), (1, 0));
    let status = coordinator.sync_status().await;
    let summary = status
        .peers
        .iter()
        .find(|peer| peer.peer_id == "sender1")
        .expect("sender is summarized");
    assert_eq!(summary.last_block_received_at, received.last_succeeded_at);
    assert_eq!(summary.last_head_acked_at, None);

    let details = coordinator
        .peer_details(&PeerId::new("sender1".to_string()))
        .await;
    assert_eq!(details.history.blocks_received, received);
    assert!(details.connection.is_none());
    assert!(details.source_errors.is_empty());
}

#[nuclei::test(threads = 0)]
async fn failed_merge_records_the_merge_error() {
    let cid = test_cid();
    let coordinator = coordinator_with_block(cid).await;

    let result = handle_block_received(
        &coordinator,
        &TestMergeHandler::new(false, false),
        &ReplicationConfig::default(),
        cid,
        BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true),
    )
    .await;

    assert!(matches!(result, ReplicationResult::Failed { .. }));
    let received = blocks_received(&coordinator, "sender1");
    assert_eq!((received.succeeded, received.failed), (0, 1));
    assert_eq!(received.last_succeeded_at, None);
    assert_eq!(
        received.last_failure.map(|failure| failure.error),
        Some("TestError: merge failed".to_string())
    );
}

#[nuclei::test(threads = 0)]
async fn batched_merge_records_each_outcome_for_sender() {
    let cid = test_cid();
    let config = ReplicationConfig {
        rebroadcast_on_merge: false,
        ..ReplicationConfig::default()
    };
    let event = || SyncEvent::BlockReceived {
        cid,
        doc_id: "doc1".to_string(),
        collection_id: "col1".to_string(),
        creator: "peer1".to_string(),
        sender_peer: Some("sender1".to_string()),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
    };

    let failing = coordinator_with_block(cid).await;
    process_merge_batch(
        &failing,
        vec![event()],
        &TestMergeHandler::new(false, false),
        &config,
    )
    .await;
    let received = blocks_received(&failing, "sender1");
    assert_eq!((received.succeeded, received.failed), (0, 1));

    let merging = coordinator_with_block(cid).await;
    let results = process_merge_batch(
        &merging,
        vec![event()],
        &TestMergeHandler::new(true, false),
        &config,
    )
    .await;
    assert!(matches!(results[0], ReplicationResult::Merged { .. }));
    let received = blocks_received(&merging, "sender1");
    assert_eq!((received.succeeded, received.failed), (1, 0));
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn peer_details_follows_a_pending_root_into_quarantine() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let cid = test_cid();
    blockstore.put(&cid, b"test data").await.unwrap();
    let (coordinator, _pending_store) = coordinator_with_live_pending_dag(blockstore, cid).await;
    coordinator.manager().resync_persisted_pending_dags().await;
    coordinator
        .replicators()
        .set_peer_collections("sender1", &["col1".to_string()]);
    let sender = PeerId::new("sender1".to_string());

    let pending = coordinator.peer_details(&sender).await;
    assert_eq!(pending.pending_fetch_count, 1);
    assert_eq!(pending.pending_fetches[0].root_cid, cid.to_string());
    assert_eq!(pending.pending_fetches[0].doc_id, "doc1");
    assert_eq!(pending.replicated_collections, vec!["col1".to_string()]);
    assert!(pending.quarantined.is_empty());

    handle_block_received(
        &coordinator,
        &RejectingMergeHandler::new("unique constraint violation"),
        &ReplicationConfig::default(),
        cid,
        BlockMetadata::normal("doc1", "col1", "peer1", Some("sender1"), true),
    )
    .await;

    let quarantined = coordinator.peer_details(&sender).await;
    assert_eq!(quarantined.pending_fetch_count, 0);
    assert_eq!(quarantined.quarantined.len(), 1);
    assert_eq!(quarantined.quarantined[0].root_cid, cid.to_string());
    assert_eq!(
        quarantined.quarantined[0].reason,
        "unique constraint violation"
    );
    assert!(quarantined.quarantined[0].quarantined_at.is_some());
    let received = quarantined.history.blocks_received;
    assert_eq!(received.failed, 1);
    assert_eq!(
        received.last_failure.map(|failure| failure.error),
        Some("quarantined: unique constraint violation".to_string())
    );

    let other = coordinator
        .peer_details(&PeerId::new("other".to_string()))
        .await;
    assert!(other.quarantined.is_empty());
    assert_eq!(other.history, crate::sync::PeerHistory::default());
}

/// #3493: a DocSync document whose every head is already merged comes out of
/// the loop as an applied terminal skip, which the adapter publishes as a
/// merge report, and it runs no merge.
#[nuclei::test(threads = 0)]
async fn heads_already_merged_is_an_applied_skip_without_a_merge() {
    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let cid = test_cid();
    let (coordinator, _pending_store) = coordinator_with_live_pending_dag(blockstore, cid).await;
    let handler = TestMergeHandler::new(true, false);

    let result = process_event(
        &coordinator,
        SyncEvent::HeadsAlreadyMerged {
            cid,
            doc_id: "doc1".to_string(),
            collection_id: String::new(),
        },
        &handler,
        &ReplicationConfig::default(),
    )
    .await;

    match result {
        ReplicationResult::Skipped {
            cid: skipped,
            doc_id,
            reason,
            terminal: true,
            ..
        } => {
            assert_eq!(skipped, cid);
            assert_eq!(doc_id, "doc1");
            assert!(MergeOutcome::skip_reason_is_applied(&reason), "{reason}");
        }
        other => panic!("expected an applied terminal skip, got {other:?}"),
    }
    assert_eq!(handler.calls(), 0);
}

/// A restored record with no source asks for the links its walk named, and
/// names the peers that advertised them - not unrelated peers that happen to
/// be connected.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
async fn sourceless_dispatch_requests_off_window_link_from_its_provider() {
    check_sourceless_dispatch(2, false).await;
}

#[nuclei::test]
async fn sourceless_dispatch_skips_a_stale_request_when_links_arrive() {
    check_sourceless_dispatch(2, true).await;
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
async fn sourceless_dispatch_refills_after_a_partial_batch() {
    check_sourceless_dispatch(
        crate::sync::coordinator::dag_fetcher::SELECTIVE_FETCH_BATCH_SIZE + 1,
        false,
    )
    .await;
}

async fn check_sourceless_dispatch(width: usize, arrived: bool) {
    use crate::sync::coordinator::dag_fetcher::SELECTIVE_FETCH_BATCH_SIZE;
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload};

    let store = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let leaf = |name: &str| {
        let block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: name.to_string(),
                priority: 1,
                collection_version_id: "schema1".to_string(),
                data: name.as_bytes().to_vec(),
            }),
            vec![],
            vec![],
        );
        let cid = block.generate_cid().unwrap();
        let data = block.to_dag_cbor().unwrap();
        (cid, data)
    };
    let source = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let mut links = Vec::with_capacity(width);
    for index in 0..width {
        let name = format!("field{index}");
        let (cid, data) = leaf(&name);
        source.put(&cid, &data).await.unwrap();
        links.push(DAGLink::new(&name, cid));
    }
    let on_window = links[0].link;
    let off_window = links[1].link;
    let root_block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema1".to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        links,
    );
    let root_data = root_block.to_dag_cbor().unwrap();
    let root_cid = root_block.generate_cid().unwrap();
    store.put(&root_cid, &root_data).await.unwrap();

    let transport = PollFetchTransport::with_car_source(store.clone(), source);
    let transport_handle = transport.clone();
    let (coordinator, mut events) = crate::sync::coordinator::SyncCoordinator::with_access_control(
        transport,
        store.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig {
            max_pending_frontier_per_root: 1,
            ..crate::sync::SyncConfig::default()
        },
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();
    coordinator.peer_state().peer_connected("advertiser");
    coordinator
        .peer_state()
        .peer_has_cid("advertiser", off_window);
    coordinator.peer_state().peer_connected("unrelated");

    let mut dag = crate::sync::manager::PendingDag {
        doc_id: "doc".to_string(),
        collection_id: "schema1".to_string(),
        head_priority: None,
        creator: "creator".to_string(),
        missing: Default::default(),
        omitted_links: false,
        source_peer: None,
        // No fallbacks: an empty provider list must fall back to the
        // connection, so excluding it proves the advertiser was used.
        alternate_providers: Vec::new(),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        is_recovery_registered: true,
        inserted_at: web_time::Instant::now(),
        attempts: 0,
        fetch_failures: 0,
        last_fetch_error: None,
        next_retry_at: crate::rt::time::Instant::now(),
        key_arrival_pending: false,
        dispatches: 0,
        incomplete_attempts: 0,
        merge_continuation: false,
        estimates: Default::default(),
        origin: crate::sync::manager::pending::PendingOrigin::Push,
        storage_blocker: None,
    };
    dag.missing.insert(on_window);
    assert!(coordinator
        .manager()
        .insert_pending_dag_for_test(root_cid, dag));

    assert_eq!(
        coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
        1
    );
    let event = crate::rt::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("DagNeedsFetch")
        .expect("event");
    if arrived {
        for index in 0..width {
            let (cid, data) = leaf(&format!("field{index}"));
            store.put(&cid, &data).await.unwrap();
        }
    }
    let completed_walks = || {
        coordinator
            .manager()
            .diagnostics()
            .snapshot()
            .missing_link_walks
            .completed
    };
    let walks_before = completed_walks();
    let result = process_event(
        &coordinator,
        event,
        &TestMergeHandler::new(true, false),
        &ReplicationConfig::default(),
    )
    .await;
    if arrived {
        assert!(matches!(
            result, ReplicationResult::Skipped { cid, terminal: false, .. } if cid == root_cid
        ));
        assert!(transport_handle.sync_requests().is_none());
        assert!(
            matches!(events.try_recv(), Ok(SyncEvent::DagReady { root_cid: cid, .. }) if cid == root_cid)
        );
        assert_eq!(
            completed_walks() - walks_before,
            1,
            "hand off the completed walk without traversing the DAG again"
        );
        return;
    }
    let ReplicationResult::BlockSyncFetchStarted { query_id, .. } = result else {
        panic!("sourceless dispatch starts block sync: {result:?}");
    };
    assert_eq!(
        transport_handle.sync_requested_cids(),
        width.min(SELECTIVE_FETCH_BATCH_SIZE)
    );
    coordinator
        .handle_block_sync_complete(query_id, Ok(()), None)
        .await
        .unwrap();
    if width > SELECTIVE_FETCH_BATCH_SIZE {
        assert_eq!(
            coordinator.manager().pending_dag_missing(&root_cid).len(),
            1
        );
        assert!(
            events.try_recv().is_err(),
            "a partial batch cannot finish the root"
        );
        let due = crate::rt::time::Instant::now() + Duration::from_secs(90);
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(due),
            1
        );
        let event = events.try_recv().expect("next batch");
        let result = process_event(
            &coordinator,
            event,
            &TestMergeHandler::new(true, false),
            &ReplicationConfig::default(),
        )
        .await;
        let ReplicationResult::BlockSyncFetchStarted { query_id, .. } = result else {
            panic!("expected a second batch: {result:?}");
        };
        assert_eq!(transport_handle.sync_requested_cids(), width);
        coordinator
            .handle_block_sync_complete(query_id, Ok(()), None)
            .await
            .unwrap();
    }
    assert!(
        matches!(events.try_recv(), Ok(SyncEvent::DagReady { root_cid: cid, .. }) if cid == root_cid)
    );
    if width > SELECTIVE_FETCH_BATCH_SIZE {
        return;
    }

    let (providers, missing) = transport_handle
        .sync_requests()
        .expect("a request was issued");
    assert!(
        missing.contains(&off_window),
        "the omitted link is requested: {missing:?}"
    );
    assert!(
        providers.contains(&PeerId::new("advertiser".to_string())),
        "its advertiser is named: {providers:?}"
    );
    assert!(
        !providers.contains(&PeerId::new("source-peer".to_string())),
        "the fallback connection is not named when the advertiser is known: {providers:?}"
    );
}

/// Dispatch hands the peer's reservation over before it awaits anything, so a
/// root waiting behind that peer can proceed while the first fetch is still in
/// flight.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
async fn dispatch_releases_peer_permit_and_walks_once() {
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload};
    let store = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let transport = PollFetchTransport::new(store.clone(), make_cid(b"leaf"), vec![]);
    let transport_handle = transport.clone();
    let gate = Gate::default();
    let head_lookups = Arc::new(AtomicUsize::new(0));
    // Never released: the fetch stays at its first block request, so the walk
    // count read there is the count before that request.
    let transport = transport_handle.clone().with_gate(Gate::default());
    let (coordinator, mut events) = crate::sync::coordinator::SyncCoordinator::with_head_provider(
        transport,
        store.clone(),
        crate::network::test_network(),
        crate::sync::SyncConfig {
            max_concurrent_dag_fetches: 1,
            max_pending_frontier_per_root: 1,
            ..crate::sync::SyncConfig::default()
        },
        AccessMode::Open,
        Arc::new(crate::ReplicatorRegistry::new()),
        Arc::new(crate::sync::collection_store::MemoryCollectionStorage::default()),
        Arc::new(GatedHeads {
            gate: gate.clone(),
            lookups: head_lookups.clone(),
        }),
        Arc::new(EqOnlyFilterMatcher),
    )
    .await
    .unwrap();
    transport_handle.set_sync_completion(coordinator.manager().block_sync_completion_tracker());

    // A source-known, incomplete root: its source peer is reserved on dispatch.
    // The root names one absent child, so its walk has something to request.
    let child_block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "child".to_string(),
            priority: 1,
            collection_version_id: "schema1".to_string(),
            data: b"child".to_vec(),
        }),
        vec![],
        vec![],
    );
    let child_cid = child_block.generate_cid().unwrap();
    let child_data = child_block.to_dag_cbor().unwrap();
    let root_block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema1".to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new("child", child_cid)],
    );
    let root_data = root_block.to_dag_cbor().unwrap();
    let root_cid = root_block.generate_cid().unwrap();
    store.put(&root_cid, &root_data).await.unwrap();
    let _ = child_data;
    let mut dag = crate::sync::manager::PendingDag {
        doc_id: "doc".to_string(),
        collection_id: "schema1".to_string(),
        head_priority: None,
        creator: "creator".to_string(),
        missing: Default::default(),
        omitted_links: false,
        source_peer: Some("source-peer".to_string()),
        alternate_providers: Vec::new(),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        is_recovery_registered: true,
        inserted_at: web_time::Instant::now(),
        attempts: 0,
        fetch_failures: 0,
        last_fetch_error: None,
        next_retry_at: crate::rt::time::Instant::now(),
        key_arrival_pending: false,
        dispatches: 0,
        incomplete_attempts: 0,
        merge_continuation: false,
        estimates: Default::default(),
        origin: crate::sync::manager::pending::PendingOrigin::Push,
        storage_blocker: None,
    };
    dag.missing.insert(child_cid);

    assert!(coordinator
        .manager()
        .insert_pending_dag_for_test(root_cid, dag));

    assert_eq!(
        coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
        1
    );
    // The clock took the source peer's only permit.
    assert!(
        coordinator
            .dag_fetch_limiter()
            .try_reserve_peer("source-peer")
            .is_none(),
        "dispatch reserves the source peer"
    );

    let event = crate::rt::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("DagNeedsFetch")
        .expect("event");
    let walks_before = coordinator
        .manager()
        .diagnostics()
        .snapshot()
        .missing_link_walks
        .completed;
    let observed = transport_handle.clone();
    let gate_for_observer = gate.clone();
    let limiter_probe = async {
        crate::rt::time::timeout(Duration::from_secs(1), async {
            while head_lookups.load(Ordering::SeqCst) == 0 {
                crate::rt::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the handler reaches its document-heads lookup");
        // The handler is suspended inside its own await: its reservation must
        // already be free.
        let probe = coordinator
            .dag_fetch_limiter()
            .try_reserve_peer("source-peer");
        let released = probe.is_some();
        // The probe must not hold the permit while the fetch runs.
        drop(probe);
        gate_for_observer.release();
        // The first block request is served by the fixture's `sync_blocks`,
        // which records the request before answering it.
        crate::rt::time::timeout(Duration::from_secs(1), async {
            while observed.sync_requests().is_none() {
                crate::rt::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the fetch issues its first block request");
        let walks = coordinator
            .manager()
            .diagnostics()
            .snapshot()
            .missing_link_walks
            .completed;
        (released, walks)
    };
    let handler = TestMergeHandler::new(true, false);
    let config = ReplicationConfig::default();
    let process = process_event(&coordinator, event, &handler, &config);
    let (_result, (released, walks_at_first_request)) = futures::join!(process, limiter_probe);
    assert!(
        released,
        "the handler released the source peer's permit before its awaits"
    );
    // The handler walks nothing itself: the fetch's opening walk is the only
    // one, and it has completed by the time the request is issued.
    assert_eq!(
        walks_at_first_request - walks_before,
        1,
        "one opening walk before the first block request"
    );
}

/// A discovered peer already known as a fallback is promoted, not appended past
/// the rotation bound, and live evidence is never displaced by an unanswered
/// alternate.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
async fn discovered_provider_is_promoted_within_the_rotation_bound() {
    use crate::sync::coordinator::dag_context::DagFetchContext;

    let peer = |name: &str| crate::transport::PeerId::new(name.to_string());
    let source = peer("source");
    let context = DagFetchContext::new(
        "doc".to_string(),
        "schema1".to_string(),
        "creator".to_string(),
        source.clone(),
    )
    .with_alternate_providers(vec![peer("offline-a"), peer("offline-b"), peer("live-c")]);

    // `live-c` is already the last fallback; discovering it promotes it.
    let context = context
        .with_discovered_provider(peer("live-c"))
        .with_discovered_provider(peer("live-d"));

    let providers = context.providers();
    let head: Vec<_> = providers
        .iter()
        .take(3)
        .map(|peer| peer.as_str().to_string())
        .collect();
    assert_eq!(
        head,
        vec!["source", "live-c", "live-d"],
        "live evidence comes first: {providers:?}"
    );
    assert_eq!(
        providers.len(),
        1 + crate::sync::pending_store::MAX_PENDING_DAG_ALTERNATE_PROVIDERS,
        "the rotation stays bounded: {providers:?}"
    );
}
