//! Block-sync block and completion event handling.

use cid::Cid;

use blockstore::Blockstore;

use super::super::SyncCoordinator;
use crate::error::Result;
use crate::transport::P2PTransport;

impl<B: Blockstore + 'static, T: P2PTransport> SyncCoordinator<B, T> {
    pub(crate) async fn handle_car_size_limit(
        &self,
        query_id: crate::QueryId,
        cid: Cid,
    ) -> Result<()> {
        if self
            .manager
            .block_sync_completion_tracker()
            .size_limit(query_id, cid)
        {
            return Ok(());
        }
        if let Some(root_cid) = self.manager.take_query_root(query_id) {
            self.manager
                .block_sync_completion_tracker()
                .cancel(query_id);
            self.manager.record_pending_dag_fetch_failure(
                &root_cid,
                &format!("provider cannot serve oversized CAR block {cid}"),
            );
            self.retry_pending_root_after_block_sync(query_id, root_cid)
                .await?;
        }
        Ok(())
    }

    async fn retry_pending_root_after_block_sync(
        &self,
        query_id: crate::QueryId,
        root_cid: Cid,
    ) -> Result<()> {
        match self.manager.retry_pending_dag(&root_cid).await {
            Ok(true) => {
                tracing::debug!(
                    query_id = query_id.0,
                    root_cid = %root_cid,
                    "Pending DAG completed after block-sync activity"
                );
            }
            Ok(false) => {
                let missing = self.manager.pending_dag_missing(&root_cid);
                if !missing.is_empty() {
                    // Partial progress updates the root's missing frontier,
                    // but only the #1123 clock may claim the next fetch. This
                    // avoids a completion callback becoming a second redrive
                    // loop under a stream of partial CAR responses.
                    tracing::debug!(
                        query_id = query_id.0,
                        root_cid = %root_cid,
                        missing_count = missing.len(),
                        "Pending DAG remains incomplete; receiver clock owns re-dispatch"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(
                    query_id = query_id.0,
                    root_cid = %root_cid,
                    error = %e,
                    "Failed to retry pending DAG"
                );
            }
        }
        Ok(())
    }

    pub(super) async fn handle_block_sync_block_received(
        &self,
        query_id: crate::QueryId,
        cid: Cid,
        data: Vec<u8>,
    ) -> Result<()> {
        if self.block_is_local_collection(&data) {
            tracing::debug!(cid = %cid, "Rejecting local-only collection block from block sync");
            return Ok(());
        }
        if self
            .manager
            .query_root(query_id)
            .and_then(|root| self.manager.pending_dag_snapshot(&root))
            .is_some_and(|pending| self.collection_is_local(&pending.collection_id))
        {
            tracing::debug!(cid = %cid, "Rejecting block sync for local-only collection");
            return Ok(());
        }
        tracing::info!(
            query_id = query_id.0,
            cid = %cid,
            data_len = data.len(),
            "Storing block-sync block in blockstore"
        );

        match self.manager.store_sync_block(&cid, &data).await {
            Ok(true) => {
                tracing::debug!(
                    query_id = query_id.0,
                    cid = %cid,
                    "Block-sync block stored successfully"
                );
            }
            Ok(false) => {
                tracing::debug!(
                    query_id = query_id.0,
                    cid = %cid,
                    "Block-sync block was already in blockstore"
                );
            }
            Err(e) => {
                tracing::error!(
                    query_id = query_id.0,
                    cid = %cid,
                    error = %e,
                "Failed to store block-sync block"
                );
                return Err(e);
            }
        }

        let completed_roots = self.manager.retry_pending_dags_waiting_on(&cid).await?;
        if !completed_roots.is_empty() {
            tracing::debug!(
                query_id = query_id.0,
                received_cid = %cid,
                completed_count = completed_roots.len(),
                completed_roots = ?completed_roots,
                "Block-sync block completed pending DAGs waiting on this CID"
            );
        }
        Ok(())
    }

    pub(crate) async fn handle_block_sync_complete(
        &self,
        query_id: crate::QueryId,
        outcome: std::result::Result<(), crate::transport::FetchFailureCause>,
        error: Option<String>,
    ) -> Result<()> {
        let success = outcome.is_ok();
        if self.manager.block_sync_completion_tracker().complete_with(
            query_id,
            outcome.map_or_else(crate::sync::manager::FetchCompletion::Failure, |()| {
                crate::sync::manager::FetchCompletion::Success
            }),
        ) {
            return Ok(());
        }
        let Some(root_cid) = self.manager.take_query_root(query_id) else {
            tracing::debug!(
                query_id = query_id.0,
                "Block-sync fetch completed before its owner registered; completion latched"
            );
            return Ok(());
        };
        // `complete` latches when no poll waiter exists. This query belongs to
        // the manager-owned path instead, so consume that temporary latch now
        // that its root registration is visible.
        self.manager
            .block_sync_completion_tracker()
            .cancel(query_id);

        if success {
            tracing::debug!(
                query_id = query_id.0,
                root_cid = %root_cid,
                "Block-sync fetch completed"
            );
            self.manager.clear_pending_dag_fetch_failures(&root_cid);
        } else if let Some(ref err) = error {
            if let Some(snapshot) = self
                .manager
                .record_pending_dag_fetch_failure(&root_cid, err)
            {
                let sampled_warn =
                    snapshot.fetch_failures == 1 || snapshot.fetch_failures.is_power_of_two();
                if sampled_warn {
                    tracing::warn!(
                        query_id = query_id.0,
                        root_cid = %root_cid,
                        doc_id = %snapshot.doc_id,
                        collection_id = %snapshot.collection_id,
                        source_peer = ?snapshot.source_peer,
                        missing_count = snapshot.missing_count,
                        fetch_failures = snapshot.fetch_failures,
                        error = %err,
                        "Block-sync fetch failed after exhausting providers; pending DAG remains unresolved"
                    );
                } else {
                    tracing::debug!(
                        query_id = query_id.0,
                        root_cid = %root_cid,
                        doc_id = %snapshot.doc_id,
                        collection_id = %snapshot.collection_id,
                        source_peer = ?snapshot.source_peer,
                        missing_count = snapshot.missing_count,
                        fetch_failures = snapshot.fetch_failures,
                        error = %err,
                        "Block-sync fetch failed after exhausting providers; pending DAG remains unresolved"
                    );
                }
            } else {
                tracing::debug!(
                    query_id = query_id.0,
                    root_cid = %root_cid,
                    error = %err,
                "Block-sync fetch failed after exhausting providers for unknown pending DAG"
                );
            }
        }

        self.retry_pending_root_after_block_sync(query_id, root_cid)
            .await?;
        Ok(())
    }

    /// Release a query every provider shed as busy, without recording a
    /// provider failure.
    pub(crate) async fn handle_block_sync_provider_busy(
        &self,
        query_id: crate::QueryId,
    ) -> Result<()> {
        if !self
            .manager
            .block_sync_completion_tracker()
            .provider_busy(query_id)
            && self.release_to_pending_clock(query_id, "every provider answered busy")
        {
            self.manager
                .diagnostics
                .record_pending_dag_fetch_deferred_busy();
        }
        Ok(())
    }

    /// Release a query whose useful CAR response coalesced behind an existing
    /// local storage owner. This is neither transport success nor provider
    /// failure: poll-owned queries observe the explicit deferred completion,
    /// while the legacy manager-owned path returns its durable root to the
    /// authoritative pending-DAG clock.
    pub(crate) async fn handle_block_sync_deferred(&self, query_id: crate::QueryId) -> Result<()> {
        if !self.manager.block_sync_completion_tracker().defer(query_id) {
            self.release_to_pending_clock(query_id, "ingest coalesced behind a storage owner");
        }
        Ok(())
    }

    /// Returns whether a manager-owned root went back to the pending-DAG clock.
    fn release_to_pending_clock(&self, query_id: crate::QueryId, reason: &'static str) -> bool {
        let Some(root_cid) = self.manager.take_query_root(query_id) else {
            tracing::debug!(
                query_id = query_id.0,
                reason,
                "Block-sync query released before its owner registered; completion latched"
            );
            return false;
        };
        self.manager
            .block_sync_completion_tracker()
            .cancel(query_id);
        // The dispatch claim already set the retry deadline. Neither reason is
        // new provider availability: keep that backoff rather than
        // immediately fetching the same DAG again.
        tracing::debug!(
            query_id = query_id.0,
            root_cid = %root_cid,
            reason,
            "Deferring block-sync query to pending-DAG clock"
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use blockstore::DefraBlockstore;
    use bytes::Bytes;
    use defra_core::{
        Block, CollectionDefinitionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink,
        LwwDeltaPayload,
    };
    use kovan_queue::seg_queue::SegQueue;
    use std::sync::Arc;
    use std::time::Duration;
    use storage::RegolithStore;

    use crate::error::Result as P2PResult;
    use crate::message::{
        BranchableSyncReply, BranchableSyncRequest, DocSyncReply, DocSyncRequest, PushLogBroadcast,
        PushLogReply, PushLogRequest, PushSEArtifactsRequest,
    };
    use crate::sync::{SyncConfig, SyncCoordinator, SyncEvent};
    use crate::topics::DefraTopic;
    use crate::transport::{MessageId, P2PTransport, PeerAddr, PeerId};
    use crate::{QueryId, ReplicatorInfo};

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct SyncCall {
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
    }

    #[derive(Clone)]
    struct TestTransport {
        peer_id: PeerId,
        pubkey: Vec<u8>,
        sync_calls: Arc<SegQueue<SyncCall>>,
    }

    impl TestTransport {
        fn new() -> Self {
            Self {
                peer_id: PeerId::new("local-peer".to_string()),
                pubkey: vec![1, 2, 3],
                sync_calls: Arc::new(SegQueue::new()),
            }
        }

        fn sync_calls(&self) -> Vec<SyncCall> {
            std::iter::from_fn(|| self.sync_calls.pop()).collect()
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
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

        async fn disconnect(&self, _peer_id: &PeerId) -> P2PResult<()> {
            Ok(())
        }

        async fn listen(&self, _addr: PeerAddr) -> P2PResult<()> {
            Ok(())
        }

        async fn connected_peers(&self) -> P2PResult<Vec<PeerId>> {
            Ok(Vec::new())
        }

        async fn listen_addresses(&self) -> P2PResult<Vec<PeerAddr>> {
            Ok(Vec::new())
        }

        async fn poll_until_connected(
            &self,
            _peer_id: &PeerId,
            _timeout: Duration,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn peer_addresses(&self) -> P2PResult<Vec<String>> {
            Ok(Vec::new())
        }

        async fn subscribe(&self, _topic: DefraTopic) -> P2PResult<bool> {
            Ok(true)
        }

        async fn unsubscribe(&self, _topic: DefraTopic) -> P2PResult<bool> {
            Ok(true)
        }

        async fn publish(
            &self,
            _topic: DefraTopic,
            _msg: PushLogBroadcast,
        ) -> P2PResult<MessageId> {
            Ok(MessageId::new("noop".to_string()))
        }

        async fn topic_peers(&self, _topic: DefraTopic) -> P2PResult<Vec<PeerId>> {
            Ok(Vec::new())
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

        async fn send_two_stream_response(
            &self,
            _peer_id: &PeerId,
            _reply: PushLogReply,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn send_doc_sync_request(
            &self,
            _peer_id: &PeerId,
            _req: DocSyncRequest,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn send_doc_sync_response(
            &self,
            _peer_id: &PeerId,
            _reply: DocSyncReply,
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

        async fn send_branchable_sync_response(
            &self,
            _peer_id: &PeerId,
            _reply: BranchableSyncReply,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn send_car_request(&self, _peer_id: &PeerId, _root_cid: Cid) -> P2PResult<()> {
            Ok(())
        }

        async fn send_car_response(&self, _peer_id: &PeerId, _car_data: Vec<u8>) -> P2PResult<()> {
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
            self.sync_calls.push(SyncCall {
                root,
                providers,
                missing,
            });
            Ok(QueryId(999))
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

    fn create_lww_block(field_name: &str) -> (Cid, Vec<u8>) {
        let block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: field_name.to_string(),
                priority: 1,
                collection_version_id: "schema1".to_string(),
                data: b"value".to_vec(),
            }),
            vec![],
            vec![],
        );
        let bytes = block.to_dag_cbor().expect("encode lww block");
        let cid = block.generate_cid().expect("generate lww cid");
        (cid, bytes)
    }

    fn create_composite_block(_doc_id: &str, field_name: &str, field_cid: Cid) -> (Cid, Vec<u8>) {
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new(field_name, field_cid)],
        );
        let bytes = block.to_dag_cbor().expect("encode composite block");
        let cid = block.generate_cid().expect("generate composite cid");
        (cid, bytes)
    }

    fn make_broadcast(
        doc_id: &str,
        cid: Cid,
        block: Vec<u8>,
        collection_id: &str,
    ) -> PushLogBroadcast {
        PushLogBroadcast::new(
            doc_id.to_string(),
            Bytes::from(cid.to_bytes()),
            collection_id.to_string(),
            "creator1".to_string(),
            Bytes::from(block),
        )
    }

    #[nuclei::test]
    async fn block_sync_block_received_retries_only_waiting_dags() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");

        let (field_cid, field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);

        coordinator
            .manager()
            .process_pushlog(
                &make_broadcast("doc123", root_cid, root_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("root pushlog");

        assert!(
            events.try_recv().is_err(),
            "registration must not dispatch outside the receiver clock"
        );

        coordinator
            .handle_block_sync_block_received(QueryId(42), field_cid, field_block)
            .await
            .expect("block-sync block received");

        match crate::rt::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .expect("event")
            .expect("channel open")
        {
            SyncEvent::DagReady {
                root_cid: event_root,
                doc_id,
                ..
            } => {
                assert_eq!(event_root, root_cid);
                assert_eq!(doc_id, "doc123");
            }
            other => panic!("expected DagReady, got {:?}", other),
        }

        assert_eq!(
            coordinator.manager().pending_dag_count(),
            1,
            "DAG completion remains receiver-owned until terminal merge/mark"
        );
    }

    #[nuclei::test]
    async fn block_sync_rejects_local_only_collection_definitions_before_storage() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore.clone(),
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let block = Block::new(
            CrdtDelta::CollectionDefinition(
                CollectionDefinitionDeltaPayload::new(1)
                    .with_name("Secrets")
                    .with_local(true),
            ),
            vec![],
            vec![],
        );
        let bytes = block.to_dag_cbor().unwrap();
        let cid = block.generate_cid().unwrap();

        coordinator
            .handle_block_sync_block_received(QueryId(42), cid, bytes)
            .await
            .unwrap();

        assert!(!blockstore.has(&cid).await.unwrap());
    }

    #[nuclei::test]
    async fn block_sync_block_coalesces_without_blocking_the_transport_drain() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, _events) = SyncCoordinator::new(
            transport,
            blockstore.clone(),
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let (cid, block) = create_lww_block("name");
        let owner = coordinator
            .manager()
            .process_queue()
            .try_acquire_nowait(&cid)
            .expect("test owns CID");

        crate::rt::time::timeout(
            Duration::from_millis(100),
            coordinator.handle_block_sync_block_received(QueryId(42), cid, block.clone()),
        )
        .await
        .expect("contended block event must not wait for the CID owner")
        .expect("contention is a coalesced success");
        assert!(!blockstore.has(&cid).await.unwrap());
        assert_eq!(
            coordinator
                .manager()
                .diagnostics()
                .snapshot()
                .single_flight_suppressed,
            1
        );

        drop(owner);
        coordinator
            .handle_block_sync_block_received(QueryId(43), cid, block)
            .await
            .expect("block stores after the owner releases");
        assert!(blockstore.has(&cid).await.unwrap());
    }

    /// Neither local ingest contention nor a busy provider set may turn the
    /// eligibility wakeup into a fetch loop or charge a provider failure.
    #[nuclei::test(start_paused = true)]
    async fn deferred_and_busy_releases_preserve_the_claimed_retry_deadline() {
        for busy in [false, true] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let blockstore = Arc::new(DefraBlockstore::new(store, true));
            let (coordinator, _events) = SyncCoordinator::new(
                TestTransport::new(),
                blockstore,
                crate::network::test_network(),
                SyncConfig::default(),
            )
            .await
            .unwrap();
            let (field, _) = create_lww_block("name");
            let (root, block) = create_composite_block("doc123", "name", field);
            coordinator
                .manager()
                .process_pushlog(
                    &make_broadcast("doc123", root, block, "collection1"),
                    Some("peer-1"),
                    false,
                    None,
                )
                .await
                .unwrap();
            let now = crate::rt::time::Instant::now();
            assert!(coordinator
                .manager()
                .try_claim_pending_dag_dispatch(&root, now));
            let query = QueryId(77);
            let _ = coordinator.manager().register_query(query, root);
            if busy {
                coordinator
                    .handle_block_sync_provider_busy(query)
                    .await
                    .unwrap();
            } else {
                coordinator.handle_block_sync_deferred(query).await.unwrap();
            }
            assert!(coordinator.manager().take_query_root(query).is_none());
            let pending = coordinator.manager().pending_dags_from("peer-1");
            assert_eq!(pending.len(), 1, "busy={busy}: the durable root is kept");
            assert_eq!(pending[0].1.fetch_failures, 0, "busy={busy}");
            assert!(pending[0].1.last_fetch_error.is_none());
            let snapshot = coordinator.manager().diagnostics().snapshot();
            assert_eq!(snapshot.pending_dag_fetch_deferred_busy, u64::from(busy));
            assert!(
                !coordinator
                    .manager()
                    .try_claim_pending_dag_dispatch(&root, now),
                "busy={busy}: the claimed retry deadline is kept"
            );
            nuclei::time::advance(Duration::from_secs(4)).await;
            assert!(coordinator
                .manager()
                .try_claim_pending_dag_dispatch(&root, crate::rt::time::Instant::now()));
        }
    }

    /// #1116 stage 2 (#1112): registration and failed completion only update
    /// durable receiver state. The per-root clock is the sole path that may
    /// claim and emit `DagNeedsFetch`, preventing an immediate retry storm.
    #[nuclei::test(start_paused = true)]
    async fn block_sync_complete_failure_defers_reissue_to_retry_clock() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let transport_handle = transport.clone();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");

        let (field_cid, _field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);

        coordinator
            .manager()
            .process_pushlog(
                &make_broadcast("doc123", root_cid, root_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("root pushlog");

        assert!(
            events.try_recv().is_err(),
            "registration must not dispatch outside the receiver clock"
        );
        let due = coordinator
            .manager()
            .claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert_eq!(due.len(), 1);
        coordinator.dispatch_pending_dag_fetch_for_test(due[0].0, &due[0].1);
        match events.try_recv().expect("clock-driven DagNeedsFetch event") {
            SyncEvent::DagNeedsFetch {
                root_cid: event_root,
                ..
            } => assert_eq!(event_root, root_cid),
            other => panic!("expected DagNeedsFetch, got {:?}", other),
        }

        let query_id = QueryId(7);
        let _ = coordinator.manager().register_query(query_id, root_cid);
        coordinator
            .handle_block_sync_complete(
                query_id,
                Err(crate::transport::FetchFailureCause::Error),
                Some("selective CAR fetch failed".to_string()),
            )
            .await
            .expect("block-sync complete");

        assert!(
            events.try_recv().is_err(),
            "root is not yet due; no reissue should be dispatched"
        );
        assert!(
            transport_handle.sync_calls().is_empty(),
            "post-fetch reissue must never call the transport inline"
        );

        // Advance past the rung reached by the clock's first claim
        // (dispatches=1 -> retry_backoff(1) = 4s) and run another tick.
        nuclei::time::advance(std::time::Duration::from_secs(4)).await;
        let due = coordinator
            .manager()
            .claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert_eq!(due.len(), 1);
        for (due_root, dag) in &due {
            coordinator.dispatch_pending_dag_fetch_for_test(*due_root, dag);
        }

        match events.try_recv().expect("clock-driven DagNeedsFetch event") {
            SyncEvent::DagNeedsFetch {
                root_cid: event_root,
                ..
            } => assert_eq!(event_root, root_cid),
            other => panic!("expected DagNeedsFetch, got {:?}", other),
        }
        assert!(events.try_recv().is_err(), "clock tick dispatches once");
        assert!(
            transport_handle.sync_calls().is_empty(),
            "dispatch remains event-driven, not a direct transport call"
        );
    }

    #[nuclei::test(start_paused = true)]
    async fn block_sync_complete_retries_only_its_registered_and_due_root() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let transport_handle = transport.clone();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");

        let (field1_cid, _field1_block) = create_lww_block("name");
        let (field2_cid, _field2_block) = create_lww_block("age");
        let (root1_cid, root1_block) = create_composite_block("doc1", "name", field1_cid);
        let (root2_cid, root2_block) = create_composite_block("doc2", "age", field2_cid);

        coordinator
            .manager()
            .process_pushlog(
                &make_broadcast("doc1", root1_cid, root1_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("first pending root");
        coordinator
            .manager()
            .process_pushlog(
                &make_broadcast("doc2", root2_cid, root2_block, "collection2"),
                Some("peer-2"),
                false,
                None,
            )
            .await
            .expect("second pending root");

        assert!(
            events.try_recv().is_err(),
            "registrations must not dispatch outside the receiver clock"
        );
        let initial_due = coordinator
            .manager()
            .claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert_eq!(initial_due.len(), 2);
        for (due_root, dag) in &initial_due {
            coordinator.dispatch_pending_dag_fetch_for_test(*due_root, dag);
        }
        for _ in 0..2 {
            let _ = events.try_recv().expect("clock-driven DagNeedsFetch event");
        }

        let query_id = QueryId(7);
        let _ = coordinator.manager().register_query(query_id, root1_cid);
        coordinator
            .handle_block_sync_complete(
                query_id,
                Err(crate::transport::FetchFailureCause::Error),
                Some("selective CAR fetch failed".to_string()),
            )
            .await
            .expect("block-sync complete");

        assert!(
            events.try_recv().is_err(),
            "completion must not become a second fetch dispatcher"
        );
        assert_eq!(coordinator.manager().pending_dag_attempts(&root1_cid), 1);
        assert_eq!(coordinator.manager().pending_dag_attempts(&root2_cid), 0);
        assert!(
            coordinator
                .manager()
                .claim_due_pending_dag_retries(crate::rt::time::Instant::now())
                .is_empty(),
            "neither root is due before the clock rung elapses"
        );

        // A duplicate terminal observation also cannot reissue directly.
        // QueryId(999) stands in for the query a downstream fetch consumer
        // would have registered.
        let _ = coordinator
            .manager()
            .register_query(QueryId(999), root1_cid);
        coordinator
            .handle_block_sync_complete(
                QueryId(999),
                Err(crate::transport::FetchFailureCause::Error),
                Some("remaining child fetch failed".to_string()),
            )
            .await
            .expect("registered retry block-sync complete");
        assert!(
            events.try_recv().is_err(),
            "root1 is not due again yet; no immediate reissue"
        );
        assert_eq!(coordinator.manager().pending_dag_attempts(&root1_cid), 2);

        // Advance past the clock-owned first rung. Both roots become due; only
        // the clock claim advances their dispatch counters.
        nuclei::time::advance(std::time::Duration::from_secs(4)).await;
        let due = coordinator
            .manager()
            .claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert!(
            due.iter().any(|(cid, _)| *cid == root1_cid),
            "root1 should be due after its second rung elapses"
        );
        for (due_root, dag) in due.iter().filter(|(cid, _)| *cid == root1_cid) {
            coordinator.dispatch_pending_dag_fetch_for_test(*due_root, dag);
        }
        match events.try_recv().expect("clock-driven DagNeedsFetch event") {
            SyncEvent::DagNeedsFetch {
                root_cid: event_root,
                ..
            } => assert_eq!(event_root, root1_cid),
            other => panic!("expected DagNeedsFetch, got {:?}", other),
        }

        coordinator
            .handle_block_sync_complete(
                QueryId(9999),
                Err(crate::transport::FetchFailureCause::Error),
                Some("ignored".to_string()),
            )
            .await
            .expect("unknown query is ignored");
        assert!(
            events.try_recv().is_err(),
            "unknown query should not trigger another retry"
        );
        assert!(
            transport_handle.sync_calls().is_empty(),
            "post-fetch reissue is event-driven, never a direct transport call"
        );
    }
}
