use super::{
    extract_created_doc_id, install_one_way_replicator, test_p2p_config, wait_for_listen_addr,
    wait_for_user_age, Node,
};

#[test]
fn a_fresh_peer_recovers_a_pruned_document_through_pinc() {
    super::init_tracing();
    edge::testing::edge()
        .block_on(Box::pin(recover_pruned_document(false, false, false)))
        .unwrap();
}

#[test]
fn a_fresh_peer_recovers_a_pruned_proof_profile_document_through_pinc() {
    super::init_tracing();
    edge::testing::edge()
        .block_on(Box::pin(recover_pruned_document(true, false, false)))
        .unwrap();
}

#[test]
fn a_fresh_peer_recovers_a_pruned_branchable_collection_through_pinc() {
    super::init_tracing();
    edge::testing::edge()
        .block_on(Box::pin(recover_pruned_document(true, true, false)))
        .unwrap();
}

#[test]
fn a_fresh_peer_recovers_branchable_history_after_successive_cuts() {
    super::init_tracing();
    edge::testing::edge()
        .block_on(Box::pin(recover_pruned_document(true, true, true)))
        .unwrap();
}

async fn recover_pruned_document(proof_history: bool, branchable: bool, successive: bool) {
    use db::block::compaction::{
        Checkpoint, CheckpointEvidence, CheckpointVerifier, CollectionTombstoneWatermark,
        CompactionAuthority, CompactionSlice, FinalizedTombstone, SliceLimits,
    };

    struct TestAuthority;

    #[async_trait::async_trait]
    impl CompactionAuthority for TestAuthority {
        async fn authorize(
            &self,
            _: &cid::Cid,
            _: &[cid::Cid],
            summary: &[u8],
            _: &CompactionSlice,
        ) -> db::Result<CheckpointEvidence> {
            Ok(CheckpointEvidence::AuthoritySigned(summary.to_vec()))
        }
    }

    impl CheckpointVerifier for TestAuthority {
        fn verify(&self, checkpoint: &Checkpoint) -> db::Result<()> {
            if checkpoint.evidence
                == CheckpointEvidence::AuthoritySigned(checkpoint.state_summary.clone())
            {
                return Ok(());
            }
            Err(db::Error::Other("unexpected checkpoint evidence".into()))
        }
    }

    let sender = Node::builder()
        .with_pinc(test_p2p_config())
        .with_checkpoint_verifier(std::sync::Arc::new(TestAuthority))
        .build()
        .await
        .unwrap();
    let receiver = Node::builder()
        .with_pinc(test_p2p_config())
        .with_checkpoint_verifier(std::sync::Arc::new(TestAuthority))
        .build()
        .await
        .unwrap();

    let directive = if proof_history { "@proofHistory" } else { "" };
    let history = if branchable { "@branchable" } else { "" };
    let index = if successive { "@index" } else { "" };
    let schema = format!("type User {directive} {history} {{ name: String age: Int {index} }}");
    for node in [&sender, &receiver] {
        node.add_collection(&schema).await.unwrap();
    }
    let response = sender
        .execute(r#"mutation { add_User(input: {name: "Alice", age: 30}) { _docID } }"#)
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let doc_id = extract_created_doc_id(&response, "add_User");

    let db = sender.database();
    async fn collection_head(node: &Node) -> cid::Cid {
        let db = node.database();
        let collection = db.get_collection("User").unwrap().unwrap();
        let txn = db.new_txn(true).await.unwrap();
        let heads = db::block::heads::live_collection_heads(
            &txn.headstore().unwrap(),
            collection.resolved_root_id(),
        )
        .await
        .unwrap();
        assert_eq!(heads.live.len(), 1);
        heads.live[0]
    }
    let first_wrapper = if branchable {
        Some(collection_head(&sender).await)
    } else {
        None
    };
    let initial = db::block::reader::read_latest_composite_block(db.as_ref(), &doc_id)
        .await
        .unwrap()
        .cid;
    let expected_profile = if proof_history {
        defra_core::block::BlockCidProfile::Blake2s256
    } else {
        defra_core::block::BlockCidProfile::Sha2_256
    };
    assert_eq!(initial.hash().code(), expected_profile.multihash_code());
    for age in [31, 32] {
        let response = sender.execute(&format!(
            r#"mutation {{ update_User(docID: "{doc_id}", input: {{age: {age}}}) {{ _docID }} }}"#,
        )).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
    }
    let cut = db::block::reader::read_latest_composite_block(db.as_ref(), &doc_id)
        .await
        .unwrap()
        .cid;
    let snapshot = db
        .export_lww_checkpoint_snapshot("User", &doc_id, cut)
        .await
        .unwrap();
    let limits = SliceLimits {
        blocks: 64,
        bytes: 64 * 1024,
    };
    let doc_short_id = {
        let txn = db.new_txn(true).await.unwrap();
        db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id)
            .await
            .unwrap()
            .unwrap()
            .doc_short_id
    };
    let checkpoints = sender.checkpoint_store().unwrap();
    checkpoints
        .certify(&TestAuthority, cut, &[], limits, snapshot.encode().unwrap())
        .await
        .unwrap();
    checkpoints
        .activate_document_checkpoint(&cut, doc_short_id, limits)
        .await
        .unwrap();
    assert!(
        checkpoints
            .prune_compacted(doc_short_id, limits)
            .await
            .unwrap()
            > 0
    );
    assert!(db
        .compaction_checkpoint_for_block(&initial)
        .await
        .unwrap()
        .is_some());

    let newest_cut = if successive {
        async fn restore_from(
            source: &Node,
            target: &Node,
            doc_id: &str,
            missing: cid::Cid,
            limits: SliceLimits,
        ) -> db::Result<cid::Cid> {
            let source = source.database();
            let (cut, evidence) = source
                .compaction_checkpoint_for_block(&missing)
                .await?
                .ok_or_else(|| {
                    db::Error::Other("source did not prune the expected block".into())
                })?;
            let checkpoints = target.checkpoint_store().unwrap();
            checkpoints
                .stage_car_checkpoint(
                    &missing,
                    &p2p::sync::car::CarCheckpoint {
                        missing,
                        cut,
                        evidence,
                    },
                )
                .await?;
            checkpoints
                .recover_staged_lww(
                    "User",
                    doc_id,
                    &missing,
                    &cut,
                    limits,
                    |cid, _| async move {
                        let txn = source.new_txn(true).await?;
                        txn.blockstore()?
                            .get(&cid.to_bytes())
                            .await?
                            .ok_or_else(|| {
                                db::Error::Other("source does not hold a certified head".into())
                            })
                    },
                )
                .await?;
            Ok(cut)
        }
        let mut replicas = Vec::new();
        for _ in 0..2 {
            let replica = Box::pin(
                Node::builder()
                    .with_checkpoint_verifier(std::sync::Arc::new(TestAuthority))
                    .build(),
            )
            .await
            .unwrap();
            replica.add_collection(&schema).await.unwrap();
            assert_eq!(
                restore_from(&sender, &replica, &doc_id, initial, limits)
                    .await
                    .unwrap(),
                cut
            );
            replicas.push(replica);
        }
        let diverged = &replicas[1];
        let edit = diverged
            .execute(&format!(
                r#"mutation {{ update_User(docID: "{doc_id}", input: {{age: 99}}) {{ _docID }} }}"#,
            ))
            .await;
        assert!(edit.errors.is_empty(), "{:?}", edit.errors);

        let mut retired = None;
        for age in [33, 34] {
            let response = sender
                .execute(&format!(
                    r#"mutation {{ update_User(docID: "{doc_id}", input: {{age: {age}}}) {{ _docID }} }}"#,
                ))
                .await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            if age == 33 {
                retired = Some(
                    db::block::reader::read_latest_composite_block(db, &doc_id)
                        .await
                        .unwrap()
                        .cid,
                );
            }
        }
        let newer = db::block::reader::read_latest_composite_block(db.as_ref(), &doc_id)
            .await
            .unwrap()
            .cid;
        let snapshot = db
            .export_lww_checkpoint_snapshot("User", &doc_id, newer)
            .await
            .unwrap();
        checkpoints
            .certify(
                &TestAuthority,
                newer,
                &[cut],
                limits,
                snapshot.encode().unwrap(),
            )
            .await
            .unwrap();
        checkpoints
            .activate_document_checkpoint(&newer, doc_short_id, limits)
            .await
            .unwrap();
        assert!(
            checkpoints
                .prune_compacted(doc_short_id, limits)
                .await
                .unwrap()
                > 0
        );
        let retired = retired.unwrap();
        let advanced = &replicas[0];
        assert_eq!(
            restore_from(&sender, advanced, &doc_id, retired, limits)
                .await
                .unwrap(),
            newer,
        );
        let updates = advanced
            .execute(
                r#"{ _documentUpdates(collection: "User", after: "0") { entries { docID cid } } }"#,
            )
            .await;
        assert!(updates.errors.is_empty(), "{:?}", updates.errors);
        assert_eq!(
            updates.data.unwrap()["_documentUpdates"]["entries"],
            serde_json::json!([{"docID": doc_id, "cid": newer.to_string()}])
        );
        let refused = restore_from(&sender, diverged, &doc_id, retired, limits)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("would overwrite live history"),
            "{refused}"
        );
        for (replica, age, active) in [(advanced, 34, newer), (diverged, 99, cut)] {
            let response = replica.execute("query { User { age } }").await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert_eq!(response.data.unwrap()["User"][0]["age"], age);
            for (filter, expected) in [
                (32, serde_json::json!([])),
                (age, serde_json::json!([{"age": age}])),
            ] {
                let response = replica
                    .execute(&format!(
                        "{{ User(filter: {{age: {{_eq: {filter}}}}}) {{ age }} }}"
                    ))
                    .await;
                assert!(response.errors.is_empty(), "{:?}", response.errors);
                assert_eq!(response.data.unwrap()["User"], expected);
            }
            let txn = replica.database().new_txn(true).await.unwrap();
            let short = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id)
                .await
                .unwrap()
                .unwrap()
                .doc_short_id;
            assert_eq!(
                replica
                    .checkpoint_store()
                    .unwrap()
                    .active_document_cut(short)
                    .await
                    .unwrap(),
                Some(active)
            );
        }
        for replica in replicas {
            replica.shutdown().await.unwrap();
        }
        newer
    } else {
        cut
    };

    if !branchable {
        install_one_way_replicator(&sender, &receiver, &["User"]).await;
    }
    let response = sender
        .execute(&format!(
            r#"mutation {{ update_User(docID: "{doc_id}", input: {{age: 42}}) {{ _docID }} }}"#,
        ))
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);

    if branchable {
        let sender_addr = wait_for_listen_addr(&sender).await;
        let network = receiver.p2p().unwrap();
        network.connect_peer(&sender_addr).await.unwrap();
        super::wait_for_connected_peer(&receiver).await;
        super::wait_for_connected_peer(&sender).await;
        let collection = db.get_collection("User").unwrap().unwrap();
        network
            .sync_branchable_collection(collection.collection_id())
            .await
            .unwrap();
    }
    wait_for_user_age(&receiver, 42).await;
    let response = receiver.execute("query { User { _docID name age } }").await;
    assert_eq!(
        response.data.unwrap()["User"],
        serde_json::json!([{"_docID": doc_id, "name": "Alice", "age": 42}]),
    );
    let installed = receiver.checkpoint_store().unwrap();
    assert_eq!(
        installed.get(&newest_cut).await.unwrap().unwrap().cut,
        newest_cut
    );
    let replica_doc_short_id = {
        let txn = receiver.database().new_txn(true).await.unwrap();
        assert!(!txn
            .blockstore()
            .unwrap()
            .has(&initial.to_bytes())
            .await
            .unwrap());
        db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id)
            .await
            .unwrap()
            .unwrap()
            .doc_short_id
    };
    assert_eq!(
        installed
            .active_document_cut(replica_doc_short_id)
            .await
            .unwrap(),
        Some(newest_cut)
    );
    if let Some(first_wrapper) = first_wrapper {
        let latest_wrapper = collection_head(&sender).await;
        for replica in [&sender, &receiver] {
            let db = replica.database();
            let txn = db.new_txn(true).await.unwrap();
            let collection = db.get_collection("User").unwrap().unwrap();
            let fetcher = db::read::versioned::VersionedFetcher::new(std::sync::Arc::new(txn));
            let oldest = fetcher
                .get_documents_at_cid(
                    &first_wrapper.to_string(),
                    None,
                    Some(collection.resolved_root_id()),
                    collection.schema_arc(),
                )
                .await;
            assert!(
                matches!(oldest, Err(db::Error::HistoryCompacted { checkpoint, .. })
                    if checkpoint == cut.to_string()),
                "old collection commit must report the checkpoint"
            );
            let latest = fetcher
                .get_documents_at_cid(
                    &latest_wrapper.to_string(),
                    None,
                    Some(collection.resolved_root_id()),
                    collection.schema_arc(),
                )
                .await
                .unwrap();
            assert_eq!(latest.len(), 1);
            assert_eq!(latest[0].get("age"), Some(&document::NormalValue::Int(42)));
        }
        receiver.shutdown().await.unwrap();
        sender.shutdown().await.unwrap();
        return;
    }
    let public_collection = db.get_collection("User").unwrap().unwrap();
    let collection_id = public_collection.collection_id();
    let retired = document::DocID::new_v0_from_seed("retired-on-another-replica");
    let mut predecessor = None;
    for epoch in [1, 3, 5] {
        let summary = CollectionTombstoneWatermark {
            collection_id: collection_id.into(),
            epoch,
            predecessor,
            tombstones: vec![FinalizedTombstone {
                document_id: retired.to_string(),
                deleted_head: cut,
                covered_heads: Vec::new(),
            }],
        }
        .encode()
        .unwrap();
        let checkpoint = Checkpoint {
            cut,
            previous: Vec::new(),
            history_root: [0; 32],
            evidence: CheckpointEvidence::AuthoritySigned(summary.clone()),
            state_summary: summary,
        };
        checkpoints
            .install_collection_watermark(collection_id, &checkpoint)
            .await
            .unwrap();
        predecessor = Some(CollectionTombstoneWatermark::checkpoint_link(&checkpoint));
    }
    let sender_addr = wait_for_listen_addr(&sender).await;
    assert_eq!(
        receiver
            .sync_collection_watermarks(&sender_addr, collection_id, 1)
            .await
            .unwrap(),
        [1],
    );
    assert_eq!(
        receiver
            .sync_collection_watermarks(&sender_addr, collection_id, 1)
            .await
            .unwrap(),
        [3],
    );
    receiver
        .p2p()
        .unwrap()
        .sync_documents(
            "User",
            vec![doc_id, retired.to_string()],
            Some(std::time::Duration::from_secs(5)),
        )
        .await
        .unwrap();
    assert_eq!(
        installed
            .collection_watermark_epoch(collection_id)
            .await
            .unwrap(),
        5,
    );
    assert!(receiver
        .sync_collection_watermarks(&sender_addr, collection_id, 4)
        .await
        .unwrap()
        .is_empty());
    let txn = receiver.database().new_txn(false).await.unwrap();
    assert!(matches!(
        db::docid::map::set_doc_id_mapping(
            &txn.systemstore().unwrap(),
            public_collection.resolved_root_id(),
            42,
            &retired.to_string(),
        )
        .await,
        Err(db::Error::HistoryCompacted { .. })
    ));
    drop(txn);
    for replica in [&sender, &receiver] {
        replica
            .add_collection("type RetiredEntry { title: String }")
            .await
            .unwrap();
    }
    let create = r#"mutation { add_RetiredEntry(input: {title: "stale"}) { _docID } }"#;
    let created = sender.execute(create).await;
    assert!(created.errors.is_empty(), "{:?}", created.errors);
    let stale_id = extract_created_doc_id(&created, "add_RetiredEntry");
    let created = receiver.execute(create).await;
    assert!(created.errors.is_empty(), "{:?}", created.errors);
    assert_eq!(
        extract_created_doc_id(&created, "add_RetiredEntry"),
        stale_id
    );
    let stale_head = db::block::reader::read_latest_composite_block(receiver.database(), &stale_id)
        .await
        .unwrap()
        .cid;
    let deleted = sender
        .execute(&format!(
            r#"mutation {{ delete_RetiredEntry(docID: "{stale_id}") {{ _docID }} }}"#
        ))
        .await;
    assert!(deleted.errors.is_empty(), "{:?}", deleted.errors);
    let entry = db
        .prepare_finalized_tombstone(
            "RetiredEntry",
            &document::DocID::from_string(&stale_id).unwrap(),
            &[stale_head],
            limits,
        )
        .await
        .unwrap();
    let collection = db.get_collection("RetiredEntry").unwrap().unwrap();
    let collection_id = collection.collection_id();
    let cut = entry.deleted_head;
    let mut predecessor = None;
    for (epoch, entry) in [
        (1, entry),
        (
            2,
            FinalizedTombstone {
                document_id: retired.to_string(),
                deleted_head: cut,
                covered_heads: Vec::new(),
            },
        ),
    ] {
        let summary = CollectionTombstoneWatermark {
            collection_id: collection_id.into(),
            epoch,
            predecessor,
            tombstones: vec![entry],
        }
        .encode()
        .unwrap();
        let checkpoint = Checkpoint {
            cut,
            previous: Vec::new(),
            history_root: [0; 32],
            evidence: CheckpointEvidence::AuthoritySigned(summary.clone()),
            state_summary: summary,
        };
        checkpoints
            .install_collection_watermark(collection_id, &checkpoint)
            .await
            .unwrap();
        predecessor = Some(CollectionTombstoneWatermark::checkpoint_link(&checkpoint));
    }

    let query = "query { RetiredEntry { _docID } }";
    assert_eq!(
        receiver.execute(query).await.data.unwrap()["RetiredEntry"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(receiver
        .sync_collection_watermarks(&sender_addr, collection_id, 2)
        .await
        .is_err());
    assert_eq!(
        installed
            .collection_watermark_epoch(collection_id)
            .await
            .unwrap(),
        0,
    );
    install_one_way_replicator(&sender, &receiver, &["User", "RetiredEntry"]).await;
    receiver
        .p2p()
        .unwrap()
        .sync_documents(
            "RetiredEntry",
            vec![stale_id],
            Some(std::time::Duration::from_secs(5)),
        )
        .await
        .unwrap();
    assert_eq!(
        receiver.execute(query).await.data.unwrap()["RetiredEntry"],
        serde_json::json!([])
    );
    assert_eq!(
        installed
            .collection_watermark_epoch(collection_id)
            .await
            .unwrap(),
        2
    );
    sender.shutdown().await.unwrap();
    receiver.shutdown().await.unwrap();
}
