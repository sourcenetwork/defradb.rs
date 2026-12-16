//! Tests for the multi-collection delete orchestrator (Go #4688 parity).

use db::{AutoCommitMutator, DB};
use document::{Document, NormalValue};
use query::DocMutator;
use std::sync::Arc;
use storage::corekv::IterOptions;
use storage::RegolithStore;

const USERS: &str = "type Users { name: String }";
const USERS_AND_BOOKS: &str = "type Users { name: String } type Books { title: String }";
const RELATED: &str = r#"
    type Users {
        books: [Books] @relation(name: "user_books")
    }
    type Books {
        owner: Users @relation(name: "user_books") @primary
    }
"#;

#[test]
fn delete_collections_removes_single_name() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS)
            .await
            .unwrap();

        db.delete_collections(vec!["Users".into()], true)
            .await
            .unwrap();

        assert!(
            db.get_collection("Users").unwrap().is_none(),
            "Users collection should be gone after delete_collections"
        );
    })
    .unwrap()
}

#[test]
fn delete_collections_removes_multiple_names_atomically() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_AND_BOOKS)
            .await
            .unwrap();

        db.delete_collections(vec!["Users".into(), "Books".into()], true)
            .await
            .unwrap();

        assert!(
            db.get_collection("Users").unwrap().is_none(),
            "Users collection should be gone"
        );
        assert!(
            db.get_collection("Books").unwrap().is_none(),
            "Books collection should be gone"
        );
    })
    .unwrap()
}

#[test]
fn delete_collections_errors_on_empty_names() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let err = db
            .delete_collections(vec![], true)
            .await
            .expect_err("expected error for empty names");

        let msg = err.to_string().to_lowercase();
        assert!(
            msg.contains("name") || msg.contains("empty") || msg.contains("required"),
            "unexpected error message: {err}"
        );
    })
    .unwrap()
}

#[test]
fn delete_collections_rejects_empty_name_without_deleting_valid_names() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS)
            .await
            .unwrap();

        let err = db
            .delete_collections(vec!["Users".into(), String::new()], true)
            .await
            .expect_err("an empty name must reject the entire request");

        assert!(err.to_string().contains("collection name can't be empty"));
        assert!(db.get_collection("Users").unwrap().is_some());
    })
    .unwrap()
}

#[test]
fn delete_collections_errors_on_unknown_name() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS)
            .await
            .unwrap();

        let err = db
            .delete_collections(vec!["Users".into(), "Ghost".into()], true)
            .await
            .expect_err("expected error for unknown collection name");

        let msg = err.to_string();
        assert!(
            msg.contains("Ghost") || msg.to_lowercase().contains("not found"),
            "unexpected error message: {err}"
        );

        // Atomicity: because Ghost failed before any state changed, Users must still exist.
        assert!(
            db.get_collection("Users").unwrap().is_some(),
            "Users should not have been deleted when batch validation failed"
        );
    })
    .unwrap()
}

#[test]
fn delete_collections_dedupes_repeated_names() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS)
            .await
            .unwrap();

        db.delete_collections(vec!["Users".into(), "Users".into()], true)
            .await
            .expect("duplicate names should be deduplicated, not error");

        assert!(
            db.get_collection("Users").unwrap().is_none(),
            "Users collection should be gone"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.local_only.lifecycle")]
fn deleting_a_truncated_local_collection_leaves_no_blocks() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = defra_core::RequestContext::ambient();
        db.add_collection(
            &context,
            "type LocalUser @local @branchable { name: String }",
        )
        .await
        .unwrap();
        let schema = db
            .get_collection("LocalUser")
            .unwrap()
            .expect("collection is active")
            .schema_arc();
        let mut doc = Document::new(schema);
        doc.set("name", NormalValue::String("Alice".into()))
            .unwrap();
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create("LocalUser", doc)
            .await
            .unwrap();

        assert!(db
            .delete_collection_as(&context, "LocalUser")
            .await
            .is_err());
        db.purge_by_doc_ids("LocalUser", &[created.doc_id], None)
            .await
            .unwrap();
        let txn = db.new_txn(true).await.unwrap();
        let mut before = txn
            .blockstore()
            .unwrap()
            .iterator(IterOptions::new())
            .await
            .unwrap();
        assert!(
            before.next().await.unwrap().is_some(),
            "the delete must remove retained branchable history"
        );
        before.close().await.unwrap();
        txn.discard().unwrap();
        db.delete_collection_as(&context, "LocalUser")
            .await
            .unwrap();

        let txn = db.new_txn(true).await.unwrap();
        let mut iter = txn
            .blockstore()
            .unwrap()
            .iterator(IterOptions::new())
            .await
            .unwrap();
        assert!(
            iter.next().await.unwrap().is_none(),
            "a deleted local collection keeps no block that open mode can serve"
        );
        iter.close().await.unwrap();
        let _ = txn.discard();
    })
    .unwrap()
}

#[test]
fn delete_collections_rejects_dangling_relation_targets() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), RELATED)
            .await
            .unwrap();

        let err = db
            .delete_collections(vec!["Users".into()], true)
            .await
            .expect_err("a referenced collection must not be deleted alone");

        assert!(err
            .to_string()
            .contains("cannot remove a collection while another field references it"));
        assert!(db.get_collection("Users").unwrap().is_some());
        assert!(db.get_collection("Books").unwrap().is_some());
    })
    .unwrap()
}

#[test]
fn delete_collections_allows_deleting_both_sides_of_relation() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), RELATED)
            .await
            .unwrap();

        db.delete_collections(vec!["Users".into(), "Books".into()], true)
            .await
            .unwrap();

        assert!(db.get_collection("Users").unwrap().is_none());
        assert!(db.get_collection("Books").unwrap().is_none());
    })
    .unwrap()
}
