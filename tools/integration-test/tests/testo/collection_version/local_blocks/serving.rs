use super::*;
use blockstore::{Blockstore, DefraBlockstore};
use p2p::transport::{P2PTransport, TransportEvent};

async fn check(local: bool, mode: AccessMode) {
    let db = database(local).await;
    let created = document(&db, true).await;
    let blockstore = DefraBlockstore::new(db.store().clone(), false);
    let root = Block::from_dag_cbor(created.commit_block.as_deref().unwrap()).unwrap();
    let mut blocks = Vec::new();
    for link in root.links.as_deref().unwrap_or_default() {
        blocks.push(
            Block::from_dag_cbor(&blockstore.get(&link.link).await.unwrap().unwrap()).unwrap(),
        );
    }
    blocks.push(root);
    let mut signatures = Vec::new();
    let mut encryption = Vec::new();
    for block in blocks {
        signatures.extend(block.signature);
        encryption.extend(block.encryption);
    }
    assert!(signatures.len() >= 3);
    assert!(!encryption.is_empty());
    let source = peer(db, mode, Arc::new(events::NoOpBus::new())).await;
    let config = defra_pinc::PincEndpointConfig::new(
        defra_pinc::PeerSeeds::generate().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
    );
    let (requester, mut responses, _, task) =
        defra_pinc::spawn_endpoint(config, edge::testing::edge())
            .await
            .unwrap();
    let provider = source.transport.local_peer_id().clone();
    requester
        .dial(
            &provider,
            source.transport.listen_addresses().await.unwrap(),
        )
        .await
        .unwrap();
    for cid in signatures.into_iter().chain(encryption) {
        let query = requester
            .sync_blocks(cid, vec![provider.clone()], vec![cid])
            .await
            .unwrap();
        let car = p2p::rt::time::timeout(DEADLINE, async {
            loop {
                match responses.recv().await.unwrap() {
                    TransportEvent::CarFetchResponse {
                        query_id: Some(id),
                        root_cid,
                        car_data,
                        ..
                    } if id == query && root_cid == cid => break car_data,
                    TransportEvent::BlockSyncComplete {
                        query_id,
                        success: false,
                        error,
                        ..
                    } if query_id == query => panic!("CAR request failed: {error:?}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        let (_, served) = p2p::sync::car::decode_car(&car).unwrap();
        if local {
            assert!(served.is_empty(), "local auxiliary block {cid} was served");
        } else {
            assert!(
                served.iter().any(|(found, _)| found == &cid),
                "shared auxiliary block {cid} was omitted"
            );
        }
    }
    requester.shutdown().await.unwrap();
    task.await.unwrap();
    source.shutdown.shutdown().await;
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn local_auxiliary_blocks_are_not_served_in_open_mode() {
    run(async { check(true, AccessMode::Open).await });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn shared_auxiliary_blocks_remain_readable_in_controlled_mode() {
    run(async { check(false, AccessMode::Controlled).await });
}

/// Purging keeps the collection's history and deactivating takes it out of
/// the in-memory catalog; a peer that knows its ID still learns nothing.
#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn a_deactivated_local_collection_answers_a_peer_with_no_heads() {
    run(async {
        for local in [true, false] {
            let db = database_with(local, true).await;
            let created = document(&db, false).await;
            let collection_id = db
                .get_collection("User")
                .unwrap()
                .unwrap()
                .collection_id()
                .to_string();
            db.purge_by_doc_ids("User", &[created.doc_id], None)
                .await
                .unwrap();
            db.patch_collection(
                &RequestContext::default(),
                r#"[{"op":"replace","path":"/User/IsActive","value":false}]"#,
                None,
            )
            .await
            .unwrap();
            let source = peer(db, AccessMode::Open, Arc::new(events::NoOpBus::new())).await;
            let config = defra_pinc::PincEndpointConfig::new(
                defra_pinc::PeerSeeds::generate().unwrap(),
                "127.0.0.1:0".parse().unwrap(),
            );
            let (requester, _responses, _, task) =
                defra_pinc::spawn_endpoint(config, edge::testing::edge())
                    .await
                    .unwrap();
            let provider = source.transport.local_peer_id().clone();
            requester
                .dial(
                    &provider,
                    source.transport.listen_addresses().await.unwrap(),
                )
                .await
                .unwrap();

            let request = p2p::message::BranchableSyncRequest::new(collection_id);
            let reply = p2p::rt::time::timeout(
                DEADLINE,
                requester.ask_branchable_sync(&provider, &request),
            )
            .await
            .unwrap()
            .unwrap();

            assert_eq!(reply.heads.is_empty(), local, "{reply:?}");
            requester.shutdown().await.unwrap();
            task.await.unwrap();
            source.shutdown.shutdown().await;
        }
    });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn doc_sync_hides_local_chunks_and_uncached_heads() {
    run(async {
        for (local, uncached) in [(true, false), (true, true), (false, false)] {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let directive = if local { "@local" } else { "" };
            db.add_collection(
                &RequestContext::default(),
                &format!("type Article {directive} {{ body: String @chunk(maxChars: 64) }}"),
            )
            .await
            .unwrap();
            let mut doc =
                Document::new(db.get_collection("Article").unwrap().unwrap().schema_arc());
            doc.set("body", "A long article with several chunks. ".repeat(10))
                .unwrap();
            let created = AutoCommitMutator::new(db.clone())
                .create("Article", doc)
                .await
                .unwrap();
            assert!(!created.derived.is_empty());
            let db = if uncached {
                Arc::new(DB::from_arc(db.store().clone()).unwrap())
            } else {
                db
            };
            let source = peer(db, AccessMode::Open, Arc::new(events::NoOpBus::new())).await;
            let config = defra_pinc::PincEndpointConfig::new(
                defra_pinc::PeerSeeds::generate().unwrap(),
                "127.0.0.1:0".parse().unwrap(),
            );
            let (requester, mut responses, _, task) =
                defra_pinc::spawn_endpoint(config, edge::testing::edge())
                    .await
                    .unwrap();
            let provider = source.transport.local_peer_id().clone();
            requester
                .dial(
                    &provider,
                    source.transport.listen_addresses().await.unwrap(),
                )
                .await
                .unwrap();
            for paging in [false, true] {
                let mut request = p2p::message::DocSyncRequest::new(vec![
                    created.doc_id.to_string(),
                    created.derived[0].doc_id.to_string(),
                ]);
                request.paging = paging;
                requester
                    .send_doc_sync_request(&provider, request)
                    .await
                    .unwrap();
                let reply = p2p::rt::time::timeout(DEADLINE, async {
                    loop {
                        if let TransportEvent::DocSyncReply { reply, .. } =
                            responses.recv().await.unwrap()
                        {
                            break reply;
                        }
                    }
                })
                .await
                .unwrap();
                assert!(reply.err_message.is_none(), "{reply:?}");
                if local {
                    assert!(reply.results.is_empty(), "{reply:?}");
                    assert!(reply.next_after.is_none());
                } else {
                    for id in [&created.doc_id, &created.derived[0].doc_id] {
                        assert!(reply.results.iter().any(|item| item.doc_id == id.to_string() && !item.heads.is_empty()), "{reply:?}");
                    }
                }
            }
            requester.shutdown().await.unwrap();
            task.await.unwrap();
            source.shutdown.shutdown().await;
        }
    });
}
