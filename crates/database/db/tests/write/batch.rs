use crate::common::fixture::make_test_db_with_bus;
use crate::common::schema::{test_collection, TEST_COLLECTION_SDL};
use db::write::autocommit::batch::*;
use document::Document;
use document::NormalValue;
use events::EventName;
use query::mutator::DocMutator;
use query::mutator::MutationBatchController;
use std::sync::Arc;
use storage::corekv::Key;

const BRANCHABLE_TEST_COLLECTION_SDL: &str = "type TestBranchable @branchable { x: Int }";

async fn relation_schema(db: &Arc<db::DB>) -> schema::CollectionVersion {
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type Book { title: String author: Author @primary } type Author { values: JSON book: Book }",
    )
    .await
    .unwrap();
    // SDL normally puts the register on _authorID, not on the relation itself.
    let mut book = db.get_collection("Book").unwrap().unwrap().schema().clone();
    let author = book.fields.iter_mut().find(|f| f.name == "author").unwrap();
    author.crdt_type = schema::CType::LwwRegister;
    let txn = db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .set(
            &storage::keys::systemstore::CollectionKey::new(&book.version_id).bytes(),
            &serde_json::to_vec(&book).unwrap(),
        )
        .await
        .unwrap();
    txn.commit().await.unwrap();
    let _ = db.add_collection_to_cache(book.clone()).await.unwrap();
    book
}

#[test]
fn batch_rejects_invalid_relation_before_reserving_create_identity() {
    workers::block_on(async {
        let (db, _bus) = make_test_db_with_bus().await;
        let mut doc = Document::new(relation_schema(&db).await);
        doc.set(
            "author",
            NormalValue::Json(serde_json::json!({"values": {"name": "Ada"}})),
        )
        .unwrap();
        let single = db::AutoCommitMutator::new(db.clone());
        let error = single
            .create("Book", doc.clone())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Field 'author' has incompatible type"),
            "{error}"
        );

        let txn = db.new_txn(false).await.unwrap();
        let batch = BatchMutator::new(db.clone(), Arc::new(txn)).await;
        // A second attempt must see the same value error, not a duplicate
        // document left behind by the first rejected create.
        for _ in 0..2 {
            let rejected = batch.create("Book", doc.clone()).await.unwrap_err();
            assert_eq!(rejected.to_string(), error);
        }
    })
    .unwrap()
}

#[test]
fn rejected_register_state_never_claims_the_create_identity() {
    workers::block_on(async {
        let (db, _bus) = make_test_db_with_bus().await;
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Item { xs: [Float32] }",
        )
        .await
        .unwrap();
        let mut doc = Document::new(db.require_collection("Item").unwrap().schema_arc());
        doc.set(
            "xs",
            NormalValue::NillableFloat32ElementArray(vec![None, Some(f32::INFINITY)]),
        )
        .unwrap();

        let batch = BatchMutator::new(db.clone(), Arc::new(db.new_txn(false).await.unwrap())).await;
        for _ in 0..2 {
            let error = batch
                .create("Item", doc.clone())
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("invalid LWW state"), "{error}");
        }
        batch.commit().await.unwrap();

        let explicit = db::DbDocMutator::new(db.clone(), db.new_txn(false).await.unwrap());
        for _ in 0..2 {
            let error = explicit
                .create("Item", doc.clone())
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("invalid LWW state"), "{error}");
        }
        explicit.take_txn().await.unwrap().commit().await.unwrap();
        let error = db::AutoCommitMutator::new(db)
            .create("Item", doc)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("invalid LWW state"), "{error}");
    })
    .unwrap();
}

#[test]
fn batch_and_single_writes_agree_on_relation_values() {
    workers::block_on(async {
        let (db, _bus) = make_test_db_with_bus().await;
        let book = Arc::new(relation_schema(&db).await);
        let mut nested = Document::new(db.get_collection("Author").unwrap().unwrap().schema_arc());
        let values = serde_json::json!({"name": "Ada"});
        nested
            .set("values", NormalValue::Json(values.clone()))
            .unwrap();
        let single = db::AutoCommitMutator::new(db.clone());
        let author = NormalValue::String(document::DocID::new_v0_from_seed("Ada").to_string());
        for batched in [false, true] {
            let mut doc = Document::new(book.clone());
            doc.set("title", if batched { "Batch" } else { "Single" })
                .unwrap();
            doc.set("author", author.clone()).unwrap();
            let batch = if batched {
                let txn = db.new_txn(false).await.unwrap();
                Some(BatchMutator::new(db.clone(), Arc::new(txn)).await)
            } else {
                None
            };
            let writer: &dyn DocMutator = match &batch {
                Some(batch) => batch,
                None => &single,
            };
            let created = writer.create("Book", doc).await.unwrap();
            let mut stored = writer
                .get_for_update("Book", &created.doc_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.get("author"), Some(&author));
            let modified = || std::iter::once("author".to_string()).collect();
            stored
                .set(
                    "author",
                    NormalValue::Json(serde_json::json!({"values": {}})),
                )
                .unwrap();
            let error = writer
                .update("Book", stored.clone(), modified())
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Field 'author' has incompatible type"),
                "{error}"
            );
            stored.set("author", NormalValue::Null).unwrap();
            writer
                .update("Book", stored.clone(), modified())
                .await
                .unwrap();
            let cleared = writer
                .get_for_update("Book", &created.doc_id)
                .await
                .unwrap()
                .unwrap();
            assert!(cleared.get("author").is_none_or(NormalValue::is_nil));
            stored
                .set("author", NormalValue::Document(Box::new(nested.clone())))
                .unwrap();
            writer.update("Book", stored, modified()).await.unwrap();
            if let Some(batch) = batch {
                batch.commit().await.unwrap();
            }
            let stored = single
                .get_for_update("Book", &created.doc_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                stored.get("author"),
                Some(&NormalValue::Json(serde_json::json!({"values": values})))
            );
        }
    })
    .unwrap()
}

#[test]
fn batch_create_publishes_event_on_commit() {
    workers::block_on(async {
        let (db, bus) = make_test_db_with_bus().await;
        db.add_collection(&defra_core::RequestContext::ambient(), TEST_COLLECTION_SDL)
            .await
            .expect("schema");

        let mut sub = bus.subscribe(&[EventName::Update]);

        let txn = db.new_txn(false).await.expect("new_txn");
        let mutator = BatchMutator::new(Arc::clone(&db), Arc::new(txn)).await;

        let doc = Document::from_json_str(r#"{"x": 1}"#, test_collection()).expect("doc");
        let result = mutator.create("TestDoc", doc).await.expect("create");

        // Before commit: no event should have fired
        assert!(
            sub.try_recv().is_err(),
            "no event should fire before commit"
        );

        mutator.commit().await.expect("commit");

        // After commit: one Update event arrives
        let msg = workers::timeout(std::time::Duration::from_secs(1), sub.recv())
            .await
            .expect("event arrived within timeout")
            .expect("subscription not closed");

        let update = msg.as_update().expect("expected Update message");
        assert_eq!(update.doc_id, result.doc_id.to_string());
        assert_ne!(update.cid, cid::Cid::default(), "cid should be populated");
        assert!(
            !update.block.is_empty(),
            "block bytes should be populated (matches Go's sendUpdate)"
        );
    })
    .unwrap()
}

#[test]
fn batch_create_registers_external_acp_before_ordered_event() {
    workers::block_on(async {
        let (db, bus) = make_test_db_with_bus().await;
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type TestDoc @policy(id: "policy1", resource: "test-docs") { x: Int }"#,
        )
        .await
        .expect("schema");

        let acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::LocalDocumentACP::new(Arc::new(
            acp::MemoryAcpStore::new(),
        )));
        let txn = db.new_txn(false).await.expect("new_txn");
        let mutator = Arc::new(BatchMutator::new(Arc::clone(&db), Arc::new(txn)).await);
        // The database gates a non-transactional provider itself.
        mutator.set_document_acp(acp.clone());
        let mut sub = bus.subscribe(&[EventName::Update]);
        let owner = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
        let result = defra_core::signing::scope_broadcast_creator_did(
            Some(owner.to_string()),
            mutator.create(
                "TestDoc",
                Document::from_json_str(r#"{"x": 1}"#, test_collection()).expect("doc"),
            ),
        )
        .await
        .expect("create");

        let commit = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move { mutator.commit().await },
        )
        .unwrap();
        let message = workers::timeout(std::time::Duration::from_secs(1), sub.recv())
            .await
            .expect("event arrived within timeout")
            .expect("subscription not closed");
        let doc_id = message.as_update().expect("update").doc_id.clone();
        assert_eq!(doc_id, result.doc_id.to_string());
        assert!(acp
            .is_doc_registered("policy1", "test-docs", &doc_id)
            .await
            .expect("registration check at event delivery"));
        commit.await.expect("commit task").expect("commit");
    })
    .unwrap()
}

#[test]
fn batch_delete_missing_doc_publishes_no_event_and_writes_no_block() {
    workers::block_on(async {
        // DeleteNode treats existed==false as a no-op; the mutator must not
        // create a tombstone commit or fire an Update event for a missing doc.
        let (db, bus) = make_test_db_with_bus().await;
        db.add_collection(&defra_core::RequestContext::ambient(), TEST_COLLECTION_SDL)
            .await
            .expect("schema");

        let mut sub = bus.subscribe(&[EventName::Update]);

        let txn = db.new_txn(false).await.expect("new_txn");
        let mutator = BatchMutator::new(Arc::clone(&db), Arc::new(txn)).await;

        let missing_doc_id = document::DocID::new_v0_from_seed("missing-doc");

        let result = mutator
            .delete("TestDoc", &missing_doc_id)
            .await
            .expect("delete should succeed even on missing doc");
        assert!(!result.existed, "doc should not have existed");

        mutator.commit().await.expect("commit");

        workers::delay(std::time::Duration::from_millis(50))
            .unwrap()
            .await
            .unwrap();
        assert!(
            sub.try_recv().is_err(),
            "deleting a non-existent doc should not publish an Update event"
        );
    })
    .unwrap()
}

#[test]
fn batch_delete_branchable_surfaces_collection_block_for_broadcast() {
    workers::block_on(async {
        // Go emits two updates for branchable deletes: the document composite
        // block AND the collection head block. DeleteResult must surface the
        // collection block so BroadcastMutator can re-broadcast it (matches
        // create/update's broadcast_cid/broadcast_block plumbing).
        let (db, _bus) = make_test_db_with_bus().await;
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            BRANCHABLE_TEST_COLLECTION_SDL,
        )
        .await
        .expect("schema");

        let txn = db.new_txn(false).await.expect("new_txn");
        let mutator = BatchMutator::new(Arc::clone(&db), Arc::new(txn)).await;

        let doc = Document::from_json_str(r#"{"x": 1}"#, test_collection()).expect("doc");
        let create_result = mutator.create("TestBranchable", doc).await.expect("create");
        let doc_id = create_result.doc_id.clone();

        let delete_result = mutator
            .delete("TestBranchable", &doc_id)
            .await
            .expect("delete");

        assert!(delete_result.existed, "doc should have existed");
        assert!(
            delete_result.commit_cid.is_some(),
            "composite delete cid should be set"
        );
        assert!(
            delete_result.commit_block.is_some(),
            "composite delete block should be set"
        );
        assert!(
            delete_result.broadcast_cid.is_some(),
            "branchable collection cid should be surfaced for broadcast"
        );
        assert!(
            delete_result
                .broadcast_block
                .as_ref()
                .map(|b| !b.is_empty())
                .unwrap_or(false),
            "branchable collection block bytes should be surfaced for broadcast"
        );
        assert_ne!(
            delete_result.commit_cid, delete_result.broadcast_cid,
            "collection head cid must differ from the document composite cid"
        );

        mutator.commit().await.expect("commit");
    })
    .unwrap()
}
