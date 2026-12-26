use super::*;
use defra_core::{Block, CompositeDeltaPayload, CrdtDelta};

struct FailingVersions;

#[async_trait]
impl DocumentHeadProvider for FailingVersions {
    async fn get_document_heads(&self, _: &str) -> crate::Result<Vec<Cid>> {
        Ok(Vec::new())
    }

    async fn get_collection_heads(&self, _: &str) -> crate::Result<Vec<Cid>> {
        Ok(Vec::new())
    }

    async fn collection_id_for_version(&self, version: &str) -> crate::Result<Option<String>> {
        if version == "broken" {
            Err(Error::HeadProvider("storage lookup failed".into()))
        } else {
            Ok(Some("users".into()))
        }
    }
}

#[nuclei::test(threads = 0)]
async fn lookup_failure_does_not_suppress_other_heads_or_next_page() {
    let transport = NoopTransport::new();
    let peer = random_peer_id();
    transport.set_connected_peers(vec![peer.clone()]);
    let blockstore = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "broken".into(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![],
    );
    let broken = block.generate_cid().unwrap();
    blockstore
        .put(&broken, &block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let missing = cid_for(b"unrelated missing head");
    let good = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "users-v2".into(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![],
    );
    let good_cid = good.generate_cid().unwrap();
    blockstore
        .put(&good_cid, &good.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let (coordinator, mut events) = create_test_coordinator_with_blockstore_and_head_provider(
        TestCoordinatorParams {
            sync_config: SyncConfig::default(),
            request_rate_limiter: Arc::new(PeerRateLimiter::default()),
            access_mode: AccessMode::Open,
            replicators: Arc::new(ReplicatorRegistry::new()),
            peer_state: Arc::new(PeerStateTracker::new()),
            local_peer_id: transport.local_peer_id().to_string(),
            broadcaster: Broadcaster::new(transport.clone()),
            transport: transport.clone(),
            blockstore,
            rate_limiter: Arc::new(PeerRateLimiter::default()),
        },
        Arc::new(FailingVersions),
    );
    let request = DocSyncRequest::new(vec![
        "broken-doc".into(),
        "missing-doc".into(),
        "good-doc".into(),
    ])
    .with_paging();
    coordinator.track_doc_sync_request(&peer, &request);
    let mut reply = DocSyncReply::success(
        &request.message_id,
        vec![
            DocSyncItem {
                doc_id: "broken-doc".into(),
                heads: vec![broken.to_bytes()],
            },
            DocSyncItem {
                doc_id: "missing-doc".into(),
                heads: vec![missing.to_bytes()],
            },
            DocSyncItem {
                doc_id: "good-doc".into(),
                heads: vec![good_cid.to_bytes()],
            },
        ],
    );
    reply.next_followers_only = true;
    reply.snapshot = Some("snapshot".into());
    coordinator
        .handle_transport_event(TransportEvent::DocSyncReply {
            peer_id: peer,
            reply,
        })
        .await
        .unwrap();
    match recv_block_received(&mut events).await {
        SyncEvent::BlockReceived {
            cid, collection_id, ..
        } => {
            assert_eq!(cid, good_cid);
            assert_eq!(collection_id, "users");
        }
        other => panic!("expected unrelated good head, got {other:?}"),
    }
    let sent = transport.doc_sync_sent.load_clone();
    assert_eq!(
        sent.len(),
        1,
        "lookup failure must not suppress continuation"
    );
    assert_eq!(sent[0].page, 1);
    assert!(sent[0].followers_only);
    timeout(Duration::from_secs(3), async {
        while !transport.synced_roots().contains(&missing) {
            crate::rt::yield_now().await;
        }
    })
    .await
    .expect("unrelated missing head must be dispatched");
    coordinator.shutdown_handle().shutdown().await;
}
