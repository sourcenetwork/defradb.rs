use cid::Cid;
use datastore::NamespaceView;
use datastore::SharedTxn;
use db::block::builder::*;
use defra_core::block::Block;
use document::Document;
use document::NormalValue;
use rapidhash::RapidHashSet;
use storage::corekv::Store;
use storage::namespace::Namespace;
use storage::RegolithStore;

async fn block(blockstore: &NamespaceView, cid: &Cid) -> Block {
    let bytes = blockstore
        .get(&cid.to_bytes())
        .await
        .unwrap()
        .expect("block stored");
    Block::from_dag_cbor(&bytes).unwrap()
}

#[test]
fn field_priority_is_independent_of_sibling_updates() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let txn = store.new_txn(false).await.unwrap();
        let shared = SharedTxn::new(txn, storage::Crdts::default());
        let blockstore = NamespaceView::new(shared.clone(), Namespace::Blockstore);
        let headstore = NamespaceView::new(shared, Namespace::Headstore);
        let identity = DocRef::new(1, 1);

        let mut doc = Document::new(crate::common::schema::open_collection(&["a", "b"]));
        doc.set("a", NormalValue::Int(1)).unwrap();
        doc.set("b", NormalValue::Int(1)).unwrap();
        let created = write_document_blocks(
            &blockstore,
            &headstore,
            &doc,
            &crate::common::schema::version("schema-v1"),
            identity,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        doc.set_id(document::DocID::from_string(&created.doc_id).unwrap());

        doc.set("a", NormalValue::Int(2)).unwrap();
        write_document_blocks(
            &blockstore,
            &headstore,
            &doc,
            &crate::common::schema::version("schema-v1"),
            identity,
            Some(&RapidHashSet::from_iter(["a".to_string()])),
            None,
            None,
            None,
        )
        .await
        .unwrap();

        doc.set("b", NormalValue::Int(2)).unwrap();
        let updated = write_document_blocks(
            &blockstore,
            &headstore,
            &doc,
            &crate::common::schema::version("schema-v1"),
            identity,
            Some(&RapidHashSet::from_iter(["b".to_string()])),
            None,
            None,
            None,
        )
        .await
        .unwrap();

        assert_eq!(
            block(&blockstore, &updated.field_cids[0])
                .await
                .delta
                .priority(),
            2
        );
        assert_eq!(block(&blockstore, &updated.cid).await.delta.priority(), 3);
    })
    .unwrap()
}

/// A live tip at the reserved priority `u64::MAX` has no successor: an update
/// is refused and the document's heads are left exactly as they were, rather
/// than wrapping or panicking.
#[test]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn legacy_exhausted_head_refuses_an_update_and_keeps_its_heads() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let shared = SharedTxn::new(
            store.new_txn(false).await.unwrap(),
            storage::Crdts::default(),
        );
        let blockstore = NamespaceView::new(shared.clone(), Namespace::Blockstore);
        let headstore = NamespaceView::new(shared, Namespace::Headstore);
        let identity = DocRef::new(1, 1);

        let mut doc = Document::new(crate::common::schema::open_collection(&["name"]));
        doc.set("name", NormalValue::String("Alice".to_string()))
            .unwrap();
        let created = write_document_blocks(
            &blockstore,
            &headstore,
            &doc,
            &crate::common::schema::version("v1"),
            identity,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        // A peer that wrote before the bound existed left a live tip at the
        // reserved height.
        let exhausted = defra_core::block::generate_cid_from_bytes(b"legacy").unwrap();
        let mut write = storage::merge::head_set::Write::default();
        write.add(
            &db::block::heads::document::name("name", &exhausted),
            u64::MAX,
        );
        db::block::heads::document::commit(&headstore, identity.doc_short_id, &write, None)
            .await
            .unwrap();
        let seeded = db::block::heads::document::load(&headstore, identity.doc_short_id)
            .await
            .unwrap();
        let before: Vec<_> = seeded.live().collect();

        doc.set_id(document::DocID::from_string(&created.doc_id).unwrap());
        doc.set("name", NormalValue::String("Bob".to_string()))
            .unwrap();
        let changed = RapidHashSet::from_iter(["name".to_string()]);
        let refused = write_document_blocks(
            &blockstore,
            &headstore,
            &doc,
            &crate::common::schema::version("v1"),
            identity,
            Some(&changed),
            None,
            None,
            None,
        )
        .await;
        assert!(refused.is_err(), "an exhausted head has no successor");

        let settled = db::block::heads::document::load(&headstore, identity.doc_short_id)
            .await
            .unwrap();
        let after: Vec<_> = settled.live().collect();
        assert_eq!(before, after);
    })
    .unwrap()
}
