use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::sync::car::{
    decode_car, decode_car_oversized, encode_car_response, CAR_MAX_REPLY_BYTES,
};

/// Records every payload read so a test can prove an authorization decision
/// was made without one.
struct ReadCountingBlockstore {
    inner: Arc<DefraBlockstore>,
    reads: regolith::sync::HopscotchMap<Cid, Arc<AtomicUsize>, rapidhash::fast::RandomState>,
}

impl ReadCountingBlockstore {
    fn new(inner: Arc<DefraBlockstore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            reads: regolith::sync::HopscotchMap::with_hasher(
                rapidhash::fast::RandomState::default(),
            ),
        })
    }

    fn payload_read_count(&self, cid: &Cid) -> usize {
        self.reads.get(cid).map_or(0, |n| n.load(Ordering::Relaxed))
    }
}

#[async_trait::async_trait]
impl Blockstore for ReadCountingBlockstore {
    async fn get(&self, cid: &Cid) -> blockstore::Result<Option<bytes::Bytes>> {
        self.reads
            .get_or_insert(*cid, Arc::new(AtomicUsize::new(0)))
            .fetch_add(1, Ordering::Relaxed);
        self.inner.get(cid).await
    }

    async fn get_size(&self, cid: &Cid) -> blockstore::Result<Option<usize>> {
        self.inner.get_size(cid).await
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

/// An ungranted peer asking for a known oversized block must not be able to
/// price a full disk read and hash into the denial (#1729). The small root's
/// one bounded read stays: it is the same read every legitimate request pays.
#[nuclei::test]
async fn ungranted_oversized_candidates_authorize_without_payload_reads() {
    let peer = random_peer_id();
    let transport = NoopTransport::new();
    let blockstore = ReadCountingBlockstore::new(Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    )));
    let oversized_data = vec![0; CAR_MAX_REPLY_BYTES + 1];
    let oversized = cid_for(&oversized_data);
    let root_data = b"root";
    let root = cid_for(root_data);
    blockstore.put(&oversized, &oversized_data).await.unwrap();
    blockstore.put(&root, root_data).await.unwrap();

    let (coordinator, _events) = SyncCoordinator::with_access_control_and_serve_gate(
        transport.clone(),
        blockstore.clone(),
        crate::network::test_network(),
        SyncConfig::default(),
        AccessMode::Controlled,
        Arc::new(ReplicatorRegistry::new()),
        Arc::new(MemoryCollectionStorage::default()),
        Arc::new(crate::replicator::EqOnlyFilterMatcher),
        Arc::new(StaticDataClassifier {
            collection_id: "collection1".to_owned(),
        }),
        Arc::new(LateBoundServeAcp::default()),
    )
    .await
    .unwrap();

    coordinator
        .handle_transport_event(selective_car_fetch_event(peer, root, vec![oversized]))
        .await
        .unwrap();

    let responses = transport.car_responses();
    let response = responses.last().unwrap();
    assert!(decode_car(response).unwrap().1.is_empty());
    assert!(decode_car_oversized(response).unwrap().is_empty());
    assert_eq!(
        blockstore.payload_read_count(&oversized),
        0,
        "the oversized payload must not be read to be denied"
    );
    assert_eq!(
        blockstore.payload_read_count(&root),
        1,
        "root authority classifies the small root from one bounded read"
    );
}

/// A replicator's per-block authority survives the metadata-only path: the
/// oversized notice is served without ever reading the oversized payload.
#[nuclei::test]
async fn indexed_metadata_serves_a_replicators_oversized_notice_without_payload_reads() {
    let peer = random_peer_id();
    let transport = NoopTransport::new();
    let blockstore = ReadCountingBlockstore::new(Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    )));
    let oversized_data = vec![0; CAR_MAX_REPLY_BYTES + 1];
    let oversized = cid_for(&oversized_data);
    let root_data = b"root";
    let root = cid_for(root_data);
    blockstore.put(&oversized, &oversized_data).await.unwrap();
    blockstore.put(&root, root_data).await.unwrap();

    let replicators = Arc::new(ReplicatorRegistry::new());
    replicators.add_replicator("collection1", peer.as_str());
    let (coordinator, _events) = SyncCoordinator::with_access_control_and_serve_gate(
        transport.clone(),
        blockstore.clone(),
        crate::network::test_network(),
        SyncConfig::default(),
        AccessMode::Controlled,
        replicators,
        Arc::new(MemoryCollectionStorage::default()),
        Arc::new(crate::replicator::EqOnlyFilterMatcher),
        Arc::new(StaticDataClassifier {
            collection_id: "collection1".to_owned(),
        }),
        Arc::new(LateBoundServeAcp::default()),
    )
    .await
    .unwrap();

    coordinator
        .handle_transport_event(selective_car_fetch_event(peer, root, vec![oversized]))
        .await
        .unwrap();

    let responses = transport.car_responses();
    let response = responses.last().unwrap();
    assert_eq!(
        decode_car_oversized(response).unwrap(),
        vec![(oversized, CAR_MAX_REPLY_BYTES + 1)]
    );
    assert_eq!(
        blockstore.payload_read_count(&oversized),
        0,
        "the notice must be authorized from metadata, not the payload"
    );
}

/// Without durable metadata the oversized notice fails closed even when a
/// payload read would have authorized it.
#[nuclei::test]
async fn oversized_notice_fails_closed_without_indexed_metadata() {
    let peer = random_peer_id();
    let transport = NoopTransport::new();
    let blockstore = ReadCountingBlockstore::new(Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    )));
    let oversized_data = vec![0; CAR_MAX_REPLY_BYTES + 1];
    let oversized = cid_for(&oversized_data);
    let root_data = b"root";
    let root = cid_for(root_data);
    blockstore.put(&oversized, &oversized_data).await.unwrap();
    blockstore.put(&root, root_data).await.unwrap();

    let replicators = Arc::new(ReplicatorRegistry::new());
    replicators.add_replicator("collection1", peer.as_str());
    let (coordinator, _events) = SyncCoordinator::with_access_control_and_serve_gate(
        transport.clone(),
        blockstore,
        crate::network::test_network(),
        SyncConfig::default(),
        AccessMode::Controlled,
        replicators,
        Arc::new(MemoryCollectionStorage::default()),
        Arc::new(crate::replicator::EqOnlyFilterMatcher),
        Arc::new(PayloadOnlyClassifier {
            collection_id: "collection1".to_owned(),
        }),
        Arc::new(LateBoundServeAcp::default()),
    )
    .await
    .unwrap();

    coordinator
        .handle_transport_event(selective_car_fetch_event(peer, root, vec![oversized]))
        .await
        .unwrap();

    let responses = transport.car_responses();
    let response = responses.last().unwrap();
    assert!(
        decode_car_oversized(response).unwrap().is_empty(),
        "an unattributable oversized candidate must not be advertised"
    );
}

#[nuclei::test(start_paused = true)]
async fn filtered_root_grant_covers_payloads_and_only_related_size_notices() {
    let peer = random_peer_id();
    let transport = NoopTransport::new();
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let small_data = b"small";
    let small = cid_for(small_data);
    let large_data = vec![0; CAR_MAX_REPLY_BYTES + 1];
    let large = cid_for(&large_data);
    let unrelated_data = vec![1; CAR_MAX_REPLY_BYTES + 1];
    let unrelated = cid_for(&unrelated_data);
    let root_data =
        serde_ipld_dagcbor::to_vec(&ipld_core::ipld!({ "small": small, "large": large })).unwrap();
    let root = cid_for(&root_data);
    for (cid, data) in [
        (small, small_data.as_slice()),
        (large, large_data.as_slice()),
        (unrelated, unrelated_data.as_slice()),
        (root, root_data.as_slice()),
    ] {
        blockstore.put(&cid, data).await.unwrap();
    }
    let (coordinator, _events) = SyncCoordinator::with_access_control_and_serve_gate(
        transport.clone(),
        blockstore,
        crate::network::test_network(),
        SyncConfig::default(),
        AccessMode::Controlled,
        filtered_replicator_registry(&peer, "collection1"),
        Arc::new(MemoryCollectionStorage::default()),
        Arc::new(crate::replicator::EqOnlyFilterMatcher),
        Arc::new(StaticDataClassifier {
            collection_id: "collection1".to_owned(),
        }),
        Arc::new(LateBoundServeAcp::default()),
    )
    .await
    .unwrap();

    for allowed in [false, true] {
        let requesting_peer = if allowed {
            peer.clone()
        } else {
            random_peer_id()
        };
        coordinator
            .handle_transport_event(selective_car_fetch_event(
                requesting_peer,
                root,
                vec![large, unrelated, small],
            ))
            .await
            .unwrap();
        let responses = transport.car_responses();
        let response = responses.last().unwrap();
        let (_, blocks) = decode_car(response).unwrap();
        let notices = decode_car_oversized(response).unwrap();
        if allowed {
            assert_eq!(blocks, vec![(small, small_data.to_vec())]);
            assert_eq!(notices, vec![(large, large_data.len())]);
        } else {
            assert!(blocks.is_empty());
            assert!(notices.is_empty());
        }
    }
}

#[nuclei::test]
async fn oversized_car_block_keeps_sibling_and_accurate_presence_counts() {
    for allowed in [false, true] {
        let peer = random_peer_id();
        let transport = NoopTransport::new();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let oversized_data = vec![0; CAR_MAX_REPLY_BYTES + 1];
        let oversized = Cid::new_v1(0x71, Code::Sha2_256.digest(&oversized_data));
        let small_data = b"small";
        let small = Cid::new_v1(0x71, Code::Sha2_256.digest(small_data));
        let absent = Cid::new_v1(0x71, Code::Sha2_256.digest(b"absent"));
        blockstore.put(&oversized, &oversized_data).await.unwrap();
        blockstore.put(&small, small_data).await.unwrap();

        let replicators = Arc::new(ReplicatorRegistry::new());
        if allowed {
            replicators.add_replicator("collection1", peer.as_str());
        }
        let (coordinator, _events) = SyncCoordinator::with_access_control_and_serve_gate(
            transport.clone(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
            AccessMode::Controlled,
            replicators,
            Arc::new(MemoryCollectionStorage::default()),
            Arc::new(crate::replicator::EqOnlyFilterMatcher),
            Arc::new(StaticDataClassifier {
                collection_id: "collection1".to_owned(),
            }),
            Arc::new(LateBoundServeAcp::default()),
        )
        .await
        .unwrap();

        coordinator
            .handle_transport_event(selective_car_fetch_event(
                peer,
                oversized,
                vec![oversized, absent, small],
            ))
            .await
            .unwrap();

        let responses = transport.car_responses();
        assert_eq!(responses.len(), 1);
        let (_, blocks) = decode_car(&responses[0]).unwrap();
        if allowed {
            assert_eq!(blocks, vec![(small, small_data.to_vec())]);
            assert_eq!(
                decode_car_oversized(&responses[0]).unwrap(),
                vec![(oversized, CAR_MAX_REPLY_BYTES + 1)]
            );
        } else {
            assert!(
                blocks.is_empty(),
                "skipping oversized data must not bypass access control"
            );
            assert!(decode_car_oversized(&responses[0]).unwrap().is_empty());
        }
        let diagnostics = coordinator.manager().diagnostics.snapshot();
        assert_eq!(diagnostics.car_requested_cids, 3);
        assert_eq!(diagnostics.car_present_cids, 2);
        assert_eq!(diagnostics.car_served_cids, u64::from(allowed));
        assert_eq!(diagnostics.car_filtered_cids, u64::from(!allowed));
    }
}

#[nuclei::test]
async fn car_size_notice_stores_siblings_and_only_reports_missing_link() {
    use crate::sync::manager::FetchCompletion;
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink};

    let peer = random_peer_id();
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (coordinator, _events) = SyncCoordinator::new(
        NoopTransport::new(),
        blockstore.clone(),
        crate::network::test_network(),
        SyncConfig::default(),
    )
    .await
    .unwrap();
    let large = Cid::new_v1(0x71, Code::Sha2_256.digest(b"large"));
    let small_data = serde_ipld_dagcbor::to_vec(&ipld_core::ipld!({ "value": "small" })).unwrap();
    let small = Cid::new_v1(0x71, Code::Sha2_256.digest(&small_data));
    let root_data = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "version".to_owned(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new("large", large), DAGLink::new("small", small)],
    )
    .to_dag_cbor()
    .unwrap();
    let root = Cid::new_v1(0x71, Code::Sha2_256.digest(&root_data));
    let data = encode_car_response(
        &[root],
        &[(&root, &root_data), (&small, &small_data)],
        &[(large, crate::sync::car::CAR_MAX_BYTES + 1)],
    )
    .unwrap();
    let completion = coordinator
        .manager()
        .block_sync_completion_tracker()
        .register(QueryId(71));
    coordinator
        .handle_transport_event(TransportEvent::CarFetchResponse {
            query_id: Some(QueryId(71)),
            peer_id: peer.clone(),
            root_cid: root,
            requested_cids: Vec::new(),
            checkpoint_accepted: None,
            car_data: data,
        })
        .await
        .unwrap();
    assert_eq!(completion.await.unwrap(), FetchCompletion::SizeLimit(large));
    assert!(blockstore.has(&root).await.unwrap());
    assert!(blockstore.has(&small).await.unwrap());

    // An irrelevant notice is not a size-limit result or successful progress.
    let completion = coordinator
        .manager()
        .block_sync_completion_tracker()
        .register(QueryId(72));
    let data = encode_car_response(&[root], &[], &[(small, CAR_MAX_REPLY_BYTES + 1)]).unwrap();
    coordinator
        .handle_transport_event(TransportEvent::CarFetchResponse {
            query_id: Some(QueryId(72)),
            peer_id: peer.clone(),
            root_cid: root,
            requested_cids: Vec::new(),
            checkpoint_accepted: None,
            car_data: data,
        })
        .await
        .unwrap();
    assert_eq!(
        completion.await.unwrap(),
        FetchCompletion::Failure(crate::transport::FetchFailureCause::NoBlocks)
    );
}

/// A small root the doc index cannot attribute (a doc-less collection
/// commit, or a composite whose merge terminal-skipped before recording
/// ownership) keeps its restart-safe authority through the one bounded
/// payload read. A filtered replicator has no per-block fallback, so the
/// rooted grant is the only path that serves them anything.
#[nuclei::test]
async fn unattributable_small_root_keeps_authority_through_its_payload() {
    let peer = random_peer_id();
    let transport = NoopTransport::new();
    let blockstore = ReadCountingBlockstore::new(Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    )));
    let small_data = b"small";
    let small = cid_for(small_data);
    let root_data = serde_ipld_dagcbor::to_vec(&ipld_core::ipld!({ "small": small })).unwrap();
    let root = cid_for(&root_data);
    blockstore.put(&small, small_data).await.unwrap();
    blockstore.put(&root, &root_data).await.unwrap();

    let (coordinator, _events) = SyncCoordinator::with_access_control_and_serve_gate(
        transport.clone(),
        blockstore.clone(),
        crate::network::test_network(),
        SyncConfig::default(),
        AccessMode::Controlled,
        filtered_replicator_registry(&peer, "collection1"),
        Arc::new(MemoryCollectionStorage::default()),
        Arc::new(crate::replicator::EqOnlyFilterMatcher),
        Arc::new(PayloadOnlyClassifier {
            collection_id: "collection1".to_owned(),
        }),
        Arc::new(LateBoundServeAcp::default()),
    )
    .await
    .unwrap();

    coordinator
        .handle_transport_event(selective_car_fetch_event(peer, root, vec![root, small]))
        .await
        .unwrap();

    let responses = transport.car_responses();
    let response = responses.last().unwrap();
    assert_eq!(
        decode_car(response).unwrap().1,
        vec![(root, root_data.clone()), (small, small_data.to_vec())],
        "the rooted grant must survive for a root the index cannot attribute"
    );
    assert!(
        blockstore.payload_read_count(&root) >= 1,
        "authority comes from bounded payload reads of the small root"
    );
}

/// The ACP leg of the oversized-notice decision: indexed metadata reaches
/// may_read, which serves the notice to an identity holding read access and
/// drops it for everyone else.
#[nuclei::test]
async fn oversized_notice_follows_the_acp_read_gate() {
    let reader =
        identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
    let outsider =
        identity::Did::new("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR").unwrap();
    let oversized_data = vec![0; CAR_MAX_REPLY_BYTES + 1];
    let oversized = cid_for(&oversized_data);
    let root_data = b"root";
    let root = cid_for(root_data);

    for (identity, expect_notice) in [(reader.clone(), true), (outsider.clone(), false)] {
        let peer = random_peer_id();
        let transport = NoopTransport::new();
        let blockstore = Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ));
        blockstore.put(&oversized, &oversized_data).await.unwrap();
        blockstore.put(&root, root_data).await.unwrap();

        let serve_acp = Arc::new(LateBoundServeAcp::default());
        serve_acp.set(ServeAcp {
            resolver: Arc::new(FixedIdentityResolver(identity)),
            gate: Arc::new(OnlyIdentityReadGate(reader.clone())),
        });
        let (coordinator, _events) = SyncCoordinator::with_access_control_and_serve_gate(
            transport.clone(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
            AccessMode::Controlled,
            Arc::new(ReplicatorRegistry::new()),
            Arc::new(MemoryCollectionStorage::default()),
            Arc::new(crate::replicator::EqOnlyFilterMatcher),
            Arc::new(StaticDataClassifier {
                collection_id: "collection1".to_owned(),
            }),
            serve_acp,
        )
        .await
        .unwrap();

        coordinator
            .handle_transport_event(selective_car_fetch_event(peer, root, vec![oversized]))
            .await
            .unwrap();

        let responses = transport.car_responses();
        let response = responses.last().unwrap();
        let notices = decode_car_oversized(response).unwrap();
        if expect_notice {
            assert_eq!(notices, vec![(oversized, CAR_MAX_REPLY_BYTES + 1)]);
        } else {
            assert!(
                notices.is_empty(),
                "an identity without read access must not learn the block exists"
            );
        }
    }
}

/// An exact (non-recursive) request that names one wanted block present is not
/// sent that block; its sibling is still served.
#[nuclei::test]
async fn exact_request_leaves_out_a_present_block() {
    let peer = random_peer_id();
    let transport = NoopTransport::new();
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let a_data = b"present block";
    let b_data = b"sibling block";
    let a = Cid::new_v1(0x71, Code::Sha2_256.digest(a_data));
    let b = Cid::new_v1(0x71, Code::Sha2_256.digest(b_data));
    blockstore.put(&a, a_data).await.unwrap();
    blockstore.put(&b, b_data).await.unwrap();
    let (coordinator, _events) = SyncCoordinator::new(
        transport.clone(),
        blockstore,
        crate::network::test_network(),
        SyncConfig::default(),
    )
    .await
    .unwrap();

    coordinator
        .handle_transport_event(TransportEvent::CarFetchRequest {
            peer_id: peer,
            request: CarFetchRequest::selective_blocks(a, vec![a, b]).with_present(vec![a]),
            token: Some(crate::transport::DynResponseToken::new(0_usize)),
        })
        .await
        .unwrap();

    let responses = transport.car_responses();
    let (_, blocks) = decode_car(&responses[0]).unwrap();
    assert_eq!(blocks, vec![(b, b_data.to_vec())]);
}
