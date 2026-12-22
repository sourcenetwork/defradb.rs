//! Tests for the multi-collection delete orchestrator (Go #4688 parity).

use db::database::DB;
use db::{AutoCommitMutator, DbTransactionRegistry};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::{DocMutator, TransactionRegistry};
use std::sync::Arc;
use storage::corekv::{IterOptions, Key};
use storage::keys::systemstore::{CollectionKey, CollectionNameKey};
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

fn assert_populated(result: db::Result<()>) {
    let error = result.unwrap_err();
    assert!(
        matches!(&error, db::Error::InvalidPatch(message)
        if message == "cannot delete a collection that has documents, first delete the documents and then delete the version"),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents", "go.collection.delete.recreate")]
fn deleting_a_definition_requires_physical_removal_of_the_rows() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, USERS_AND_BOOKS).await.unwrap();
        let users = db.get_collection("Users").unwrap().unwrap();
        let mut doc = Document::new(users.schema().clone());
        doc.set("name", "Alice").unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let id = mutator.create("Users", doc).await.unwrap().doc_id;

        assert_populated(db.delete_collection("Users").await);
        assert_populated(
            db.delete_collections(vec!["Books".into(), "Users".into()], false)
                .await,
        );
        assert!(db.has_collection("Books").unwrap());
        let fetched = mutator.get_for_update("Users", &id).await.unwrap().unwrap();
        assert_eq!(fetched.get("name").unwrap().as_str(), Some("Alice"));

        mutator.delete("Users", &id).await.unwrap();
        assert_populated(db.delete_collection("Users").await);
        assert_eq!(
            db.purge_by_doc_ids("Users", std::slice::from_ref(&id), None)
                .await
                .unwrap(),
            1
        );
        db.delete_collection("Users").await.unwrap();
        db.add_collection(&context, USERS).await.unwrap();
        let fresh = db.get_collection("Users").unwrap().unwrap();
        assert_eq!(users.collection_id(), fresh.collection_id());
        assert!(mutator
            .get_for_update("Users", &id)
            .await
            .unwrap()
            .is_none());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn a_view_row_committed_during_single_delete_keeps_the_view() {
    use crate::common::competing_store::{namespaced, CompetingStore};
    use std::sync::atomic::Ordering;
    use storage::keys::datastore::ViewCacheKey;
    use storage::namespace::Namespace;

    workers::block_on(async {
        let (store, control) = CompetingStore::over(Arc::new(RegolithStore::in_memory().unwrap()));
        let db = Arc::new(DB::open(store).await.unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, USERS).await.unwrap();
        let view = DbTransactionRegistry::new(db.clone())
            .add_view(
                &context,
                "Users { name }",
                "type Cached @materialized(if: true) { name: String }",
                None,
                query::QueryLimits::default(),
            )
            .await
            .unwrap()
            .remove(0);
        let lease = db
            .register_action(&view.collection_id, db::Action::REFRESH_DATASTORE)
            .await
            .unwrap();

        // A refresh lands after the empty scan, before the delete can commit.
        control.write.store(Some((
            namespaced(
                Namespace::Datastore,
                &ViewCacheKey::new(view.root_id, 0).bytes(),
            ),
            br#"{"name":"Alice"}"#.to_vec(),
        )));
        control.owed.store(1, Ordering::SeqCst);
        control.attempts.store(0, Ordering::SeqCst);
        assert_populated(db.delete_collection("Cached").await);
        assert_eq!(control.attempts.load(Ordering::SeqCst), 2);
        assert_eq!(
            db.require_collection("Cached").unwrap().schema().root_id,
            view.root_id
        );
        assert_eq!(
            db.list_actions().await.unwrap()[0].status,
            db::ActionStatus::IN_PROGRESS
        );
        drop(lease);

        db.truncate_collection_as(&context, "Cached", None)
            .await
            .unwrap();
        db.delete_collection("Cached").await.unwrap();
        assert!(!db.has_collection("Cached").unwrap());
        assert!(db.list_actions().await.unwrap().is_empty());
        let txn = db.new_txn(true).await.unwrap();
        assert_eq!(
            db::collection::load_persisted_collection_short_id(
                &txn.systemstore().unwrap(),
                &view.collection_id
            )
            .await
            .unwrap(),
            None
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn a_concurrent_insert_keeps_the_entire_delete_batch() {
    use crate::common::competing_store::{namespaced, CompetingStore};
    use std::sync::atomic::Ordering;
    use storage::namespace::Namespace;

    workers::block_on(async {
        for by_name in [true, false] {
            let (store, control) =
                CompetingStore::over(Arc::new(RegolithStore::in_memory().unwrap()));
            let db = Arc::new(DB::open(store).await.unwrap());
            db.add_collection(&RequestContext::ambient(), USERS_AND_BOOKS)
                .await
                .unwrap();
            let users = db.require_collection("Users").unwrap();
            let books = db.require_collection("Books").unwrap();
            let row = storage::keys::doc_key(users.collection_id(), 7);
            // The insert wins after both empty scans and before commit.
            control.write.store(Some((
                namespaced(Namespace::Datastore, &row),
                b"{}".to_vec(),
            )));
            control.owed.store(1, Ordering::SeqCst);
            control.attempts.store(0, Ordering::SeqCst);
            let result = if by_name {
                db.delete_collections(vec!["Books".into(), "Users".into()], false)
                    .await
            } else {
                db.delete_collection_versions_batch(vec![
                    books.version_id().to_owned(),
                    users.version_id().to_owned(),
                ])
                .await
            };
            assert_populated(result);
            assert_eq!(control.attempts.load(Ordering::SeqCst), 2);

            let txn = db.new_txn(true).await.unwrap();
            assert!(txn.datastore().unwrap().has(&row).await.unwrap());
            for (name, before) in [("Books", books), ("Users", users)] {
                let cached = db.require_collection(name).unwrap();
                assert_eq!(cached.version_id(), before.version_id());
                let stored = txn.get_collection(name).await.unwrap().unwrap();
                assert_eq!(stored.version_id(), before.version_id());
                assert_eq!(stored.schema().root_id, before.schema().root_id);
            }
        }
    })
    .unwrap();
}

#[test]
fn retiring_a_collection_evicts_its_synced_name_only_on_commit() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        for operation in ["delete", "deactivate", "patch"] {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(&context, USERS_AND_BOOKS).await.unwrap();
            let mut offered = db.require_collection("Users").unwrap().schema().clone();
            let version = offered.version_id.clone();
            offered.name = "People".into();
            assert_eq!(
                db.add_collection_to_cache(offered).await.unwrap(),
                db::collection::Cached::Taken
            );
            assert!(db.has_collection("People").unwrap());
            match operation {
                "delete" => db.delete_collection("Users").await.unwrap(),
                "deactivate" => {
                    let registry = DbTransactionRegistry::new(db.clone());
                    let handle = registry.begin(false).await.unwrap();
                    registry
                        .set_collection_active_in_txn(handle.as_str(), &version, false)
                        .await
                        .unwrap();
                    assert!(db.has_collection("People").unwrap());
                    registry.commit(&handle).await.unwrap();
                }
                _ => {
                    db.patch_collection(
                        &context,
                        r#"[{"op":"replace","path":"/Users/IsActive","value":false}]"#,
                        None,
                    )
                    .await
                    .unwrap();
                }
            }
            assert!(!db.has_collection("People").unwrap(), "{operation}");
            assert!(!db.has_collection("Users").unwrap(), "{operation}");
            assert_eq!(db.list_collections().unwrap(), ["Books"], "{operation}");
        }
    })
    .unwrap();
}

/// A synced definition can be cached without an active name binding.
async fn inactive(db: &Arc<DB>, name: &str) -> schema::CollectionVersion {
    let mut version = db.get_collection(name).unwrap().unwrap().schema().clone();
    version.is_active = false;
    let txn = db.new_txn(false).await.unwrap();
    let system = txn.systemstore().unwrap();
    system
        .set(
            &CollectionKey::new(&version.version_id).bytes(),
            &serde_json::to_vec(&version).unwrap(),
        )
        .await
        .unwrap();
    system
        .delete(&CollectionNameKey::new(name).bytes())
        .await
        .unwrap();
    drop(system);
    txn.commit().await.unwrap();
    assert_eq!(
        db.add_collection_to_cache(version.clone()).await.unwrap(),
        db::collection::Cached::Taken
    );
    version
}

#[test]
fn deleting_an_inactive_sibling_evicts_only_its_own_cache_entry() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        for offer_inactive in [false, true] {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(&context, USERS).await.unwrap();
            let original = db.require_collection("Users").unwrap();
            db.patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
                None,
            )
            .await
            .unwrap();
            let mut sibling = db.require_collection("Users").unwrap().schema().clone();
            db.set_active_collection_version(original.version_id())
                .await
                .unwrap();
            sibling.is_active = false;
            if offer_inactive {
                assert_eq!(
                    db.add_collection_to_cache(sibling.clone()).await.unwrap(),
                    db::collection::Cached::Taken
                );
                assert_eq!(
                    db.require_collection("Users").unwrap().version_id(),
                    sibling.version_id
                );
            }
            db.delete_collection_version(&sibling.version_id, &[])
                .await
                .unwrap();
            let cached = db.find_collection_by_id(original.collection_id()).unwrap();
            assert_eq!(
                cached.as_ref().map(|c| c.version_id()),
                Some(original.version_id())
            );
            assert_eq!(db.list_collections().unwrap(), ["Users"]);
            assert_eq!(
                db.query_schema("Users").unwrap().version_id,
                original.version_id()
            );
            assert!(db
                .get_collection_by_version_id(&sibling.version_id)
                .unwrap()
                .is_none());
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn inactive_last_version_holds_rows_and_is_evicted_only_after_deletion() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, USERS).await.unwrap();
        let mut doc = Document::new(crate::common::schema::parsed(USERS));
        doc.set("name", "Alice").unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Users", doc)
            .await
            .unwrap();
        let version = inactive(&db, "Users").await;
        let id = version.version_id;
        assert_populated(db.delete_collection_version(&id, &[]).await);
        assert_populated(db.delete_collection_versions_batch(vec![id.clone()]).await);
        let registry = DbTransactionRegistry::new(db.clone());
        let handle = registry.begin(false).await.unwrap();
        assert_populated(
            registry
                .delete_collections_in_txn(handle.as_str(), vec![id.clone()], false)
                .await,
        );
        registry.commit(&handle).await.unwrap();
        assert!(db
            .list_collections()
            .unwrap()
            .iter()
            .any(|name| name == "Users"));
        db.truncate_collection_as(&context, "Users", None)
            .await
            .unwrap();
        db.delete_collection_version(&id, &[]).await.unwrap();
        assert!(!db
            .list_collections()
            .unwrap()
            .iter()
            .any(|name| name == "Users"));
        assert!(db
            .find_collection_by_id(&version.collection_id)
            .unwrap()
            .is_none());
    })
    .unwrap();
}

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
