use super::*;
use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use defra_core::merge::{BlockMetadata, MergeHandler};
use p2p::access::{BlockClass, BlockClassifier as _};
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

fn signing_context() -> RequestContext {
    let key = crypto::generate_ed25519().unwrap();
    let public = key.public_key();
    RequestContext::default().with_signing(Some(SigningConfig {
        key_type: SigningKeyType::Ed25519,
        private_key_bytes: key.raw_owned(),
        public_key_bytes: public.raw_owned(),
        public_key_hex: hex::encode(public.raw()),
        remote_signer: None,
        signing_authorization: None,
    }))
}

async fn signed_document(
    db: &Arc<DB>,
    context: &RequestContext,
    frozen: &str,
) -> query::mutator::CreateResult {
    let mut doc = Document::new(db.get_collection("User").unwrap().unwrap().schema_arc());
    doc.set("name", "shared").unwrap();
    doc.set("frozen", frozen).unwrap();
    let mutator = AutoCommitMutator::new(db.clone());
    let prepared = mutator
        .prepare_write_as(context, "User", doc, None)
        .await
        .unwrap();
    mutator.create_as(context, "User", prepared).await.unwrap()
}

#[test]
#[mantra_macros::req_test("defra.purge.history")]
fn shared_signature_classification_follows_its_surviving_owner() {
    run(async {
        let db = database(false).await;
        let context = signing_context();
        let alice = signed_document(&db, &context, "alice").await;
        let carol = signed_document(&db, &context, "carol").await;
        let alice_id = alice.doc_id.to_string();
        let carol_id = carol.doc_id.to_string();

        let held = held(&db).await;
        let txn = db.new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let mut shared = None;
        let mut alice_only = None;
        for (block_cid, data) in &held {
            let Ok(block) = Block::from_dag_cbor(data) else {
                continue;
            };
            let Some(signature) = block.signature else {
                continue;
            };
            let owners =
                db::docid::map::get_doc_ids_for_block(&systemstore, &signature.to_string())
                    .await
                    .unwrap();
            if owners.len() == 2 && owners.contains(&alice_id) && owners.contains(&carol_id) {
                shared = Some((*block_cid, signature));
            } else if owners == [alice_id.clone()] {
                alice_only = Some((*block_cid, signature));
            }
        }
        drop(systemstore);
        txn.discard().unwrap();
        let (_, shared_signature) = shared.expect("a signed field block shared by both docs");
        let (_, removed_signature) = alice_only.expect("a signed block owned only by Alice");

        let blockstore = DefraBlockstore::new(db.store().clone(), false);
        let shared_bytes = blockstore
            .get(&shared_signature)
            .await
            .unwrap()
            .expect("shared signature is stored");
        let removed_bytes = blockstore
            .get(&removed_signature)
            .await
            .unwrap()
            .expect("Alice's signature is stored");
        let classifier = defra_p2p_adapter::DbBlockClassifier::new(db.clone());
        assert!(matches!(
            classifier.classify_indexed(&shared_signature).await,
            Some(BlockClass::Data(meta)) if meta.doc_ids.len() == 2
        ));
        assert!(matches!(
            classifier.classify_indexed(&removed_signature).await,
            Some(BlockClass::Data(meta)) if meta.doc_ids == [alice_id]
        ));

        db.purge_by_doc_ids("User", &[alice.doc_id], None)
            .await
            .unwrap();
        assert_eq!(blockstore.get(&removed_signature).await.unwrap(), None);
        assert!(blockstore.get(&shared_signature).await.unwrap().is_some());
        assert!(matches!(
            classifier.classify_indexed(&shared_signature).await,
            Some(BlockClass::Data(meta)) if meta.doc_ids == [carol_id]
        ));
        assert!(matches!(
            classifier
                .classify(&removed_signature, &removed_bytes)
                .await,
            BlockClass::Deny
        ));

        db.purge_by_doc_ids("User", &[carol.doc_id], None)
            .await
            .unwrap();
        assert_eq!(blockstore.get(&shared_signature).await.unwrap(), None);
        assert!(matches!(
            classifier.classify(&shared_signature, &shared_bytes).await,
            BlockClass::Deny
        ));
    });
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
    run(async { local_delete(false).await });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only.lifecycle")]
fn local_batch_delete_removes_history_and_recreation_has_no_dead_heads() {
    run(async { local_delete(true).await });
}

/// Deletes the local collection by name, or through the batch path GraphQL,
/// HTTP and the CLI use, and checks no history survives either way.
async fn local_delete(by_batch: bool) {
    let delete = |db: Arc<DB>| async move {
        if by_batch {
            db.delete_collections(vec!["User".to_owned()], false).await
        } else {
            db.delete_collection("User").await
        }
    };
    {
        let db = database_with(true, true).await;
        let created = document(&db, true).await;
        let before = held(&db).await;
        without_deny_markers(&db, &before).await;
        let short_id = db
            .get_collection("User")
            .unwrap()
            .unwrap()
            .schema()
            .resolved_root_id();
        let error = delete(db.clone()).await.unwrap_err().to_string();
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
        delete(db.clone()).await.unwrap();
        assert!(held(&db).await.is_empty());
        {
            use storage::corekv::Key as _;
            let txn = db.new_txn(true).await.unwrap();
            let systemstore = txn.systemstore().unwrap();
            for (cid, _) in &before {
                assert!(
                    db::block::attribution::is_denied(&systemstore, cid)
                        .await
                        .unwrap(),
                    "deleted history {cid} is denied"
                );
            }
            assert!(
                txn.headstore()
                    .unwrap()
                    .get(&storage::keys::HeadstoreColSetKey::new(short_id).bytes())
                    .await
                    .unwrap()
                    .is_none(),
                "the collection head set is gone"
            );
        }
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
    }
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
