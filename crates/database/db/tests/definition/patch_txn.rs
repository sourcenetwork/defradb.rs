use defra_core::RequestContext;
use query::TransactionRegistry;
use serde_json::{json, Value};
use std::sync::Arc;
use storage::corekv::Key;
use storage::keys::systemstore::CollectionNameKey;
use storage::RegolithStore;

use crate::{txn::registry::DbTransactionRegistry, txn::DbTxn, DB};

const SDL: &str = "type Users { name: String }";

async fn patch(db: &DB, txn: &mut DbTxn, ops: Value) {
    let raw = crate::definition::patch::validate_operations(&ops.to_string()).unwrap();
    db.patch_collection_with_txn(
        txn,
        &RequestContext::ambient(),
        &raw,
        None,
        db.lens_store().clone(),
        None,
    )
    .await
    .unwrap();
}

async fn version_with_field(db: &DB, field: &str) -> String {
    db.get_all_collection_versions()
        .await
        .unwrap()
        .into_iter()
        .find(|version| version.fields.iter().any(|entry| entry.name == field))
        .unwrap()
        .version_id
}

#[test]
fn patch_resolves_a_legacy_full_schema_name_mapping() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        let schema = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .clone();

        let txn = db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        systemstore
            .set(
                &CollectionNameKey::new("Users").bytes(),
                &serde_json::to_vec(&schema).unwrap(),
            )
            .await
            .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();

        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        assert!(db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .fields
            .iter()
            .any(|field| field.name == "email"));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch_replacement")]
fn replacing_the_last_collection_version_publishes_a_usable_root() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, SDL).await.unwrap();
        let old = db.require_collection("Users").unwrap();
        let mut replacement = old.schema().clone();
        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[old.version_id().parse().unwrap()],
        )
        .unwrap();
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        replacement.version_id = block.cid.to_string();
        let ops = json!([
            {"op":"remove", "path":format!("/{}",old.version_id())},
            {"op":"add", "path":format!("/{}",block.cid), "value":replacement},
        ]);
        db.patch_collection(&context, &ops.to_string(), None)
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(db.clone());
        let handle = registry.begin(true).await.unwrap();
        let listed = registry
            .get_collections_in_txn(handle.as_str())
            .await
            .unwrap();
        registry.discard(&handle).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].version_id, replacement.version_id);
        assert_ne!(listed[0].root_id, 0);
        assert_ne!(listed[0].root_id, old.schema().root_id);
        let read = db.new_txn(true).await.unwrap();
        let blocks = read.blockstore().unwrap();
        for id in [&replacement.collection_id, &replacement.version_id]
            .into_iter()
            .chain(replacement.fields.iter().map(|field| &field.id))
            .filter(|id| !id.is_empty())
        {
            let cid = id.parse::<cid::Cid>().unwrap();
            assert!(blocks.has(&cid.to_bytes()).await.unwrap(), "missing {id}");
        }
        drop(blocks);
        read.discard().unwrap();
        assert_eq!(db.require_collection("Users").unwrap().schema(), &listed[0]);
        let duplicate = db.add_collection(&context, SDL).await.unwrap_err();
        assert_eq!(
            duplicate.to_string(),
            "collection already exists. Name: Users"
        );
    })
    .unwrap();
}

#[test]
fn removing_an_id_clears_registered_and_offered_names_only_for_that_id() {
    let mut map = crate::collection::CollectionMap::default();
    let entry = |name, id| {
        crate::Collection::new(
            schema::CollectionVersion::new(name, id, id, vec![]),
            crdt::Crdts::default(),
        )
    };
    map.put_named("Old", entry("New", "first"));
    assert_eq!(
        map.offer(entry("New", "first")),
        crate::collection::Cached::Taken
    );
    map.put(entry("Other", "second"));
    map.remove_id("first");
    assert!(!map.contains_name("Old"));
    assert!(!map.contains_name("New"));
    assert_eq!(map.get("Other").unwrap().collection_id(), "second");
}

async fn indexed_users_with_backfill(db: &Arc<DB>) -> crate::Collection {
    db.add_collection(
        &RequestContext::ambient(),
        "type Users { name: String @index }",
    )
    .await
    .unwrap();
    let original = db.require_collection("Users").unwrap();
    let txn = db.new_txn(false).await.unwrap();
    let lease = db
        .stage_action(
            &txn.systemstore().unwrap(),
            original.collection_id(),
            defra_core::Action::BACKFILL_INDEX,
            &original.get_indexes()[0].id.to_string(),
        )
        .await
        .unwrap();
    drop(lease);
    txn.commit().await.unwrap();
    db.collections.publish_statuses(
        original.collection_id(),
        &[(
            original.get_indexes()[0].id,
            Some(defra_core::ActionStatus::IN_PROGRESS),
        )],
    );
    db.patch_collection(
        &RequestContext::ambient(),
        r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
        None,
    )
    .await
    .unwrap();
    original
}

async fn assert_name_index_entry(
    db: &DB,
    collection: &crate::Collection,
    name: &str,
    doc_id: &document::DocID,
) {
    use storage::keys::{IndexDataStoreKey, IndexedField};

    let txn = db.new_txn(true).await.unwrap();
    let root = collection.schema().resolved_root_id();
    let short_id =
        crate::docid::map::get_doc_short_id(&txn.systemstore().unwrap(), root, &doc_id.to_string())
            .await
            .unwrap()
            .unwrap();
    let key = IndexDataStoreKey::with_doc_short_id(
        root,
        collection.get_indexes()[0].id,
        vec![IndexedField::ascending(document::NormalValue::String(
            name.into(),
        ))],
        short_id,
    )
    .try_bytes()
    .unwrap();
    assert!(
        txn.datastore().unwrap().has(&key).await.unwrap(),
        "missing index entry for {name} ({doc_id})"
    );
}

#[test]
#[mantra_macros::req_test("defra.index.backfill_under_writes")]
fn a_pinned_create_uses_the_live_backfill_state_of_the_old_version() {
    workers::block_on(async {
        use query::DocMutator;
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let original = indexed_users_with_backfill(&db).await;
        let pinned = db
            .get_collection_by_version_id_full(original.version_id())
            .await
            .unwrap()
            .unwrap();
        assert!(!pinned.schema().is_active);
        let writer = db.new_txn(false).await.unwrap();
        let loaded = writer
            .load_collection_for_write_attempt("Users", &pinned)
            .await
            .unwrap();
        assert_eq!(loaded.write_indexes().len(), 1);
        assert!(loaded.queryable_indexes().is_empty());
        drop(writer);
        let context = RequestContext::ambient()
            .with_collection_version(Some(original.version_id().to_owned()));
        let mut doc = document::Document::new(pinned.schema().clone());
        doc.set("name", "Ann").unwrap();
        let mutator = crate::AutoCommitMutator::new(db.clone());
        let created = mutator.create_as(&context, "Users", doc).await.unwrap();
        assert_name_index_entry(&db, &original, "Ann", &created.doc_id).await;
        let stored = mutator
            .get_for_update("Users", &created.doc_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.get("name").unwrap().as_str(), Some("Ann"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.backfill_under_writes")]
fn a_query_schema_pin_writes_through_an_unfinished_backfill() {
    workers::block_on(async {
        use query::DocMutator;
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let original = indexed_users_with_backfill(&db).await;
        let schema = db
            .get_collection_by_version_id_full(original.version_id())
            .await
            .unwrap()
            .unwrap();
        let loaded = db
            .collection_with_index_actions(schema.schema().clone())
            .await
            .unwrap();
        let txn = db.new_txn(false).await.unwrap();
        txn.pin_collection(crate::Collection::new(
            (*loaded.schema_for_queries()).clone(),
            txn.crdts().clone(),
        ));
        let mut doc = document::Document::new(loaded.schema().clone());
        doc.set("name", "Bob").unwrap();
        let mutator = crate::DbDocMutator::new(db.clone(), txn);
        let created = mutator
            .create_as(&RequestContext::ambient(), "Users", doc)
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();
        assert_name_index_entry(&db, &original, "Bob", &created.doc_id).await;
        let stored = crate::AutoCommitMutator::new(db)
            .get_for_update("Users", &created.doc_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.get("name").unwrap().as_str(), Some("Bob"));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.ddl_under_writes")]
fn settling_an_index_absent_from_the_cached_sibling_invalidates_the_restore() {
    workers::block_on(async {
        for stored_with_index in [false, true] {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let original = indexed_users_with_backfill(&db).await;
            let mut sibling = db.require_collection("Users").unwrap().schema().clone();
            db.set_active_collection_version(original.version_id())
                .await
                .unwrap();
            sibling.is_active = false;
            sibling.indexes.clear();
            // A synced offer may omit an index even when its on-disk sibling has it.
            if !stored_with_index {
                let setup = db.new_txn(false).await.unwrap();
                setup
                    .systemstore()
                    .unwrap()
                    .set(
                        &storage::keys::systemstore::CollectionKey::new(&sibling.version_id)
                            .bytes(),
                        &serde_json::to_vec(&sibling).unwrap(),
                    )
                    .await
                    .unwrap();
                setup.commit().await.unwrap();
            }
            assert_eq!(
                db.add_collection_to_cache(sibling.clone()).await.unwrap(),
                crate::collection::Cached::Taken
            );
            assert!(db
                .require_collection("Users")
                .unwrap()
                .get_indexes()
                .is_empty());
            let deleting = db.new_txn(false).await.unwrap();
            let versions = db
                .get_all_collection_versions_with_txn(&deleting)
                .await
                .unwrap();
            db.delete_selected_versions(
                &deleting,
                &RequestContext::ambient(),
                vec![sibling.version_id.clone()],
                &versions,
                &[],
            )
            .await
            .unwrap();
            let id = original.collection_id();
            let index = original.get_indexes()[0].id;
            db.clear_action(id, defra_core::Action::BACKFILL_INDEX, &index.to_string())
                .await
                .unwrap();
            db.collections.publish_statuses(id, &[(index, None)]);
            assert!(deleting.commit().await.unwrap_err().is_txn_conflict());
            db.delete_collection_version(&sibling.version_id, &[])
                .await
                .unwrap();
            let restored = db.require_collection("Users").unwrap();
            assert_eq!(restored.version_id(), original.version_id());
            assert_eq!(restored.queryable_indexes()[0].id, index);
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.ddl_under_writes")]
fn restoring_a_registered_survivor_keeps_a_concurrent_index_settlement() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let original = indexed_users_with_backfill(&db).await;
        let mut sibling = db.require_collection("Users").unwrap().schema().clone();
        db.set_active_collection_version(original.version_id())
            .await
            .unwrap();
        sibling.is_active = false;
        sibling.name = "People".into();
        assert_eq!(
            db.add_collection_to_cache(sibling.clone()).await.unwrap(),
            crate::collection::Cached::Taken
        );
        let mut other =
            schema::CollectionVersion::new("Users", "other-version", "other-id", vec![]);
        other.is_active = false;
        assert_eq!(
            db.add_collection_to_cache(other.clone()).await.unwrap(),
            crate::collection::Cached::Taken
        );
        let deleting = db.new_txn(false).await.unwrap();
        let versions = db
            .get_all_collection_versions_with_txn(&deleting)
            .await
            .unwrap();
        db.delete_selected_versions(
            &deleting,
            &RequestContext::ambient(),
            vec![sibling.version_id],
            &versions,
            &[],
        )
        .await
        .unwrap();
        let id = original.collection_id();
        let index = original.get_indexes()[0].id;
        assert!(db
            .require_collection("People")
            .unwrap()
            .queryable_indexes()
            .is_empty());
        db.collections.publish_statuses(id, &[(index, None)]);
        deleting.commit().await.unwrap();
        let restored = db.require_collection("Users").unwrap();
        assert_eq!(restored.version_id(), original.version_id());
        assert_eq!(restored.queryable_indexes()[0].id, index);
        assert!(db
            .find_collection_by_id(&other.collection_id)
            .unwrap()
            .is_some());
        assert!(!db.has_collection("People").unwrap());
    })
    .unwrap()
}

#[test]
fn deleting_the_inactive_tip_refreshes_staged_and_published_schema_heads() {
    workers::block_on(async {
        let mut patched_head = None;
        for separate_commits in [false, true] {
            let context = RequestContext::ambient();
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(&context, SDL).await.unwrap();
            db.patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
                None,
            )
            .await
            .unwrap();
            let base = db.get_collection("Users").unwrap().unwrap();
            let id = base.collection_id();
            let base_cid = base.version_id().parse().unwrap();
            let mut txn = db.new_txn(false).await.unwrap();
            patch(
                &db,
                &mut txn,
                json!([
                    { "op": "add", "path": "/Users/Fields/-", "value": { "Name": "email", "Kind": 11 } },
                    { "op": "replace", "path": "/Users/IsActive", "value": false },
                ]),
            )
            .await;
            let (heads, height) = txn.schema_head(id).unwrap();
            assert_eq!(height, 3);
            let branch = heads[0];
            if separate_commits {
                txn.commit().await.unwrap();
                txn = db.new_txn(false).await.unwrap();
            }

            patch(
                &db,
                &mut txn,
                json!([{ "op": "remove", "path": format!("/{branch}") }]),
            )
            .await;
            assert_eq!(txn.schema_head(id), Some((vec![base_cid], 2)));
            if separate_commits {
                assert_eq!(db.schema_heads.get(id), Some((vec![branch], 3)));
                txn.commit().await.unwrap();
                assert_eq!(db.schema_heads.get(id), Some((vec![base_cid], 2)));
                txn = db.new_txn(false).await.unwrap();
            }

            patch(
                &db,
                &mut txn,
                json!([{ "op": "add", "path": "/Users/Fields/-", "value": { "Name": "phone", "Kind": 11 } }]),
            )
            .await;
            let (heads, height) = txn.schema_head(id).unwrap();
            assert_eq!(height, 3);
            if let Some(expected) = patched_head {
                assert_eq!(heads.as_slice(), &[expected]);
            }
            patched_head = Some(heads[0]);
            let expected = (heads.clone(), height);
            txn.commit().await.unwrap();
            assert_eq!(db.schema_heads.get(id), Some(expected));
        }
    })
    .unwrap();
}

#[test]
fn statement_rollback_restores_the_staged_schema_head() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let collection_id = collection.collection_id();
        let mut txn = db.new_txn(false).await.unwrap();
        txn.make_explicit();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "add", "path": "/Users/Fields/-", "value": { "Name": "email", "Kind": 11 } }]),
        )
        .await;
        let first_head = txn.schema_head(collection_id).unwrap();

        txn.set_statement_savepoint().unwrap();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "add", "path": "/Users/Fields/-", "value": { "Name": "phone", "Kind": 11 } }]),
        )
        .await;
        let attempted_head = txn.schema_head(collection_id).unwrap();
        assert_ne!(attempted_head, first_head);

        txn.rollback_statement_savepoint().unwrap();
        assert_eq!(txn.schema_head(collection_id), Some(first_head.clone()));

        patch(
            &db,
            &mut txn,
            json!([{ "op": "add", "path": "/Users/Fields/-", "value": { "Name": "phone", "Kind": 11 } }]),
        )
        .await;
        assert_eq!(txn.schema_head(collection_id), Some(attempted_head));
    })
    .unwrap();
}

#[test]
fn deleting_an_older_branch_keeps_the_latest_surviving_head() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let collection_id = collection.collection_id();
        let parent = collection.version_id().to_owned();

        db.patch_collection(
            &context,
            &json!([
                { "op": "add", "path": format!("/{parent}/Fields/-"), "value": { "Name": "email", "Kind": 11 } },
                { "op": "replace", "path": format!("/{parent}/IsActive"), "value": false },
            ])
            .to_string(),
            None,
        )
        .await
        .unwrap();
        let versions = db.get_all_collection_versions().await.unwrap();
        let older_branch = versions
            .iter()
            .find(|version| version.fields.iter().any(|field| field.name == "email"))
            .unwrap()
            .version_id
            .clone();

        db.patch_collection(
            &context,
            &json!([
                { "op": "add", "path": format!("/{parent}/Fields/-"), "value": { "Name": "phone", "Kind": 11 } },
                { "op": "replace", "path": format!("/{parent}/IsActive"), "value": false },
            ])
            .to_string(),
            None,
        )
        .await
        .unwrap();
        let latest = db.schema_heads.get(collection_id).unwrap().0[0];

        db.delete_collection_version(&older_branch, &[])
            .await
            .unwrap();
        assert_eq!(db.schema_heads.get(collection_id), Some((vec![latest], 3)));
    })
    .unwrap();
}

#[test]
fn deleting_the_active_head_removes_its_name_when_an_inactive_version_survives() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        let predecessor = db.get_collection("Users").unwrap().unwrap();
        let collection_id = predecessor.collection_id().to_string();
        let parent = predecessor.version_id().to_owned();

        db.patch_collection(
            &context,
            &json!([{
                "op": "add",
                "path": format!("/{parent}/Fields/-"),
                "value": { "Name": "email", "Kind": 11 },
            }])
            .to_string(),
            None,
        )
        .await
        .unwrap();
        let active = db.get_collection("Users").unwrap().unwrap();
        let active_id = active.version_id().to_owned();
        db.delete_collection_version(&active_id, &[]).await.unwrap();

        assert!(db.get_collection("Users").unwrap().is_none());
        let versions = db.get_all_collection_versions().await.unwrap();
        assert!(versions
            .iter()
            .any(|version| version.collection_id == collection_id && !version.is_active));
        assert!(!db.is_collection_forbidden(&collection_id).unwrap());
    })
    .unwrap();
}

#[test]
fn rename_patch_stages_and_loads_only_the_registered_name() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let mut txn = db.new_txn(false).await.unwrap();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]),
        )
        .await;
        patch(
            &db,
            &mut txn,
            json!([
                { "op": "replace", "path": "/Users/Name", "value": "Actors" },
                { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
            ]),
        )
        .await;
        assert_eq!(txn.cached_collection("Users").unwrap().name(), "Actors");
        assert!(txn.cached_collection("Actors").is_none());

        txn.commit().await.unwrap();
        assert_eq!(
            db.get_collection("Users").unwrap().unwrap().name(),
            "Actors"
        );
        assert!(db.get_collection("Actors").unwrap().is_none());

        let fresh = db.new_txn(true).await.unwrap();
        assert_eq!(
            fresh.get_collection("Users").await.unwrap().unwrap().name(),
            "Actors"
        );
        assert!(fresh.get_collection("Actors").await.unwrap().is_none());
        fresh.load_all_collections().await.unwrap();
        assert_eq!(fresh.cached_collection_names(), ["Users"]);
        assert_eq!(fresh.cached_collection("Users").unwrap().name(), "Actors");

        let version_id = fresh
            .cached_collection("Users")
            .unwrap()
            .version_id()
            .to_owned();
        fresh.discard().unwrap();
        db.delete_collection_version(&version_id, &[])
            .await
            .unwrap();
        assert!(db.get_collection("Users").unwrap().is_none());
        assert!(db.get_collection("Actors").unwrap().is_none());
        let fresh = db.new_txn(true).await.unwrap();
        fresh.load_all_collections().await.unwrap();
        assert!(fresh.cached_collection_names().is_empty());
    })
    .unwrap();
}

#[test]
fn branching_from_an_inactive_renamed_version_keeps_the_registered_name() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, SDL).await.unwrap();
        let base_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();

        let mut txn = db.new_txn(false).await.unwrap();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]),
        )
        .await;
        patch(
            &db,
            &mut txn,
            json!([
                { "op": "replace", "path": "/Users/Name", "value": "Actors" },
                { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
            ]),
        )
        .await;
        txn.commit().await.unwrap();
        let renamed_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();

        db.set_active_collection_version(&base_id).await.unwrap();
        db.patch_collection(
            &context,
            &json!([{
                "op": "add",
                "path": format!("/{renamed_id}/Fields/-"),
                "value": { "Name": "age", "Kind": 11 },
            }])
            .to_string(),
            None,
        )
        .await
        .unwrap();

        // The new version keeps its inactive parent's activity, so the
        // registered name still resolves to the active base version.
        let collection = db.get_collection("Users").unwrap().unwrap();
        assert_eq!(collection.name(), "Users");
        assert_eq!(collection.version_id(), base_id);
        assert!(db.get_collection("Actors").unwrap().is_none());
    })
    .unwrap();
}

#[test]
fn an_in_place_patch_caches_a_renamed_view_under_its_registered_name() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, "type Source { name: String }")
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(db.clone());
        registry
            .add_view(
                &context,
                "Source { name }",
                "type Rollup @materialized(if: false) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"replace","path":"/Rollup/IsPlaceholder","value":true}]"#,
            None,
        )
        .await
        .unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"replace","path":"/Rollup/Name","value":"Shifted"},{"op":"replace","path":"/Rollup/IsPlaceholder","value":false}]"#,
            None,
        )
        .await
        .unwrap();
        let view = db
            .get_collection("Rollup")
            .unwrap()
            .expect("the registered name answers");
        assert_eq!(view.name(), "Shifted");

        let mut txn = db.new_txn(false).await.unwrap();
        txn.make_explicit();
        patch(
            &db,
            &mut txn,
            json!([{ "op": "replace", "path": "/Rollup/IsMaterialized", "value": true }]),
        )
        .await;
        assert_eq!(
            txn.cached_collection("Rollup")
                .map(|collection| collection.name().to_owned()),
            Some("Shifted".to_owned()),
            "the in-place patch caches the view under its registered name"
        );
        assert!(
            txn.cached_collection("Shifted").is_none(),
            "the definition's own name is no cache key"
        );
        txn.force_discard().unwrap();
    })
    .unwrap();
}

#[test]
fn transactional_collection_delete_refreshes_the_selected_schema_head() {
    workers::block_on(async {
        let context = RequestContext::ambient();
        let sdl = "type Users { name: String }";

        let separate = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        separate.add_collection(&context, sdl).await.unwrap();
        let base_id = separate
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();
        separate
            .patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
                None,
            )
            .await
            .unwrap();
        separate
            .patch_collection(
                &context,
                &json!([
                    { "op": "add", "path": format!("/{base_id}/Fields/-"), "value": { "Name": "email", "Kind": 11 } },
                    { "op": "replace", "path": format!("/{base_id}/IsActive"), "value": false },
                ])
                .to_string(),
                None,
            )
            .await
            .unwrap();
        let email_id = version_with_field(&separate, "email").await;
        separate
            .delete_collection_version(&email_id, &[])
            .await
            .unwrap();
        separate
            .patch_collection(
                &context,
                &json!([{ "op": "add", "path": format!("/{base_id}/Fields/-"), "value": { "Name": "phone", "Kind": 11 } }])
                    .to_string(),
                None,
            )
            .await
            .unwrap();
        let separate_phone = version_with_field(&separate, "phone").await;

        let grouped = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        grouped.add_collection(&context, sdl).await.unwrap();
        assert_eq!(
            grouped
                .get_collection("Users")
                .unwrap()
                .unwrap()
                .version_id(),
            base_id
        );
        grouped
            .patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":11}}]"#,
                None,
            )
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(Arc::clone(&grouped));
        let txn_id = registry.begin(false).await.unwrap();
        registry
            .patch_collection_in_txn_as(
                &context,
                txn_id.as_str(),
                &json!([
                    { "op": "add", "path": format!("/{base_id}/Fields/-"), "value": { "Name": "email", "Kind": 11 } },
                    { "op": "replace", "path": format!("/{base_id}/IsActive"), "value": false },
                ])
                .to_string(),
                None,
            )
            .await
            .unwrap();
        registry
            .delete_collections_in_txn_as(&context, txn_id.as_str(), vec![email_id], false)
            .await
            .unwrap();
        registry
            .patch_collection_in_txn_as(
                &context,
                txn_id.as_str(),
                &json!([{ "op": "add", "path": format!("/{base_id}/Fields/-"), "value": { "Name": "phone", "Kind": 11 } }])
                    .to_string(),
                None,
            )
            .await
            .unwrap();
        registry.commit(&txn_id).await.unwrap();

        assert_eq!(version_with_field(&grouped, "phone").await, separate_phone);
    })
    .unwrap();
}

#[test]
fn embedding_switch_txn_seeds_the_new_diskann_counter_before_reindex() {
    workers::block_on(async {
        use crate::index::vector::engine::diskann::codec;
        use crate::index::vector::store::{KvNodeStore, VectorNodeStore};
        use query::prepared::PreparedInputMemo;

        let context = RequestContext::ambient();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let sdl = r#"
            type Article {
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "http://127.0.0.1:1") @index(vector: {dimensions: 3, diskann: {metric: COSINE}})
            }
        "#;
        db.add_collection(&context, sdl).await.unwrap();
        let before = db.require_collection("Article__body_chunk").unwrap();
        let short_id = before.resolved_root_id();
        let ops = json!([
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"http://127.0.0.1:1"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]);
        let raw = crate::definition::patch::validate_operations(&ops.to_string()).unwrap();
        let memo = PreparedInputMemo::default();
        let mut txn = db.new_txn(false).await.unwrap();
        db.patch_collection_with_txn(
            &mut txn,
            &context,
            &raw,
            None,
            db.lens_store().clone(),
            Some((&memo, 0..0)),
        )
        .await
        .unwrap();
        let after = db
            .get_all_collection_versions_with_txn(&txn)
            .await
            .unwrap()
            .into_iter()
            .filter(|version| version.name == "Article__body_chunk" && version.is_active)
            .max_by_key(|version| version.indexes.iter().map(|index| index.id).max())
            .unwrap();
        let new_index_id = after
            .indexes
            .iter()
            .filter(|index| index.is_vector())
            .map(|index| index.id)
            .max()
            .unwrap();
        {
            let mut datastore = txn.datastore().unwrap();
            let kv = KvNodeStore::new(&mut datastore, short_id, new_index_id, 0);
            let stored = kv
                .get_aux(codec::UNTRAINED_LIVE, b"")
                .await
                .unwrap()
                .map(|bytes| codec::decode_untrained_live(&bytes).unwrap());
            assert_eq!(
                stored,
                Some(0),
                "the switch transaction seeds the new DiskANN index before any reindex runs"
            );
        }
        txn.discard().unwrap();
    })
    .unwrap();
}
