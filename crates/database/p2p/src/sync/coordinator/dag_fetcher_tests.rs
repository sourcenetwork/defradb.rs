use super::*;

#[path = "../../../tests/unit/busy_provider_rotation.rs"]
mod busy_provider_rotation;
#[path = "../../../tests/unit/car_size_retry.rs"]
mod car_size_retry;
#[path = "../../../tests/unit/dag_fetch_depth.rs"]
mod dag_fetch_depth;
#[path = "../../../tests/unit/dag_fetch_haves.rs"]
mod dag_fetch_haves;
#[path = "../../../tests/unit/dag_fetch_logs.rs"]
mod dag_fetch_logs;
#[path = "../../../tests/unit/dag_readiness.rs"]
mod dag_readiness;
#[path = "../../../tests/unit/dispatch_merge_fifo.rs"]
mod dispatch_merge_fifo;
#[path = "../../../tests/unit/doc_sync_fetched_identity.rs"]
mod doc_sync_fetched_identity;
#[path = "../../../tests/unit/durable_overflow_rotation.rs"]
mod durable_overflow_rotation;
#[path = "../../../tests/unit/fetch_deadline.rs"]
mod fetch_deadline;
#[path = "../../../tests/unit/first_progress.rs"]
mod first_progress;
#[path = "../../../tests/unit/missing_link_walk.rs"]
mod missing_link_walk;
#[path = "../../../tests/unit/productive_quantum.rs"]
mod productive_quantum;
#[path = "../../../tests/unit/provider_ranking.rs"]
mod provider_ranking;
#[path = "../../../tests/unit/restart_slot_fairness.rs"]
mod restart_slot_fairness;
use crate::error::Result as P2PResult;
use crate::message::{
    BranchableSyncReply, BranchableSyncRequest, DocSyncReply, DocSyncRequest, PushLogBroadcast,
    PushLogReply, PushLogRequest, PushSEArtifactsRequest,
};
use crate::rt::mpsc;
use crate::sync::manager::SyncEvent;
use crate::topics::DefraTopic;
use crate::transport::{MessageId, P2PTransport, PeerAddr, PeerId};
use crate::{QueryId, ReplicatorInfo};
use async_trait::async_trait;
use blockstore::{Blockstore, DefraBlockstore};

use ipld_core::{codec::Codec, ipld, ipld::Ipld};
use kovan::{Atom, AtomOption};
use kovan_map::HopscotchMap;
use kovan_queue::seg_queue::SegQueue;
use multihash_codetable::{Code, MultihashDigest};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use serde_ipld_dagcbor::codec::DagCborCodec;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use storage::RegolithStore;

type StreamedBlocks = Arc<AtomOption<Vec<(Cid, Vec<u8>)>>>;
type EncodedBlocks = Vec<(Cid, Vec<u8>)>;
type CompletionSlot = Arc<AtomOption<crate::sync::manager::BlockSyncCompletionTracker>>;
type FailureAnswer = Arc<
    AtomOption<(
        crate::sync::manager::BlockSyncCompletionTracker,
        FetchFailureCause,
        Duration,
    )>,
>;

fn rapid_map<K, V>() -> HopscotchMap<K, V, rapidhash::fast::RandomState>
where
    K: std::hash::Hash + Eq + Clone + 'static,
    V: Clone + 'static,
{
    HopscotchMap::with_hasher(rapidhash::fast::RandomState::default())
}

fn make_cid(data: &[u8]) -> Cid {
    let hash = Code::Sha2_256.digest(data);
    Cid::new_v1(0x71, hash)
}

fn encode_ipld(ipld: Ipld) -> Vec<u8> {
    DagCborCodec::encode_to_vec(&ipld).unwrap()
}

fn peers(names: &[&str]) -> Vec<PeerId> {
    names
        .iter()
        .map(|name| PeerId::new(name.to_string()))
        .collect()
}

fn diagnostics() -> Arc<SyncDiagnostics> {
    Arc::new(SyncDiagnostics::default())
}

#[derive(Clone)]
struct TestTransport {
    peer_id: PeerId,
    pubkey: Vec<u8>,
    blockstore: Arc<DefraBlockstore>,
    selective_blocks: Arc<RapidHashMap<Cid, Vec<u8>>>,
    /// A request naming only the root is answered with the root block
    /// alone, as a reply cut at its size cap is.
    root_only_replies: Arc<AtomicBool>,
    sync_batches: Arc<Atom<Vec<Vec<Cid>>>>,
    sync_providers: Arc<SegQueue<String>>,
    dead_providers: Arc<HopscotchMap<String, (), rapidhash::fast::RandomState>>,
    skip_serving_syncs: Arc<AtomicUsize>,
    fail_connected_peers: Arc<AtomicBool>,
    connected_peers: Arc<Atom<Vec<PeerId>>>,
    cancelled_queries: Arc<SegQueue<u64>>,
    streamed_rooted_blocks: StreamedBlocks,
    stream_completion: CompletionSlot,
    failure_answer: FailureAnswer,
    early_deferred_completion: CompletionSlot,
    early_success_completion: CompletionSlot,
    stream_block_delay_nanos: Arc<AtomicU64>,
    stream_completed: Arc<AtomicBool>,
    cancelled_before_stream_complete: Arc<AtomicBool>,
    size_limited_providers: Arc<
        HopscotchMap<
            String,
            (Cid, crate::sync::manager::BlockSyncCompletionTracker),
            rapidhash::fast::RandomState,
        >,
    >,
    busy_providers: Arc<
        HopscotchMap<
            String,
            crate::sync::manager::BlockSyncCompletionTracker,
            rapidhash::fast::RandomState,
        >,
    >,
    disconnected_peers: Arc<Atom<Vec<String>>>,
    /// Every selective query from this index on is answered busy.
    busy_from_batch: Arc<AtomOption<(usize, crate::sync::manager::BlockSyncCompletionTracker)>>,
    fetch_stats: Arc<Atom<Vec<crate::transport::PeerFetchStats>>>,
    /// Providers that fail every selective query after a delay.
    refusing_providers: Arc<
        HopscotchMap<
            String,
            (crate::sync::manager::BlockSyncCompletionTracker, Duration),
            rapidhash::fast::RandomState,
        >,
    >,
    closure_provider: Arc<AtomOption<Arc<DefraBlockstore>>>,
    closure_rounds: Arc<Atom<Vec<(u32, usize)>>>,
    /// When non-zero, a served selective block lands this long after it was asked for.
    drip_delay_nanos: Arc<AtomicU64>,
    handoff_delay: Duration,
}

impl TestTransport {
    fn new(blockstore: Arc<DefraBlockstore>, selective_blocks: RapidHashMap<Cid, Vec<u8>>) -> Self {
        Self {
            peer_id: PeerId::new("local-peer".to_string()),
            pubkey: vec![1, 2, 3],
            blockstore,
            selective_blocks: Arc::new(selective_blocks),
            root_only_replies: Arc::new(AtomicBool::new(false)),
            sync_batches: Arc::new(Atom::new(Vec::new())),
            sync_providers: Arc::new(SegQueue::new()),
            dead_providers: Arc::new(rapid_map()),
            skip_serving_syncs: Arc::new(AtomicUsize::new(0)),
            fail_connected_peers: Arc::new(AtomicBool::new(false)),
            connected_peers: Arc::new(Atom::new(vec![
                PeerId::new("remote-peer".to_string()),
                PeerId::new("dead-peer".to_string()),
                PeerId::new("alt-peer".to_string()),
                PeerId::new("other-peer".to_string()),
            ])),
            cancelled_queries: Arc::new(SegQueue::new()),
            streamed_rooted_blocks: Arc::new(AtomOption::none()),
            stream_completion: Arc::new(AtomOption::none()),
            failure_answer: Arc::new(AtomOption::none()),
            early_deferred_completion: Arc::new(AtomOption::none()),
            early_success_completion: Arc::new(AtomOption::none()),
            stream_block_delay_nanos: Arc::new(AtomicU64::new(
                Duration::from_millis(10).as_nanos() as u64,
            )),
            stream_completed: Arc::new(AtomicBool::new(false)),
            cancelled_before_stream_complete: Arc::new(AtomicBool::new(false)),
            size_limited_providers: Arc::new(rapid_map()),
            busy_providers: Arc::new(rapid_map()),
            disconnected_peers: Arc::new(Atom::new(Vec::new())),
            busy_from_batch: Arc::new(AtomOption::none()),
            fetch_stats: Arc::new(Atom::new(Vec::new())),
            refusing_providers: Arc::new(rapid_map()),
            closure_provider: Arc::new(AtomOption::none()),
            closure_rounds: Arc::new(Atom::new(Vec::new())),
            drip_delay_nanos: Arc::new(AtomicU64::new(0)),
            handoff_delay: Duration::ZERO,
        }
    }

    /// Serve every selective block `delay` after it is asked for: a provider
    /// that keeps delivering, slowly.
    fn set_drip_delay(&self, delay: Duration) {
        self.drip_delay_nanos
            .store(delay.as_nanos() as u64, Ordering::SeqCst);
    }

    /// Serve depth-cut syncs from `provider` the way the pinc responder does.
    fn set_closure_provider(&self, provider: Arc<DefraBlockstore>) {
        self.closure_provider.store_some(provider);
    }

    /// Each depth-cut sync's depth and the number of blocks it served.
    fn closure_rounds(&self) -> Vec<(u32, usize)> {
        self.closure_rounds.load_clone()
    }

    fn disconnected_peers(&self) -> Vec<String> {
        self.disconnected_peers.load_clone()
    }

    /// Serve the first `from` selective queries, then answer every later one
    /// busy: a provider that delivers and then sheds.
    fn set_busy_from_batch(
        &self,
        from: usize,
        tracker: crate::sync::manager::BlockSyncCompletionTracker,
    ) {
        self.busy_from_batch.store_some((from, tracker));
    }

    /// What a provider sends for `missing`: a request naming the root is
    /// answered with the root's closure, as pinc does; any other request with
    /// the CIDs it names.
    async fn served(&self, root: Cid, missing: &[Cid]) -> Vec<Cid> {
        if missing != [root] {
            return missing.to_vec();
        }
        if self.root_only_replies.load(Ordering::SeqCst) {
            return vec![root];
        }
        let mut served = Vec::new();
        let mut stack = vec![root];
        while let Some(cid) = stack.pop() {
            if served.contains(&cid) {
                continue;
            }
            let data = match self.selective_blocks.get(&cid) {
                Some(data) => Some(data.clone()),
                None => self
                    .blockstore
                    .get(&cid)
                    .await
                    .ok()
                    .flatten()
                    .map(|data| data.to_vec()),
            };
            if let Some(data) = data {
                stack.extend(crate::sync::car::extract_links(&data));
            }
            served.push(cid);
        }
        served
    }

    /// Answer a request naming only the root with the root block alone.
    fn set_root_only_replies(&self) {
        self.root_only_replies.store(true, Ordering::SeqCst);
    }

    fn sync_batches(&self) -> Vec<Vec<Cid>> {
        self.sync_batches.load_clone()
    }

    fn sync_providers(&self) -> Vec<String> {
        std::iter::from_fn(|| self.sync_providers.pop()).collect()
    }

    fn mark_provider_dead(&self, peer: &str) {
        self.dead_providers.insert(peer.to_string(), ());
    }

    fn set_skip_serving_syncs(&self, count: usize) {
        self.skip_serving_syncs.store(count, Ordering::SeqCst);
    }

    fn set_fail_connected_peers(&self) {
        self.fail_connected_peers.store(true, Ordering::SeqCst);
    }

    fn set_connected_peers(&self, peers: Vec<PeerId>) {
        self.connected_peers.store(peers);
    }

    fn cancelled_queries(&self) -> Vec<u64> {
        std::iter::from_fn(|| self.cancelled_queries.pop()).collect()
    }

    fn set_streamed_rooted_blocks(
        &self,
        blocks: Vec<(Cid, Vec<u8>)>,
        completion: crate::sync::manager::BlockSyncCompletionTracker,
    ) {
        self.streamed_rooted_blocks.store_some(blocks);
        self.stream_completion.store_some(completion);
    }

    fn set_failure_answer(
        &self,
        completion: crate::sync::manager::BlockSyncCompletionTracker,
        cause: FetchFailureCause,
        after: Duration,
    ) {
        self.failure_answer.store_some((completion, cause, after));
    }

    fn set_early_deferred_completion(
        &self,
        completion: crate::sync::manager::BlockSyncCompletionTracker,
    ) {
        self.early_deferred_completion.store_some(completion);
    }

    fn set_early_success_completion(
        &self,
        completion: crate::sync::manager::BlockSyncCompletionTracker,
    ) {
        self.early_success_completion.store_some(completion);
    }

    fn cancelled_before_stream_complete(&self) -> bool {
        self.cancelled_before_stream_complete.load(Ordering::SeqCst)
    }

    fn stream_block_delay(&self) -> Duration {
        Duration::from_nanos(self.stream_block_delay_nanos.load(Ordering::SeqCst))
    }

    fn set_stream_block_delay(&self, delay: Duration) {
        self.stream_block_delay_nanos
            .store(delay.as_nanos() as u64, Ordering::SeqCst);
    }
}

#[async_trait]
impl P2PTransport for TestTransport {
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
        if self.fail_connected_peers.load(Ordering::SeqCst) {
            return Err(crate::error::Error::Transport(
                "peer listing unavailable".to_string(),
            ));
        }
        Ok(self.connected_peers.load_clone())
    }

    async fn fetch_stats(&self) -> P2PResult<Vec<crate::transport::PeerFetchStats>> {
        Ok(self.fetch_stats.load_clone())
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
        let served = self.served(root, &missing).await;
        let mut call_index = 0;
        self.sync_batches.rcu(|batches| {
            let mut next = batches.clone();
            next.push(missing.clone());
            call_index = next.len() - 1;
            next
        });
        for peer in &providers {
            self.sync_providers.push(peer.to_string());
        }
        let query_id = QueryId(call_index as u64 + 1);
        if let Some((cid, completion)) = providers.first().and_then(|peer| {
            self.size_limited_providers
                .get(peer.as_str())
                .filter(|(cid, _)| missing.contains(cid))
        }) {
            completion.size_limit(query_id, cid);
            return Ok(query_id);
        }
        if let Some((from, completion)) = self.busy_from_batch.load().map(|busy| busy.clone()) {
            if call_index >= from {
                completion.provider_busy(query_id);
                return Ok(query_id);
            }
        }
        if let Some(completion) = providers
            .first()
            .and_then(|peer| self.busy_providers.get(peer.as_str()))
        {
            completion.provider_busy(query_id);
            return Ok(query_id);
        }
        if let Some((completion, cause, after)) = self.failure_answer.load().as_deref().cloned() {
            let failure = FetchCompletion::Failure(cause);
            if after.is_zero() {
                completion.complete_with(query_id, failure);
            } else {
                crate::rt::spawn(async move {
                    crate::rt::time::sleep(after).await;
                    completion.complete_with(query_id, failure);
                })
                .detach();
            }
            return Ok(query_id);
        }
        if let Some((completion, delay)) = providers
            .first()
            .and_then(|peer| self.refusing_providers.get(peer.as_str()))
        {
            if delay.is_zero() {
                completion.complete(query_id, false);
            } else {
                crate::rt::spawn(async move {
                    crate::rt::time::sleep(delay).await;
                    completion.complete(query_id, false);
                })
                .detach();
            }
            return Ok(query_id);
        }
        // One contended ingest: the storage owner then stores and lets go.
        if let Some(completion) = self.early_deferred_completion.take() {
            completion.defer(query_id);
            return Ok(query_id);
        }
        let early_success = self.early_success_completion.load().as_deref().cloned();
        if let Some(completion) = early_success {
            // A transport can report success once it has handed every block
            // on as an event; the coordinator dispatches those events and the
            // completion as independent tasks, so the poll owner can observe
            // Success while the puts are still landing.
            completion.complete(query_id, true);
            let blockstore = Arc::clone(&self.blockstore);
            let delay = self.stream_block_delay();
            let blocks: Vec<(Cid, Vec<u8>)> = served
                .iter()
                .filter_map(|cid| {
                    self.selective_blocks
                        .get(cid)
                        .map(|data| (*cid, data.clone()))
                })
                .collect();
            let ingest = async move {
                for (cid, data) in blocks {
                    blockstore.put(&cid, &data).await.unwrap();
                }
            };
            if delay.is_zero() {
                ingest.await;
            } else {
                crate::rt::spawn(async move {
                    crate::rt::time::sleep(delay).await;
                    ingest.await;
                })
                .detach();
            }
            return Ok(query_id);
        }
        let streamed_blocks = self
            .streamed_rooted_blocks
            .take()
            .map(|blocks| blocks.to_vec());
        if let Some(streamed_blocks) = streamed_blocks {
            let blockstore = Arc::clone(&self.blockstore);
            let completion = self.stream_completion.load().as_deref().cloned();
            let stream_block_delay = self.stream_block_delay();
            let stream_completed = Arc::clone(&self.stream_completed);
            crate::rt::spawn(async move {
                for (cid, data) in streamed_blocks {
                    crate::rt::time::sleep(stream_block_delay).await;
                    blockstore.put(&cid, &data).await.unwrap();
                }
                stream_completed.store(true, Ordering::SeqCst);
                if let Some(completion) = completion {
                    completion.complete(query_id, true);
                }
            })
            .detach();
            return Ok(query_id);
        }
        if call_index < self.skip_serving_syncs.load(Ordering::SeqCst) {
            return Ok(query_id);
        }
        let all_dead = providers
            .iter()
            .all(|peer| self.dead_providers.contains_key(peer.as_str()));
        if all_dead {
            return Ok(query_id);
        }
        let drip = Duration::from_nanos(self.drip_delay_nanos.load(Ordering::SeqCst));
        if !drip.is_zero() {
            let blockstore = Arc::clone(&self.blockstore);
            let blocks: Vec<(Cid, Vec<u8>)> = served
                .iter()
                .filter_map(|cid| {
                    self.selective_blocks
                        .get(cid)
                        .map(|data| (*cid, data.clone()))
                })
                .collect();
            crate::rt::spawn(async move {
                crate::rt::time::sleep(drip).await;
                for (cid, data) in blocks {
                    blockstore.put(&cid, &data).await.unwrap();
                }
            })
            .detach();
            return Ok(query_id);
        }
        for cid in served {
            if let Some(data) = self.selective_blocks.get(&cid) {
                self.blockstore
                    .put(&cid, data)
                    .await
                    .map_err(|e| crate::error::Error::BlockstoreError(e.to_string()))?;
            }
        }
        Ok(query_id)
    }

    async fn sync_blocks_within(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        max_depth: u32,
        held: crate::message::HeldCids,
    ) -> P2PResult<QueryId> {
        if !self.handoff_delay.is_zero() {
            crate::rt::time::sleep(self.handoff_delay).await;
        }
        let provider = self.closure_provider.load().as_deref().cloned();
        if let Some(provider) = provider {
            let busy = providers
                .first()
                .is_some_and(|peer| self.busy_providers.contains_key(peer.as_str()));
            let served = if busy {
                0
            } else {
                let collected = crate::sync::car::collect_missing_region(
                    provider.as_ref(),
                    &missing,
                    &held.haves,
                    &held.present,
                    Some(max_depth),
                )
                .await?;
                let served = collected.blocks.len();
                for (cid, data) in collected.blocks {
                    self.blockstore.put(&cid, &data).await.unwrap();
                }
                served
            };
            self.closure_rounds.rcu(|rounds| {
                let mut next = rounds.clone();
                next.push((max_depth, served));
                next
            });
        }
        self.sync_blocks(root, providers, missing).await
    }

    async fn cancel_sync(&self, query_id: QueryId) -> P2PResult<bool> {
        if self.stream_completion.is_some() && !self.stream_completed.load(Ordering::SeqCst) {
            self.cancelled_before_stream_complete
                .store(true, Ordering::SeqCst);
        }
        self.cancelled_queries.push(query_id.0);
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

/// A rooted reply that holds only the root is finished by one batched
/// selective fetch of the root's children.
#[nuclei::test]
async fn poll_fetch_dag_recovers_partial_rooted_reply_with_batched_selective_fetch() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    let child_one_data = encode_ipld(ipld!({ "value": 1 }));
    let child_one_cid = make_cid(&child_one_data);
    let child_two_data = encode_ipld(ipld!({ "value": 2 }));
    let child_two_cid = make_cid(&child_two_data);
    let root_data = encode_ipld(ipld!({ "children": [child_one_cid, child_two_cid] }));
    let root_cid = make_cid(&root_data);

    let selective_blocks = RapidHashMap::from_iter([
        (root_cid, root_data),
        (child_one_cid, child_one_data.clone()),
        (child_two_cid, child_two_data.clone()),
    ]);
    let transport = TestTransport::new(blockstore.clone(), selective_blocks);
    transport.set_root_only_replies();

    let (event_tx, mut event_rx) = mpsc::channel(1);
    let source_peer = PeerId::new("remote-peer".to_string());

    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            source_peer.clone(),
        )
        .with_explicit_replicator(true),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    match event_rx.recv().await {
        Some(SyncEvent::DagReady {
            root_cid: ready_cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            ..
        }) => {
            assert_eq!(ready_cid, root_cid);
            assert_eq!(doc_id, "doc-id");
            assert_eq!(collection_id, "collection-id");
            assert_eq!(creator, "creator-id");
            assert_eq!(sender_peer.as_deref(), Some(source_peer.as_str()));
            assert!(is_explicit_replicator);
        }
        other => panic!("expected DagReady, got {:?}", other),
    }
    assert!(matches!(blockstore.has(&child_one_cid).await, Ok(true)));
    assert!(matches!(blockstore.has(&child_two_cid).await, Ok(true)));

    let batches = transport.sync_batches();
    assert_eq!(batches.len(), 2);
    assert_eq!(
        batches[0],
        vec![root_cid],
        "the root is asked for on its own"
    );

    let requested: RapidHashSet<_> = batches[1].iter().copied().collect();
    assert_eq!(
        requested,
        RapidHashSet::from_iter([child_one_cid, child_two_cid])
    );
}

#[nuclei::test]
async fn poll_fetch_dag_uses_known_missing_frontier_without_a_rooted_request() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    let child_data = encode_ipld(ipld!({ "value": 1 }));
    let child_cid = make_cid(&child_data);
    let root_data = encode_ipld(ipld!({ "child": child_cid }));
    let root_cid = make_cid(&root_data);

    blockstore.put(&root_cid, &root_data).await.unwrap();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data.clone())]),
    );

    let (event_tx, mut event_rx) = mpsc::channel(1);
    let source_peer = PeerId::new("remote-peer".to_string());

    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            source_peer,
        ),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
    assert_eq!(transport.sync_batches(), vec![vec![child_cid]]);
}

#[nuclei::test(start_paused = true)]
async fn rooted_selective_response_drains_before_query_is_reaped() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    let leaf_data = encode_ipld(ipld!({ "value": 1 }));
    let leaf_cid = make_cid(&leaf_data);
    let child_data = encode_ipld(ipld!({ "child": leaf_cid }));
    let child_cid = make_cid(&child_data);
    let root_data = encode_ipld(ipld!({ "child": child_cid }));
    let root_cid = make_cid(&root_data);
    blockstore.put(&root_cid, &root_data).await.unwrap();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(leaf_cid, leaf_data)]),
    );
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    transport.set_streamed_rooted_blocks(vec![(child_cid, child_data)], completion.clone());
    // The old 10-second coordinator poll window cancelled this otherwise
    // healthy response before the transport's 30-second bound could report
    // completion. Paused time keeps the regression deterministic and fast.
    transport.set_stream_block_delay(Duration::from_secs(11));

    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_block_sync_completions(completion)
        .with_rooted_provider_discovery(),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    assert!(matches!(blockstore.has(&leaf_cid).await, Ok(true)));
    assert!(
        !transport.cancelled_before_stream_complete(),
        "a productive rooted selective CAR must drain before cancellation"
    );
    assert_eq!(
        transport.sync_batches(),
        vec![vec![child_cid], vec![leaf_cid]]
    );
}

#[nuclei::test(start_paused = true)]
async fn exact_selective_batch_does_not_wait_for_a_lost_completion_signal() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    let child_data = encode_ipld(ipld!({ "value": 1 }));
    let child_cid = make_cid(&child_data);
    let root_data = encode_ipld(ipld!({ "child": child_cid }));
    let root_cid = make_cid(&root_data);
    // The walk asks for a child only once it holds the root.
    blockstore.put(&root_cid, &root_data).await.unwrap();
    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    let mut context = DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("remote-peer".to_string()),
    )
    .with_block_sync_completions(completion);
    let started = crate::rt::time::Instant::now();

    let outcome = poll_fetch_blocks(
        &root_cid,
        &[child_cid],
        &DynTransport::from_transport(transport.clone()),
        blockstore.as_ref(),
        &PeerId::new("remote-peer".to_string()),
        &mut context,
        FetchWindow {
            depth: ClosureDepth::initial(),
            quantum_ends: None,
            failures: None,
        },
    )
    .await;

    assert_eq!(outcome, ProviderWindowOutcome::Complete);
    assert_eq!(crate::rt::time::Instant::now(), started);
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
}

#[nuclei::test(start_paused = true)]
async fn exact_selective_failure_before_waiter_registration_is_observed_immediately() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    let child_data = encode_ipld(ipld!({ "value": 1 }));
    let child_cid = make_cid(&child_data);
    let root_data = encode_ipld(ipld!({ "child": child_cid }));
    let root_cid = make_cid(&root_data);
    let transport = TestTransport::new(blockstore.clone(), RapidHashMap::new());
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    transport.set_failure_answer(completion.clone(), FetchFailureCause::Error, Duration::ZERO);
    let mut context = DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("remote-peer".to_string()),
    )
    .with_block_sync_completions(completion);
    let started = crate::rt::time::Instant::now();

    let outcome = poll_fetch_blocks(
        &root_cid,
        &[child_cid],
        &DynTransport::from_transport(transport.clone()),
        blockstore.as_ref(),
        &PeerId::new("remote-peer".to_string()),
        &mut context,
        FetchWindow {
            depth: ClosureDepth::initial(),
            quantum_ends: None,
            failures: None,
        },
    )
    .await;

    assert_eq!(
        outcome,
        ProviderWindowOutcome::FailedFast(FetchFailureCause::Error),
        "an early failure answer is not a watchdog stall"
    );
    assert_eq!(
        crate::rt::time::Instant::now(),
        started,
        "an early terminal result must not burn the 30-second watchdog"
    );
    assert_eq!(transport.cancelled_queries(), vec![1]);
}

/// A doc or branchable sync reply has no per-root clock to come back to its
/// root, so a CAR ingest that coalesced behind another storage owner is
/// fetched again in place, without waiting out the completion watchdog.
#[nuclei::test(start_paused = true)]
async fn reply_driven_fetch_retries_a_contended_car_ingest_in_place() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();
    blockstore.put(&root_cid, &root_data).await.unwrap();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    transport.set_early_deferred_completion(completion.clone());
    let diagnostics = diagnostics();
    let (event_tx, mut event_rx) = mpsc::channel(1);
    let started = crate::rt::time::Instant::now();

    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_block_sync_completions(completion),
        DagFetchLimiter::new(2),
        diagnostics.clone(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    assert_eq!(transport.sync_batches().len(), 2);
    assert!(
        started.elapsed() < BLOCK_SYNC_COMPLETION_WATCHDOG,
        "the retry waited out the watchdog: {:?}",
        started.elapsed()
    );
    let snapshot = diagnostics.snapshot();
    assert_eq!(snapshot.pending_dag_fetch_deferred_contention, 1);
    assert_eq!(snapshot.pending_dag_fetch_exhausted, 0);
}

#[nuclei::test]
async fn poll_fetch_dag_continues_after_partial_selective_batch_progress() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    let leaf_one_data = encode_ipld(ipld!({ "value": 1 }));
    let leaf_one_cid = make_cid(&leaf_one_data);
    let leaf_two_data = encode_ipld(ipld!({ "value": 2 }));
    let leaf_two_cid = make_cid(&leaf_two_data);

    let mid_one_data = encode_ipld(ipld!({ "child": leaf_one_cid }));
    let mid_one_cid = make_cid(&mid_one_data);
    let mid_two_data = encode_ipld(ipld!({ "child": leaf_two_cid }));
    let mid_two_cid = make_cid(&mid_two_data);

    let root_data = encode_ipld(ipld!({ "children": [mid_one_cid, mid_two_cid] }));
    let root_cid = make_cid(&root_data);

    let selective_blocks = RapidHashMap::from_iter([
        (root_cid, root_data),
        (mid_one_cid, mid_one_data.clone()),
        (mid_two_cid, mid_two_data.clone()),
        (leaf_one_cid, leaf_one_data.clone()),
        (leaf_two_cid, leaf_two_data.clone()),
    ]);
    let transport = TestTransport::new(blockstore.clone(), selective_blocks);
    transport.set_root_only_replies();

    let (event_tx, mut event_rx) = mpsc::channel(1);
    let source_peer = PeerId::new("remote-peer".to_string());

    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            source_peer,
        ),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));

    let batches = transport.sync_batches();
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0], vec![root_cid]);
    assert_eq!(
        batches[1].iter().copied().collect::<RapidHashSet<_>>(),
        RapidHashSet::from_iter([mid_one_cid, mid_two_cid])
    );
    assert_eq!(
        batches[2].iter().copied().collect::<RapidHashSet<_>>(),
        RapidHashSet::from_iter([leaf_one_cid, leaf_two_cid])
    );
}

/// A linear DAG deeper than the old fixed 20-iteration cap must still fully
/// reconcile. Each selective-fetch iteration reveals one deeper layer, so a
/// 25-deep chain needs 24 selective iterations; the previous `0..20` cap
/// abandoned it unmerged (no `DagReady`) even though every iteration was
/// still making progress.
#[nuclei::test]
async fn poll_fetch_dag_completes_dag_deeper_than_legacy_iteration_cap() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    const DEPTH: usize = 25;

    // Build a linear chain nodes[0] (leaf) -> ... -> nodes[DEPTH-1] (root),
    // each node linking its single child by CID.
    let mut nodes: Vec<(Cid, Vec<u8>)> = Vec::with_capacity(DEPTH);
    let mut child: Option<Cid> = None;
    for i in 0..DEPTH {
        let data = match child {
            Some(c) => encode_ipld(ipld!({ "i": i as i64, "child": c })),
            None => encode_ipld(ipld!({ "i": i as i64 })),
        };
        let cid = make_cid(&data);
        child = Some(cid);
        nodes.push((cid, data));
    }
    let (root_cid, _) = nodes.last().unwrap().clone();

    // The root comes on its own; every ancestor is fetched one layer per
    // iteration.
    let selective_blocks: RapidHashMap<Cid, Vec<u8>> = nodes
        .iter()
        .map(|(cid, data)| (*cid, data.clone()))
        .collect();
    let transport = TestTransport::new(blockstore.clone(), selective_blocks);
    transport.set_root_only_replies();

    let (event_tx, mut event_rx) = mpsc::channel(1);
    let source_peer = PeerId::new("remote-peer".to_string());

    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            source_peer,
        ),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(
        matches!(
            event_rx.recv().await,
            Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
        ),
        "a DAG deeper than the legacy 20-iteration cap must fully reconcile and emit DagReady"
    );
    for (cid, _) in &nodes {
        assert!(matches!(blockstore.has(cid).await, Ok(true)));
    }
    // The rooted request, then one selective iteration per ancestor.
    assert_eq!(transport.sync_batches().len(), DEPTH);
}

fn single_child_dag() -> (Cid, Vec<u8>, Cid, Vec<u8>) {
    let child_data = encode_ipld(ipld!({ "value": 1 }));
    let child_cid = make_cid(&child_data);
    let root_data = encode_ipld(ipld!({ "child": child_cid }));
    let root_cid = make_cid(&root_data);
    (root_cid, root_data, child_cid, child_data)
}

/// A root whose history is a chain of `length` missing blocks.
fn long_history(length: usize) -> (Cid, Vec<u8>, EncodedBlocks) {
    let mut chain = Vec::with_capacity(length);
    let mut below = None;
    for step in 0..length {
        let data = match below {
            None => encode_ipld(ipld!({ "step": step as u64 })),
            Some(child) => encode_ipld(ipld!({ "step": step as u64, "child": child })),
        };
        let cid = make_cid(&data);
        chain.push((cid, data));
        below = Some(cid);
    }
    let root_data = encode_ipld(ipld!({ "child": below.unwrap() }));
    (make_cid(&root_data), root_data, chain)
}

/// A dead source peer must not fail the walk: the batch rotates to the
/// alternate provider and the fetch completes on the first attempt.
#[nuclei::test(start_paused = true)]
async fn poll_fetch_dag_rotates_to_alternate_provider_on_no_progress() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(root_cid, root_data), (child_cid, child_data)]),
    );
    transport.mark_provider_dead("dead-peer");

    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("dead-peer".to_string()),
        )
        .with_alternate_providers(vec![PeerId::new("alt-peer".to_string())]),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
    assert_eq!(transport.sync_batches(), vec![vec![root_cid]; 2]);
    assert_eq!(
        transport.sync_providers(),
        vec!["dead-peer".to_string(), "alt-peer".to_string()]
    );
}

/// Ten seconds in dispatch must leave the full response window for both requests.
#[test]
fn a_productive_fetch_keeps_its_absolute_quantum() {
    let start = Instant::now();
    let end = start + Duration::from_secs(12);
    for delay in [10, 15] {
        let mut failures = FetchFailures::default();
        let window = FetchWindow {
            depth: ClosureDepth::initial(),
            quantum_ends: Some(end),
            failures: Some(&mut failures),
        };
        let handoff = start + Duration::from_secs(delay);
        assert_eq!(window.deadline(handoff, Duration::from_secs(35)), end);
        assert_eq!(
            failures.window(Duration::MAX),
            end.saturating_duration_since(handoff)
        );
    }
}

#[nuclei::test(start_paused = true)]
async fn the_completion_watchdog_starts_at_handoff() {
    for rooted in [true, false] {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (root, data, child, bytes) = single_child_dag();
        blockstore.put(&root, &data).await.unwrap();
        let mut transport = TestTransport::new(
            blockstore.clone(),
            RapidHashMap::from_iter([(child, bytes)]),
        );
        transport.handoff_delay = Duration::from_secs(10);
        transport.set_drip_delay(Duration::from_secs(29));
        let transport = DynTransport::from_transport(transport);
        let peer = PeerId::new("slow-provider".into());
        let mut context = DagFetchContext::new(
            "doc".into(),
            "collection".into(),
            "creator".into(),
            peer.clone(),
        );
        let start = Instant::now();
        let window = FetchWindow {
            depth: ClosureDepth::initial(),
            quantum_ends: None,
            failures: None,
        };
        let outcome = if rooted {
            poll_fetch_rooted_provider(
                &root,
                &[child],
                &transport,
                blockstore.as_ref(),
                &peer,
                &mut context,
                window,
            )
            .await
        } else {
            poll_fetch_blocks(
                &root,
                &[child],
                &transport,
                blockstore.as_ref(),
                &peer,
                &mut context,
                window,
            )
            .await
        };
        assert_eq!(
            outcome,
            ProviderWindowOutcome::Complete,
            "rooted = {rooted}"
        );
        assert!(start.elapsed() >= Duration::from_secs(39));
    }
}

#[nuclei::test(start_paused = true)]
async fn slow_setup_failure_spends_the_stall_budget() {
    for rooted in [true, false] {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (root, data, child, _bytes) = single_child_dag();
        blockstore.put(&root, &data).await.unwrap();
        let mut transport = TestTransport::new(blockstore.clone(), RapidHashMap::new());
        transport.handoff_delay = Duration::from_secs(4);
        let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
        transport.set_failure_answer(completion.clone(), FetchFailureCause::Error, Duration::ZERO);
        let transport = DynTransport::from_transport(transport);
        let peer = PeerId::new("slow-provider".into());
        let mut context = DagFetchContext::new(
            "doc".into(),
            "collection".into(),
            "creator".into(),
            peer.clone(),
        )
        .with_block_sync_completions(completion);
        let start = Instant::now();
        let window = FetchWindow {
            depth: ClosureDepth::initial(),
            quantum_ends: None,
            failures: None,
        };
        let outcome = if rooted {
            poll_fetch_rooted_provider(
                &root,
                &[child],
                &transport,
                blockstore.as_ref(),
                &peer,
                &mut context,
                window,
            )
            .await
        } else {
            poll_fetch_blocks(
                &root,
                &[child],
                &transport,
                blockstore.as_ref(),
                &peer,
                &mut context,
                window,
            )
            .await
        };
        assert_eq!(
            outcome,
            ProviderWindowOutcome::Failed(FetchFailureCause::Error),
            "rooted = {rooted}"
        );
        assert_eq!(start.elapsed(), Duration::from_secs(4));
    }
}

/// A provider that keeps delivering for longer than the old fixed 35 s window
/// is still allowed the timeout the pinc endpoint was configured with.
#[nuclei::test(start_paused = true)]
async fn configured_block_sync_timeout_above_the_legacy_watchdog_holds() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();
    blockstore.put(&root_cid, &root_data).await.unwrap();
    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    transport.set_drip_delay(Duration::from_secs(36));
    let context = DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("remote-peer".to_string()),
    )
    .with_block_sync_timeout(Duration::from_secs(40));
    let started = crate::rt::time::Instant::now();
    let (event_tx, mut event_rx) = mpsc::channel(1);

    poll_fetch_dag(
        transport,
        blockstore.clone(),
        event_tx,
        root_cid,
        context,
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    assert!(started.elapsed() >= Duration::from_secs(36));
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
}

#[test]
fn free_refusals_fit_the_configured_completion_watchdog() {
    assert_eq!(free_refusals_for_window(Duration::from_secs(6)), 2);
    assert_eq!(
        free_refusals_for_window(Duration::from_secs(45)),
        MAX_FREE_REFUSALS
    );
}

/// A clock-dispatched attempt whose provider keeps delivering is released at
/// its quantum without counting as incomplete, whether the configured block
/// sync timeout is below or above that quantum.
#[nuclei::test(start_paused = true)]
async fn a_trickling_clock_fetch_is_preempted_without_exhaustion() {
    for timeout in [Duration::from_secs(30), Duration::from_secs(300)] {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (root_cid, root_data, chain) = long_history(200);
        blockstore.put(&root_cid, &root_data).await.unwrap();
        let transport = TestTransport::new(blockstore.clone(), RapidHashMap::from_iter(chain));
        transport.set_drip_delay(Duration::from_secs(10));
        let manager = crate::sync::manager::SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                block_sync_timeout: timeout,
                ..Default::default()
            },
        )
        .0;
        assert!(manager.insert_pending_dag_for_test(
            root_cid,
            crate::sync::manager::PendingDag {
                doc_id: "doc".to_string(),
                collection_id: "collection".to_string(),
                head_priority: None,
                creator: "creator".to_string(),
                omitted_links: false,
                missing: RapidHashSet::new(),
                source_peer: Some("remote-peer".to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                is_recovery_registered: false,
                inserted_at: web_time::Instant::now(),
                attempts: 0,
                fetch_failures: 0,
                last_fetch_error: None,
                next_retry_at: Instant::now(),
                key_arrival_pending: false,
                dispatches: 0,
                incomplete_attempts: 0,
                merge_continuation: false,
                storage_blocker: None,
                origin: crate::sync::manager::pending::PendingOrigin::Push,
                estimates: Default::default(),
            },
        ));
        let context = DagFetchContext::new(
            "doc".to_string(),
            "collection".to_string(),
            "creator".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_block_sync_timeout(timeout)
        .with_pending_lease(manager.pending_dag_lease(root_cid));
        let (event_tx, mut event_rx) = mpsc::channel(1);
        let diagnostics = diagnostics();
        let started = crate::rt::time::Instant::now();

        let outcome = poll_fetch_dag(
            transport,
            blockstore,
            event_tx,
            root_cid,
            context,
            DagFetchLimiter::new(2),
            diagnostics.clone(),
        )
        .await;

        assert_eq!(outcome, (FetchTaskEnd::Preempted, AttemptSample::Preempted));
        assert_eq!(started.elapsed(), CLOCK_ATTEMPT_QUANTUM);
        assert!(event_rx.recv().await.is_none());
        assert_eq!(diagnostics.snapshot().pending_dag_fetch_exhausted, 0);
    }
}

/// Before the first block arrives there is no productive work to preempt, so
/// a reply inside the configured timeout is allowed to outlast the quantum.
#[nuclei::test(start_paused = true)]
async fn a_waiting_clock_fetch_uses_the_configured_timeout() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, chain) = long_history(1);
    let child_cid = chain[0].0;
    blockstore.put(&root_cid, &root_data).await.unwrap();
    let transport = TestTransport::new(blockstore.clone(), RapidHashMap::from_iter(chain));
    transport.set_drip_delay(Duration::from_secs(70));
    let manager = crate::sync::manager::SyncManager::new(
        blockstore.clone(),
        Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
        crate::sync::manager::SyncConfig {
            block_sync_timeout: Duration::from_secs(300),
            ..Default::default()
        },
    )
    .0;
    assert!(manager.insert_pending_dag_for_test(
        root_cid,
        crate::sync::manager::PendingDag {
            doc_id: "doc".to_string(),
            collection_id: "collection".to_string(),
            head_priority: None,
            creator: "creator".to_string(),
            omitted_links: false,
            missing: RapidHashSet::new(),
            source_peer: Some("remote-peer".to_string()),
            alternate_providers: Vec::new(),
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
            is_recovery_registered: false,
            inserted_at: web_time::Instant::now(),
            attempts: 0,
            fetch_failures: 0,
            last_fetch_error: None,
            next_retry_at: Instant::now(),
            key_arrival_pending: false,
            dispatches: 0,
            incomplete_attempts: 0,
            merge_continuation: false,
            storage_blocker: None,
            origin: crate::sync::manager::pending::PendingOrigin::Push,
            estimates: Default::default(),
        },
    ));
    let context = DagFetchContext::new(
        "doc".to_string(),
        "collection".to_string(),
        "creator".to_string(),
        PeerId::new("remote-peer".to_string()),
    )
    .with_block_sync_timeout(Duration::from_secs(300))
    .with_pending_lease(manager.pending_dag_lease(root_cid));
    let (event_tx, mut event_rx) = mpsc::channel(1);
    let started = crate::rt::time::Instant::now();

    let outcome = poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx.clone(),
        root_cid,
        context.clone(),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    // The first reply outlasted the quantum. Its block survives the yield,
    // so the next dispatch can finish the walk without another transfer.
    assert_eq!(outcome, (FetchTaskEnd::Preempted, AttemptSample::Preempted));
    assert!(started.elapsed() >= Duration::from_secs(70));
    assert!(blockstore.has(&child_cid).await.unwrap());
    let resumed = crate::rt::time::Instant::now();
    let outcome = poll_fetch_dag(
        transport,
        blockstore,
        event_tx,
        root_cid,
        context,
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    let event = event_rx.recv().await;
    assert!(
        matches!(&event, Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if *ready_cid == root_cid),
        "{outcome:?} after {:?}: {event:?}",
        started.elapsed()
    );
    assert!(resumed.elapsed() < Duration::from_secs(70));
}

/// An attempt that stalls (no blocks served) must be retried after
/// backoff and succeed once the provider starts serving.
#[nuclei::test(start_paused = true)]
async fn poll_fetch_dag_retries_incomplete_fetch_and_succeeds() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(root_cid, root_data), (child_cid, child_data)]),
    );
    transport.set_skip_serving_syncs(1);

    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        ),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
    // The first rooted request goes unanswered; the retry asks for the root
    // again and its closure completes the DAG.
    assert_eq!(transport.sync_batches(), vec![vec![root_cid]; 2]);
}

/// When every attempt stalls against every provider the fetcher stops
/// after MAX_FETCH_ATTEMPTS without emitting DagReady (terminal failure).
#[nuclei::test(start_paused = true)]
async fn poll_fetch_dag_exhausted_retries_do_not_emit_dag_ready() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(root_cid, root_data), (child_cid, child_data)]),
    );
    transport.mark_provider_dead("dead-peer");

    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("dead-peer".to_string()),
        ),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(
        event_rx.recv().await.is_none(),
        "terminal failure must not emit DagReady"
    );
    assert!(matches!(blockstore.has(&child_cid).await, Ok(false)));
    // Each attempt asks the silent publisher for the root.
    assert_eq!(
        transport.sync_batches(),
        vec![vec![root_cid]; MAX_FETCH_ATTEMPTS as usize]
    );
}

/// Set up a fetch whose publisher and alternate both serve nothing: the
/// publisher stays connected while it stays silent, and `alt-peer` simply
/// does not hold this DAG.
async fn silent_publisher_fetch(
    blockstore: &Arc<DefraBlockstore>,
) -> (TestTransport, Cid, DagFetchContext) {
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();
    blockstore.put(&root_cid, &root_data).await.unwrap();
    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    transport.mark_provider_dead("dead-peer");
    transport.mark_provider_dead("alt-peer");
    let context = DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("dead-peer".to_string()),
    )
    .with_alternate_providers(vec![PeerId::new("alt-peer".to_string())])
    .with_rooted_provider_discovery();
    (transport, root_cid, context)
}

/// The transport retires its own connections, so an exhausted fetch against
/// a publisher that serves nothing leaves the connection up.
#[nuclei::test(start_paused = true)]
async fn an_exhausted_fetch_keeps_the_silent_publisher_connected() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (transport, root_cid, context) = silent_publisher_fetch(&blockstore).await;

    let (event_tx, _event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        context,
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(
        transport.disconnected_peers().is_empty(),
        "the fetcher must not hang up on a silent publisher"
    );
}

/// A success-acked durable root can outlive its provider's live connection.
/// That interval belongs to the existing per-root retry clock: it must not
/// burn the inner fetch budget or be reported as terminal exhaustion. Once
/// the same qualified provider reconnects, a later clock dispatch completes.
#[nuclei::test(start_paused = true)]
async fn disconnected_provider_defers_until_reconnect_without_exhaustion() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();
    blockstore.put(&root_cid, &root_data).await.unwrap();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    transport.set_connected_peers(Vec::new());
    let diagnostics = diagnostics();
    let context = DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("remote-peer".to_string()),
    );

    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        context.clone(),
        DagFetchLimiter::new(2),
        diagnostics.clone(),
    )
    .await;

    assert!(event_rx.recv().await.is_none());
    assert!(transport.sync_batches().is_empty());
    let deferred = diagnostics.snapshot();
    assert_eq!(deferred.pending_dag_fetch_deferred_unavailable, 1);
    assert_eq!(deferred.pending_dag_fetch_exhausted, 0);

    transport.set_connected_peers(vec![PeerId::new("remote-peer".to_string())]);
    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        context,
        DagFetchLimiter::new(2),
        diagnostics.clone(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
    let completed = diagnostics.snapshot();
    assert_eq!(completed.pending_dag_fetch_deferred_unavailable, 1);
    assert_eq!(completed.pending_dag_fetch_exhausted, 0);
}

/// Every issued block-sync query must be reaped via `cancel_sync` at the
/// end of its poll window: a stalled provider's transport-side work must
/// not outlive rotation, the limiter permit, or terminal failure.
#[nuclei::test(start_paused = true)]
async fn poll_fetch_dag_cancels_every_issued_query() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, _, child_cid, child_data) = single_child_dag();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    transport.mark_provider_dead("dead-peer");

    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("dead-peer".to_string()),
        ),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(event_rx.recv().await.is_none());
    let issued: Vec<u64> = (1..=transport.sync_batches().len() as u64).collect();
    assert_eq!(
        transport.cancelled_queries(),
        issued,
        "every stalled query must be cancelled, in issue order"
    );
}

/// The per-attempt stall budget must cap stalled-batch work: once every
/// provider has burned a full window, remaining batches in the attempt
/// fail fast without issuing transport queries, so dead-provider attempt
/// time does not scale with the width of the missing frontier.
#[nuclei::test(start_paused = true)]
async fn poll_fetch_dag_stall_budget_caps_stalled_batches_per_attempt() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));

    let width = SELECTIVE_FETCH_BATCH_SIZE + 1;
    let mut children = Vec::with_capacity(width);
    for i in 0..width {
        let data = encode_ipld(ipld!({ "value": i as i64 }));
        children.push(make_cid(&data));
    }
    let root_data = encode_ipld(Ipld::List(
        children.iter().map(|cid| Ipld::Link(*cid)).collect(),
    ));
    let root_cid = make_cid(&root_data);
    blockstore.put(&root_cid, &root_data).await.unwrap();

    let transport = TestTransport::new(blockstore.clone(), RapidHashMap::new());
    transport.mark_provider_dead("dead-peer");

    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("dead-peer".to_string()),
        ),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(event_rx.recv().await.is_none());
    // Two batches per attempt are missing, but the single provider's stall
    // budget is spent on the first, so the second issues no query: one
    // stalled (and cancelled) query per attempt, not two.
    let batches = transport.sync_batches();
    assert_eq!(batches.len(), MAX_FETCH_ATTEMPTS as usize);
    for batch in &batches {
        assert_eq!(batch.len(), SELECTIVE_FETCH_BATCH_SIZE);
    }
    assert_eq!(
        transport.cancelled_queries(),
        (1..=MAX_FETCH_ATTEMPTS as u64).collect::<Vec<_>>()
    );
}

/// A `connected_peers()` failure must degrade to an empty alternates list
/// (source-peer-only rotation), not abort the fetch: composed exactly as
/// the event-handler call sites do, the fetch still completes from the
/// source peer.
#[nuclei::test(start_paused = true)]
async fn poll_fetch_dag_completes_from_source_when_peer_listing_fails() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(root_cid, root_data), (child_cid, child_data)]),
    );
    transport.set_fail_connected_peers();

    let alternate_providers =
        connected_alternate_providers(&DynTransport::from_transport(transport.clone()), &root_cid)
            .await;
    assert!(
        alternate_providers.is_empty(),
        "transport failure must degrade to no alternates"
    );

    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_alternate_providers(alternate_providers),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
    assert_eq!(transport.sync_providers(), vec!["remote-peer".to_string()]);
}

/// The limiter permit must be released during retry backoff: a second
/// waiter acquires the single permit while the first fetch is sleeping
/// between attempts, not after all of its retries complete.
#[nuclei::test(start_paused = true)]
async fn poll_fetch_dag_releases_limiter_permit_during_backoff() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, _, child_cid, child_data) = single_child_dag();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    transport.mark_provider_dead("dead-peer");

    let limiter = DagFetchLimiter::new(1);
    let (event_tx, mut event_rx) = mpsc::channel(1);
    let fetch = crate::rt::spawn(poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("dead-peer".to_string()),
        ),
        limiter.clone(),
        diagnostics(),
    ));

    // Let attempt 1 start (and therefore hold the only permit) before
    // competing for it.
    while transport.sync_batches().is_empty() {
        crate::rt::time::sleep(Duration::from_millis(10)).await;
    }

    // Resolves as soon as attempt 1's permit drops (start of backoff);
    // if the permit spanned all attempts this would only resolve after
    // the fetch task finished.
    let permits = limiter
        .acquire(&PeerId::new("other-peer".to_string()), None)
        .await
        .expect("limiter must grant a permit while the fetch is backing off");
    assert!(
        !fetch.is_finished(),
        "fetch must still be mid-retry while another waiter holds the permit"
    );
    assert_eq!(transport.sync_batches().len(), 1);

    drop(permits);
    fetch.join().await.unwrap();

    assert!(event_rx.recv().await.is_none());
    assert_eq!(transport.sync_batches().len(), MAX_FETCH_ATTEMPTS as usize);
}

/// B0 rust-0 16:25:10.256-10.294: `Bitswap fetch complete success=true` is
/// processed 4 ms before the three `Stored Bitswap block` puts land, the poll
/// owner reports `Timeout fetching selective block batch` after a 13 ms window,
/// and the DAG then completes through the manager path 25 ms later. A Success
/// completion means every block has already been handed to this node; it must
/// not be read as a stall.
#[nuclei::test(start_paused = true)]
async fn exact_selective_success_completion_waits_for_blocks_still_landing() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();
    // The walk asks for a child only once it holds the root.
    blockstore.put(&root_cid, &root_data).await.unwrap();
    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    transport.set_early_success_completion(completion.clone());
    let mut context = DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("remote-peer".to_string()),
    )
    .with_block_sync_completions(completion);
    let started = crate::rt::time::Instant::now();

    let outcome = poll_fetch_blocks(
        &root_cid,
        &[child_cid],
        &DynTransport::from_transport(transport.clone()),
        blockstore.as_ref(),
        &PeerId::new("remote-peer".to_string()),
        &mut context,
        FetchWindow {
            depth: ClosureDepth::initial(),
            quantum_ends: None,
            failures: None,
        },
    )
    .await;

    assert_eq!(
        outcome,
        ProviderWindowOutcome::Complete,
        "a successful completion whose blocks are still being stored is not a stall"
    );
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
    assert!(
        crate::rt::time::Instant::now().duration_since(started) < Duration::from_secs(1),
        "the landing blocks are local; waiting for them must not cost a fetch window"
    );
}

/// The same ordering, one level up: the spurious stall costs the whole
/// dispatch a 2 s in-task backoff (`retry_backoff(2)`) while it holds one of
/// the four fetch slots, and the root is usually resolved by the manager path
/// before the retry even runs. At B0 saturation that sleep was ~70% of all
/// fetch-slot time.
#[nuclei::test(start_paused = true)]
async fn success_completion_racing_block_storage_does_not_burn_a_retry_backoff() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, root_data, child_cid, child_data) = single_child_dag();
    blockstore.put(&root_cid, &root_data).await.unwrap();
    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    transport.set_early_success_completion(completion.clone());
    let (event_tx, mut event_rx) = mpsc::channel(1);
    let started = crate::rt::time::Instant::now();

    poll_fetch_dag(
        transport.clone(),
        blockstore.clone(),
        event_tx,
        root_cid,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_block_sync_completions(completion),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready_cid, .. }) if ready_cid == root_cid
    ));
    let elapsed = crate::rt::time::Instant::now().duration_since(started);
    assert!(
        elapsed < Duration::from_secs(1),
        "fetch slot held {elapsed:?}: the first attempt slept through retry_backoff(2) \
         for blocks that had already been delivered"
    );
}

/// The same race, but the completion arrives in the watchdog's final moments:
/// its blocks then land after `BLOCK_SYNC_COMPLETION_WATCHDOG` would have
/// expired. The grace has to outlive the watchdog, or a Success arriving late
/// in the window gets no grace at all and burns the retry backoff anyway.
#[nuclei::test(start_paused = true)]
async fn late_success_completion_keeps_the_full_landing_grace() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (root_cid, _, child_cid, child_data) = single_child_dag();
    // The transport serves nothing: this test drives the completion and the
    // block landing itself, on the production ordering.
    let transport = TestTransport::new(blockstore.clone(), RapidHashMap::new());
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    let mut context = DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("remote-peer".to_string()),
    )
    .with_block_sync_completions(completion.clone());

    let landing_store = blockstore.clone();
    crate::rt::spawn(async move {
        crate::rt::time::sleep(BLOCK_SYNC_COMPLETION_WATCHDOG - Duration::from_millis(150)).await;
        // First (and only) sync_blocks call of this poll window.
        completion.complete(QueryId(1), true);
        crate::rt::time::sleep(SUCCESS_LANDING_GRACE / 2).await;
        landing_store.put(&child_cid, &child_data).await.unwrap();
    })
    .detach();

    let outcome = poll_fetch_blocks(
        &root_cid,
        &[child_cid],
        &DynTransport::from_transport(transport.clone()),
        blockstore.as_ref(),
        &PeerId::new("remote-peer".to_string()),
        &mut context,
        FetchWindow {
            depth: ClosureDepth::initial(),
            quantum_ends: None,
            failures: None,
        },
    )
    .await;

    assert_eq!(
        outcome,
        ProviderWindowOutcome::Complete,
        "a Success in the watchdog's last moments must still wait out the landing grace"
    );
    assert!(matches!(blockstore.has(&child_cid).await, Ok(true)));
}

#[nuclei::test]
async fn local_complete_fetch_releases_peer_permit_before_waiting_to_send() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let root_data = encode_ipld(ipld!({ "value": 1 }));
    let root_cid = make_cid(&root_data);
    blockstore.put(&root_cid, &root_data).await.unwrap();
    let transport = TestTransport::new(blockstore.clone(), RapidHashMap::new());
    let (event_tx, mut event_rx) = mpsc::channel(1);
    event_tx
        .try_send(SyncEvent::SyncError {
            cid: root_cid,
            error: "occupy the channel".to_string(),
        })
        .unwrap();
    let peer = PeerId::new("remote-peer".to_string());
    let limiter = DagFetchLimiter::new(1);
    let reserved = limiter.try_reserve_peer(peer.as_str()).unwrap();
    let context = DagFetchContext::new(
        "doc".to_string(),
        "collection".to_string(),
        "creator".to_string(),
        peer.clone(),
    )
    .with_peer_permit(crate::sync::DagFetchPeerPermit::new(reserved));

    let fetch = crate::rt::spawn(poll_fetch_dag(
        transport,
        blockstore,
        event_tx,
        root_cid,
        context,
        limiter.clone(),
        diagnostics(),
    ));
    let another = crate::rt::time::timeout(Duration::from_secs(5), limiter.acquire(&peer, None))
        .await
        .expect("a locally complete fetch must return its peer permit before the channel drains")
        .expect("limiter remains open");
    drop(another);
    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::SyncError { .. })
    ));
    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid: ready, .. }) if ready == root_cid
    ));
    fetch.join().await.unwrap();
}

/// A blockstore that pauses a fixed number of reads of one child.
struct DelayedChildRead {
    inner: Arc<DefraBlockstore>,
    child: Cid,
    pauses: AtomicUsize,
    entered: Arc<regolith::sync::Notify>,
    release: Arc<regolith::sync::Notify>,
}

#[async_trait]
impl Blockstore for DelayedChildRead {
    async fn get(&self, cid: &Cid) -> blockstore::Result<Option<bytes::Bytes>> {
        if *cid == self.child
            && self
                .pauses
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
        {
            self.entered.notify_one();
            self.release.notified().await;
        }
        self.inner.get(cid).await
    }

    async fn put(&self, cid: &Cid, data: &[u8]) -> blockstore::Result<()> {
        self.inner.put(cid, data).await
    }

    async fn put_many(&self, blocks: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
        self.inner.put_many(blocks).await
    }

    async fn has(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.has(cid).await
    }

    async fn delete(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.delete(cid).await
    }

    async fn get_size(&self, cid: &Cid) -> blockstore::Result<Option<usize>> {
        self.inner.get_size(cid).await
    }

    async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.all_cids().await
    }

    fn hash_on_read(&self, enabled: bool) {
        self.inner.hash_on_read(enabled)
    }

    async fn is_merged(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.is_merged(cid).await
    }

    async fn mark_as_merged(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.mark_as_merged(cid).await
    }

    async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.get_unmerged().await
    }
}

#[nuclei::test]
async fn a_local_walk_releases_the_peer_reservation_while_it_reads() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let missing_data = encode_ipld(ipld!({ "value": 1 }));
    let missing_cid = make_cid(&missing_data);
    let child_data = encode_ipld(ipld!({ "missing": missing_cid }));
    let child_cid = make_cid(&child_data);
    blockstore.put(&child_cid, &child_data).await.unwrap();
    let root_data = encode_ipld(ipld!({ "child": child_cid }));
    let root_cid = make_cid(&root_data);
    blockstore.put(&root_cid, &root_data).await.unwrap();

    let entered = Arc::new(regolith::sync::Notify::new());
    let release = Arc::new(regolith::sync::Notify::new());
    let walking = Arc::new(DelayedChildRead {
        inner: Arc::clone(&blockstore),
        child: child_cid,
        pauses: AtomicUsize::new(2),
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
    });
    let transport = TestTransport::new(
        blockstore,
        RapidHashMap::from_iter([(missing_cid, missing_data)]),
    );
    let (event_tx, mut event_rx) = mpsc::channel(1);
    let peer = PeerId::new("remote-peer".to_string());
    let limiter = DagFetchLimiter::new(2);
    let reserved = limiter.try_reserve_peer(peer.as_str()).unwrap();
    let context = DagFetchContext::new(
        "doc".to_string(),
        "collection".to_string(),
        "creator".to_string(),
        peer.clone(),
    )
    .with_peer_permit(crate::sync::DagFetchPeerPermit::new(reserved));
    let fetch = crate::rt::spawn(poll_fetch_dag(
        transport.clone(),
        walking,
        event_tx,
        root_cid,
        context,
        limiter.clone(),
        diagnostics(),
    ));

    crate::rt::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("the local walk must reach the delayed child");
    let another = limiter
        .try_reserve_peer(peer.as_str())
        .expect("the local walk must not keep the peer reservation");
    assert!(limiter.has_global_permit());
    assert!(transport.sync_batches().is_empty());
    drop(another);
    release.notify_one();

    crate::rt::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("the verification walk must reach the child");
    assert_eq!(transport.sync_batches(), vec![vec![missing_cid]]);
    release.notify_one();

    assert!(matches!(
        crate::rt::time::timeout(Duration::from_secs(5), event_rx.recv())
            .await
            .expect("the local walk must finish"),
        Some(SyncEvent::DagReady { root_cid: ready, .. }) if ready == root_cid
    ));
    fetch.join().await.unwrap();
}

#[nuclei::test(start_paused = true)]
async fn a_clock_owned_fetch_defers_instead_of_waiting_for_a_peer_permit() {
    clock_owned_fetch_with_busy_permit(true).await;
}

#[nuclei::test(start_paused = true)]
async fn a_clock_owned_fetch_waits_for_global_capacity_when_its_peer_is_free() {
    clock_owned_fetch_with_busy_permit(false).await;
}

async fn clock_owned_fetch_with_busy_permit(peer_busy: bool) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let child_data = encode_ipld(ipld!({ "child": 1 }));
    let child_cid = make_cid(&child_data);
    let root_data = encode_ipld(ipld!({ "child": child_cid }));
    let root_cid = make_cid(&root_data);
    blockstore.put(&root_cid, &root_data).await.unwrap();

    let transport = TestTransport::new(
        blockstore.clone(),
        RapidHashMap::from_iter([(child_cid, child_data)]),
    );
    let (event_tx, mut event_rx) = mpsc::channel(1);
    let peer = PeerId::new("remote-peer".to_string());
    let limiter = DagFetchLimiter::new(1);
    let peer_permit = peer_busy.then(|| {
        limiter
            .try_reserve_peer(peer.as_str())
            .expect("the peer's only permit starts free")
    });
    let global_permit = if peer_busy {
        None
    } else {
        let other_peer = PeerId::new("other-peer".to_string());
        Some(limiter.acquire(&other_peer, None).await.unwrap())
    };
    let manager = crate::sync::manager::SyncManager::new(
        Arc::clone(&blockstore),
        Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
        crate::sync::manager::SyncConfig::default(),
    )
    .0;
    assert!(manager.insert_pending_dag_for_test(
        root_cid,
        crate::sync::manager::PendingDag {
            doc_id: "doc".to_string(),
            collection_id: "collection".to_string(),
            head_priority: None,
            creator: "creator".to_string(),
            omitted_links: false,
            missing: RapidHashSet::from_iter([child_cid]),
            source_peer: Some(peer.to_string()),
            alternate_providers: Vec::new(),
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
            is_recovery_registered: false,
            inserted_at: web_time::Instant::now(),
            attempts: 0,
            fetch_failures: 0,
            last_fetch_error: None,
            next_retry_at: Instant::now(),
            key_arrival_pending: false,
            dispatches: 0,
            incomplete_attempts: 0,
            merge_continuation: false,
            storage_blocker: None,
            origin: crate::sync::manager::pending::PendingOrigin::Push,
            estimates: Default::default(),
        },
    ));
    let context = DagFetchContext::new(
        "doc".to_string(),
        "collection".to_string(),
        "creator".to_string(),
        peer,
    )
    .with_pending_lease(manager.pending_dag_lease(root_cid));
    let diagnostics = diagnostics();

    let mut fetch = std::pin::pin!(poll_fetch_dag(
        transport.clone(),
        blockstore,
        event_tx,
        root_cid,
        context,
        limiter,
        diagnostics.clone(),
    ));
    if let Some(global_permit) = global_permit {
        assert!(
            crate::rt::time::timeout(Duration::from_millis(10), fetch.as_mut())
                .await
                .is_err()
        );
        assert!(transport.sync_batches().is_empty());
        drop(global_permit);
        crate::rt::time::timeout(Duration::from_secs(5), fetch)
            .await
            .expect("a fetch must resume once global capacity is available");
        assert!(matches!(
            event_rx.recv().await,
            Some(SyncEvent::DagReady { root_cid: ready, .. }) if ready == root_cid
        ));
        assert_eq!(
            diagnostics.snapshot().pending_dag_fetch_deferred_contention,
            0
        );
    } else {
        let outcome = crate::rt::time::timeout(Duration::from_secs(1), fetch)
            .await
            .expect("a busy peer must not hold the pending-DAG slot");
        assert_eq!(outcome, (FetchTaskEnd::Contended, AttemptSample::Skipped));
        assert!(event_rx.recv().await.is_none());
        assert!(transport.sync_batches().is_empty());
        assert_eq!(
            diagnostics.snapshot().pending_dag_fetch_deferred_contention,
            1
        );
    }
    drop(peer_permit);
}
