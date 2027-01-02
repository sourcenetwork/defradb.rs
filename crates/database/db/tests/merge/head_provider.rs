use cid::Cid;
use db::merge::head_provider::*;
use db::AutoCommitMutator;
use db::DB;
use defra_core::block::generate_cid_from_bytes;
use defra_core::Block;
use defra_core::CompositeDeltaPayload;
use defra_core::CrdtDelta;
use document::Document;
use p2p::sync::DocumentHeadProvider;
use query::mutator::DocMutator;
use std::sync::Arc;
use storage::corekv::Key;
use storage::keys::headstore::HeadstorePriorityKey;
use storage::RegolithStore;

/// Drop a composite head from the document's head set, as a store missing its
/// head index would be.
async fn remove_composite_head(headstore: &datastore::NamespaceView, doc_short_id: u64, cid: Cid) {
    let mut write = storage::merge::head_set::Write::default();
    write.supersede(&db::block::heads::document::name("C", &cid));
    db::block::heads::document::commit(headstore, doc_short_id, &write, None)
        .await
        .unwrap();
}

#[test]
fn batch_create_docs_expose_composite_heads() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Transcript { body: String idx: Int }",
        )
        .await
        .unwrap();

        let mutator = AutoCommitMutator::new(db.clone());
        let docs = vec![
            make_transcript(&db, "first", 1),
            make_transcript(&db, "second", 2),
            make_transcript(&db, "third", 3),
        ];
        let results = mutator.create_many("Transcript", docs).await.unwrap();
        assert_eq!(results.len(), 3);

        let provider = DbHeadProvider::new(db);
        for result in results {
            let doc_id = result.doc_id.to_string();
            let heads = provider.get_document_heads(&doc_id).await.unwrap();
            assert!(
                !heads.is_empty(),
                "expected composite heads for batch-created doc {}",
                doc_id
            );
        }
    })
    .unwrap()
}

#[test]
fn falls_back_to_priority_index_when_composite_head_entry_is_missing() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Transcript { body: String idx: Int }",
        )
        .await
        .unwrap();

        let mutator = AutoCommitMutator::new(db.clone());
        let result = mutator
            .create_many("Transcript", vec![make_transcript(&db, "first", 1)])
            .await
            .unwrap()
            .pop()
            .unwrap();
        let doc_id = result.doc_id.to_string();
        let commit_cid = result.commit_cid.expect("commit cid");
        let doc_short_id = doc_short_id_for(&db, &doc_id).await;

        let txn = db.new_txn(false).await.unwrap();
        remove_composite_head(&txn.headstore().unwrap(), doc_short_id, commit_cid).await;
        txn.commit().await.unwrap();

        let provider = DbHeadProvider::new(db);
        let heads = provider.get_document_heads(&doc_id).await.unwrap();
        assert_eq!(heads, vec![commit_cid]);
    })
    .unwrap()
}

#[test]
fn falls_back_to_blockstore_scan_when_head_indexes_are_missing() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Transcript { body: String idx: Int }",
        )
        .await
        .unwrap();

        let mutator = AutoCommitMutator::new(db.clone());
        let result = mutator
            .create_many("Transcript", vec![make_transcript(&db, "first", 1)])
            .await
            .unwrap()
            .pop()
            .unwrap();
        let doc_id = result.doc_id.to_string();
        let commit_cid = result.commit_cid.expect("commit cid");
        let commit_block = result.commit_block.expect("commit block");
        let priority = Block::from_dag_cbor(&commit_block)
            .expect("decode commit block")
            .delta
            .priority();
        let doc_short_id = doc_short_id_for(&db, &doc_id).await;

        let txn = db.new_txn(false).await.unwrap();
        remove_composite_head(&txn.headstore().unwrap(), doc_short_id, commit_cid).await;
        txn.headstore()
            .unwrap()
            .delete(&HeadstorePriorityKey::new(doc_short_id, priority, commit_cid).bytes())
            .await
            .unwrap();
        txn.commit().await.unwrap();

        let provider = DbHeadProvider::new(db);
        let heads = provider.get_document_heads(&doc_id).await.unwrap();
        assert_eq!(heads, vec![commit_cid]);
    })
    .unwrap()
}

#[test]
fn falls_back_to_ownership_index_when_head_indexes_are_missing() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());

        let block = Block::new_with_options(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema-v1".to_string(),
                priority: 7,
                status: 1,
            }),
            vec![],
            vec![],
            None,
            None,
        );
        let block_bytes = block.to_dag_cbor().unwrap();
        let cid = generate_cid_from_bytes(&block_bytes).unwrap();
        let doc_id = db::block::builder::derive_doc_id(&cid);

        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&cid.to_bytes(), &block_bytes)
            .await
            .unwrap();
        {
            let systemstore = txn.systemstore().unwrap();
            let short_id = db.next_doc_short_id().await.unwrap();
            db::docid::map::set_doc_id_mapping(&systemstore, 1, short_id, &doc_id)
                .await
                .unwrap();
            db::docid::map::set_block_doc_id_mapping(&systemstore, &cid.to_string(), &doc_id)
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        let provider = DbHeadProvider::new(db);
        let heads = provider.get_document_heads(&doc_id).await.unwrap();
        assert_eq!(heads, vec![cid]);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn local_only_documents_have_no_document_heads() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type LocalTranscript @local { body: String }",
        )
        .await
        .unwrap();

        let mutator = AutoCommitMutator::new(db.clone());
        let schema = db
            .get_collection("LocalTranscript")
            .unwrap()
            .unwrap()
            .schema_arc();
        let mut doc = Document::new(schema);
        doc.set("body", "private".to_string()).unwrap();
        let result = mutator.create("LocalTranscript", doc).await.unwrap();

        let provider = DbHeadProvider::new(db);
        let heads = provider
            .get_document_heads(&result.doc_id.to_string())
            .await
            .unwrap();
        assert!(heads.is_empty());
    })
    .unwrap()
}

/// A handle whose catalog does not hold the collection reads the flag from
/// the stored definition instead of taking the documents for shared ones.
#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn an_uncached_local_only_collection_exposes_no_document_heads() {
    workers::block_on(async {
        for (sdl, name, local) in [
            ("type Private @local { body: String }", "Private", true),
            ("type Shared { body: String }", "Shared", false),
        ] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let db = Arc::new(DB::from_arc(store.clone()).unwrap());
            db.add_collection(&defra_core::RequestContext::ambient(), sdl)
                .await
                .unwrap();
            let collection = db.get_collection(name).unwrap().unwrap();
            let mut doc = Document::new(collection.schema_arc());
            doc.set("body", "private".to_string()).unwrap();
            let created = AutoCommitMutator::new(db).create(name, doc).await.unwrap();

            let uncached = Arc::new(DB::from_arc(store).unwrap());
            assert!(uncached
                .find_collection_by_id(collection.collection_id())
                .unwrap()
                .is_none());
            let heads = DbHeadProvider::new(uncached)
                .get_document_heads(&created.doc_id.to_string())
                .await
                .unwrap();
            assert_eq!(heads.is_empty(), local, "{name}: {heads:?}");
        }
    })
    .unwrap()
}

async fn doc_short_id_for(db: &Arc<DB>, doc_id: &str) -> u64 {
    let txn = db.new_txn(true).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    db::docid::map::get_doc_ref(&systemstore, doc_id)
        .await
        .unwrap()
        .expect("doc mapping")
        .doc_short_id
}

fn make_transcript(db: &Arc<DB>, body: &str, idx: i64) -> Document {
    let transcript = db
        .get_collection("Transcript")
        .unwrap()
        .unwrap()
        .schema_arc();
    let mut doc = Document::new(transcript);
    doc.set("body", body.to_string()).unwrap();
    doc.set("idx", idx).unwrap();
    doc
}
