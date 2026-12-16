use super::*;
use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use defra_core::merge::{BlockMetadata, MergeHandler};
use p2p::access::BlockClassifier as _;
use p2p::transport::{P2PTransport, TransportEvent};

async fn held(db: &Arc<DB>) -> Vec<(Cid, Vec<u8>)> {
    let txn = db.new_txn(true).await.unwrap();
    let store = txn.blockstore().unwrap();
    let mut cursor = store.iterator(Default::default()).await.unwrap();
    let mut blocks = Vec::new();
    while let Some(pair) = cursor.next().await.unwrap() {
        if let Ok(cid) = Cid::try_from(&pair.key[..]) {
            blocks.push((cid, pair.value.to_vec()));
        }
    }
    cursor.close().await.unwrap();
    blocks
}

async fn fetch(db: Arc<DB>, mode: AccessMode, cids: &[Cid], expected: bool) {
    let source = peer(db, mode, Arc::new(events::NoOpBus::new())).await;
    let config = defra_pinc::PincEndpointConfig::new(
        defra_pinc::generate_seed().unwrap(),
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
    for cid in cids {
        let query = requester
            .sync_blocks(*cid, vec![provider.clone()], vec![*cid])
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
                    } if id == query && root_cid == *cid => break car_data,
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
        assert_eq!(
            served.iter().any(|(found, _)| found == cid),
            expected,
            "serving {cid}"
        );
    }
    requester.shutdown().await.unwrap();
    task.await.unwrap();
    source.shutdown.shutdown().await;
}

async fn local_cleanup(filtered: bool) {
    let db = database_with(true, true).await;
    let created = document(&db, true).await;
    let before = held(&db).await;
    assert!(!before.is_empty());
    without_deny_markers(&db, &before).await;
    let root = Block::from_dag_cbor(created.commit_block.as_deref().unwrap()).unwrap();
    let signature = root.signature.expect("signed document");
    let uncached = Arc::new(DB::from_arc(db.store().clone()).unwrap());
    assert!(uncached.list_collections().unwrap().is_empty());
    fetch(uncached, AccessMode::Open, &[signature], false).await;
    if filtered {
        let filter = query::documents::Filter::Source("{name: {_eq: \"private\"}}".into());
        db.truncate_collection_as(&RequestContext::ambient(), "User", Some(&filter))
            .await
            .unwrap();
    } else {
        assert_eq!(
            db.purge_by_doc_ids("User", &[created.doc_id], None)
                .await
                .unwrap(),
            1
        );
    }
    let after = held(&db).await;
    assert!(
        !after.is_empty(),
        "branchable history remains to test serving"
    );
    let blockstore = DefraBlockstore::new(db.store().clone(), false);
    for (_, data) in &after {
        if let Ok(block) = Block::from_dag_cbor(data) {
            if let Some(signature) = block.signature {
                assert!(
                    blockstore.get(&signature).await.unwrap().is_some(),
                    "a retained block lost signature {signature}"
                );
            }
        }
    }
    let cids: Vec<_> = before.iter().map(|(cid, _)| *cid).collect();
    fetch(db, AccessMode::Open, &cids, false).await;
}

async fn without_deny_markers(db: &Arc<DB>, blocks: &[(Cid, Vec<u8>)]) {
    let txn = db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    for (cid, _) in blocks {
        systemstore
            .delete(format!("/block/deny/{cid}").as_bytes())
            .await
            .unwrap();
    }
    drop(systemstore);
    txn.commit().await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.local_only.lifecycle")]
fn filtered_truncate_keeps_local_auxiliary_blocks_private() {
    run(async { local_cleanup(true).await });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only.lifecycle")]
fn branchable_purge_keeps_local_auxiliary_blocks_private() {
    run(async { local_cleanup(false).await });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only.lifecycle")]
fn local_delete_refuses_documents_and_recreation_has_no_dead_heads() {
    run(async {
        let db = database_with(true, true).await;
        let created = document(&db, true).await;
        let before = held(&db).await;
        without_deny_markers(&db, &before).await;
        let error = db.delete_collection("User").await.unwrap_err().to_string();
        assert!(
            error.contains("cannot delete a collection that has documents"),
            "{error}"
        );
        db.purge_by_doc_ids("User", &[created.doc_id], None)
            .await
            .unwrap();
        assert!(
            !held(&db).await.is_empty(),
            "purge leaves history the delete must remove"
        );
        db.delete_collection("User").await.unwrap();
        assert!(held(&db).await.is_empty());
        let cids: Vec<_> = before.iter().map(|(cid, _)| *cid).collect();
        fetch(db.clone(), AccessMode::Open, &cids, false).await;
        db.add_collection(
            &RequestContext::ambient(),
            "type User @local @branchable { name: String frozen: String @immutable }",
        )
        .await
        .unwrap();
        document(&db, true).await;
        let blockstore = DefraBlockstore::new(db.store().clone(), false);
        for (_, data) in held(&db).await {
            if let Ok(block) = Block::from_dag_cbor(&data) {
                for head in block.heads.into_iter().flatten() {
                    assert!(
                        blockstore.get(&head).await.unwrap().is_some(),
                        "recreated history names missing head {head}"
                    );
                }
            }
        }
    });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only.lifecycle")]
fn merged_collection_signatures_remain_readable_without_a_document_id() {
    run(async {
        let source = database_with(false, true).await;
        document(&source, false).await;
        let target = database_with(false, true).await;
        let blocks = held(&source).await;
        let blockstore = Arc::new(DefraBlockstore::new(target.store().clone(), false));
        for (cid, data) in &blocks {
            blockstore.put(cid, data).await.unwrap();
        }
        let handler = db::merge::merge_handler::DbMergeHandler::new(target.clone(), blockstore);
        let collection = target.get_collection("User").unwrap().unwrap();
        let mut signatures = Vec::new();
        for (cid, data) in blocks {
            let Ok(block) = Block::from_dag_cbor(&data) else {
                continue;
            };
            if !matches!(block.delta, defra_core::block::CrdtDelta::Collection(_)) {
                continue;
            }
            let signature = block.signature.expect("signed collection history");
            handler
                .handle_block(
                    &cid,
                    &data,
                    BlockMetadata::normal(
                        "",
                        collection.collection_id(),
                        "peer",
                        Some("peer"),
                        false,
                    ),
                )
                .await
                .unwrap();
            let txn = target.new_txn(true).await.unwrap();
            assert!(
                db::docid::map::get_doc_ids_for_block(
                    &txn.systemstore().unwrap(),
                    &signature.to_string()
                )
                .await
                .unwrap()
                .is_empty(),
                "collection attribution invents no document owner"
            );
            signatures.push(signature);
        }
        assert!(!signatures.is_empty());
        fetch(target, AccessMode::Controlled, &signatures, true).await;
    });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only.lifecycle")]
fn a_truncated_signature_marker_never_grants_replayed_bytes() {
    run(async {
        let db = database_with(true, true).await;
        document(&db, false).await;
        let before = held(&db).await;
        without_deny_markers(&db, &before).await;
        let signatures: Vec<_> = before
            .into_iter()
            .filter(|(_, data)| defra_core::Signature::from_dag_cbor(data).is_ok())
            .collect();
        assert!(
            signatures.len() >= 3,
            "composite and field signatures are included"
        );
        db.truncate_collection_as(&RequestContext::ambient(), "User", None)
            .await
            .unwrap();
        let blockstore = DefraBlockstore::new(db.store().clone(), false);
        let txn = db.new_txn(true).await.unwrap();
        for (cid, _) in &signatures {
            assert!(
                blockstore.get(cid).await.unwrap().is_none(),
                "truncate retains no signature bytes"
            );
            assert!(
                db::block::attribution::is_denied(&txn.systemstore().unwrap(), cid)
                    .await
                    .unwrap()
            );
            assert!(
                db::docid::map::get_doc_ids_for_block(
                    &txn.systemstore().unwrap(),
                    &cid.to_string()
                )
                .await
                .unwrap()
                .is_empty(),
                "a marker grants no ownership"
            );
        }
        txn.discard().unwrap();
        for (cid, bytes) in &signatures {
            blockstore.put(cid, bytes).await.unwrap();
        }
        let classifier = defra_p2p_adapter::DbBlockClassifier::new(db.clone());
        for (cid, _) in &signatures {
            assert!(matches!(
                classifier.classify_indexed(cid).await,
                Some(p2p::access::BlockClass::Local)
            ));
        }
        let cids: Vec<_> = signatures.iter().map(|(cid, _)| *cid).collect();
        fetch(db, AccessMode::Open, &cids, false).await;
        for cid in cids {
            assert!(
                blockstore.get(&cid).await.unwrap().is_some(),
                "the gate, not missing bytes, prevented serving"
            );
        }
    });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only.lifecycle")]
fn foreign_owner_rows_cannot_change_a_collection_signatures_policy_scope() {
    run(async {
        let db = database_with(false, true).await;
        document(&db, false).await;
        let signature = held(&db)
            .await
            .into_iter()
            .find_map(|(_, bytes)| {
                let block = Block::from_dag_cbor(&bytes).ok()?;
                matches!(block.delta, defra_core::block::CrdtDelta::Collection(_))
                    .then_some(block.signature)
                    .flatten()
            })
            .expect("a signed collection block");
        db.add_collection(&RequestContext::ambient(), "type Other { body: String }")
            .await
            .unwrap();
        let mut other = Document::new(db.get_collection("Other").unwrap().unwrap().schema_arc());
        other.set("body", "another scope").unwrap();
        let other = AutoCommitMutator::new(db.clone())
            .create("Other", other)
            .await
            .unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        for owner in db::docid::map::get_doc_ids_for_block(&systemstore, &signature.to_string())
            .await
            .unwrap()
        {
            db::docid::map::delete_block_doc_id_mapping(
                &systemstore,
                &signature.to_string(),
                &owner,
            )
            .await
            .unwrap();
        }
        db::docid::map::set_block_doc_id_mapping(
            &systemstore,
            &signature.to_string(),
            &other.doc_id.to_string(),
        )
        .await
        .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();
        let classifier = defra_p2p_adapter::DbBlockClassifier::new(db.clone());
        assert!(matches!(
            classifier.classify_indexed(&signature).await,
            Some(p2p::access::BlockClass::Deny)
        ));
        fetch(db, AccessMode::Controlled, &[signature], false).await;
    });
}
