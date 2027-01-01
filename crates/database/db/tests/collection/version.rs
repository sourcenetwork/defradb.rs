#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
use crate::{DbCollectionProvider, LensedAutoCommitFetcher};
use crate::{Error, DB};
use defra_core::RequestContext;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::CollectionVersion;
use std::sync::Arc;
use storage::corekv::Key;
use storage::keys::{
    datastore::ViewCacheKey,
    systemstore::{CollectionKey, CollectionNameKey},
};
use storage::RegolithStore;

async fn mixed_versions() -> (Arc<DB>, CollectionVersion, CollectionVersion) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let context = RequestContext::ambient();
    db.add_collection(
        &context,
        "type Users { name: String } type Source { name: String }",
    )
    .await
    .unwrap();
    let original = db.require_collection("Users").unwrap().schema().clone();
    let mut view = original.clone();
    view.name = "UserView".into();
    view.is_active = false;
    let select = query::parse_query_with_limits(
        "query { Source { name } }",
        None,
        query::QueryLimits::default(),
    )
    .unwrap()
    .remove(0);
    view.query = Some(schema::QuerySource::new(query::select_to_go_json(&select)));
    let block = schema::generate_collection_block_full(
        None,
        &[],
        2,
        &[original.version_id.parse().unwrap()],
    )
    .unwrap();
    let txn = db.new_txn(false).await.unwrap();
    txn.blockstore()
        .unwrap()
        .set(&block.cid.to_bytes(), &block.bytes)
        .await
        .unwrap();
    txn.commit().await.unwrap();
    view.version_id = block.cid.to_string();
    let patch = serde_json::json!([
        {"op": "add", "path": format!("/{}", view.version_id), "value": view}
    ]);
    db.patch_collection(&context, &patch.to_string(), None)
        .await
        .unwrap();
    (db, original, view)
}

async fn assert_held(db: &DB, version: &CollectionVersion, key: &[u8]) {
    let error = db
        .delete_collection_version(&version.version_id, &[])
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::InvalidPatch(message)
        if message.contains("cannot delete a collection that has documents")),
        "{error}"
    );
    let reader = db.new_txn(true).await.unwrap();
    assert_eq!(
        reader
            .get_collection("Users")
            .await
            .unwrap()
            .unwrap()
            .version_id(),
        version.version_id
    );
    assert!(reader.datastore().unwrap().has(key).await.unwrap());
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn a_last_query_version_keeps_document_rows_and_isolated_deletion_markers() {
    workers::block_on(async {
        let (db, original, view) = mixed_versions().await;
        let body = storage::keys::doc_key(&original.collection_id, 7);
        let marker = storage::keys::deleted_doc_key(&original.collection_id, 7);
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore().unwrap().set(&body, b"{}").await.unwrap();
        txn.commit().await.unwrap();
        db.set_active_collection_version(&view.version_id)
            .await
            .unwrap();
        db.delete_collection_version(&original.version_id, &[])
            .await
            .unwrap();
        assert_held(&db, &view, &body).await;

        // A marker alone must hold the root even without the document body.
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore().unwrap().delete(&body).await.unwrap();
        txn.datastore()
            .unwrap()
            .set(&marker, &[crate::collection::DELETED_MARKER])
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert_held(&db, &view, &marker).await;
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore().unwrap().delete(&marker).await.unwrap();
        txn.commit().await.unwrap();
        db.delete_collection_version(&view.version_id, &[])
            .await
            .unwrap();
        assert!(!db.has_collection("Users").unwrap());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn a_last_document_version_keeps_cached_query_rows() {
    workers::block_on(async {
        let (db, original, view) = mixed_versions().await;
        let cached = ViewCacheKey::new(view.root_id, 0, 0).bytes();
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore()
            .unwrap()
            .set(&cached, br#"{"name":"Ada"}"#)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        db.delete_collection_version(&view.version_id, &[])
            .await
            .unwrap();
        assert_held(&db, &original, &cached).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn a_last_document_version_retires_the_old_refresh() {
    workers::block_on(async {
        for by_name in [false, true] {
            let (db, document, view) = mixed_versions().await;
            let lease = db
                .register_action(&view.collection_id, crate::Action::REFRESH_DATASTORE)
                .await
                .unwrap();
            db.delete_collection_version(&view.version_id, &[])
                .await
                .unwrap();
            assert_eq!(db.list_actions().await.unwrap().len(), 1);
            assert_eq!(
                db.require_collection("Users").unwrap().schema().root_id,
                view.root_id
            );

            if by_name {
                db.delete_collection("Users").await.unwrap();
            } else {
                db.delete_collection_version(&document.version_id, &[])
                    .await
                    .unwrap();
            }
            assert!(db.list_actions().await.unwrap().is_empty());
            let read = db.new_txn(true).await.unwrap();
            assert_eq!(
                crate::collection::load_persisted_collection_short_id(
                    &read.systemstore().unwrap(),
                    &view.collection_id,
                )
                .await
                .unwrap(),
                None
            );
            read.discard().unwrap();

            let fresh = db
                .add_collection(&RequestContext::ambient(), "type Users { name: String }")
                .await
                .unwrap()
                .remove(0);
            assert_eq!(fresh.collection_id, view.collection_id);
            assert_ne!(fresh.root_id, view.root_id);
            db.fail_action(lease, "late failure").await.unwrap();
            assert!(db.list_actions().await.unwrap().is_empty());
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.transaction_rename_lookup")]
fn deletion_prefers_the_active_legacy_binding_and_skips_removed_versions() {
    workers::block_on(async {
        let (db, original, view) = mixed_versions().await;
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        let active = CollectionNameKey::new("Users").bytes();
        system
            .set(&active, &serde_json::to_vec(&original).unwrap())
            .await
            .unwrap();
        system
            .set(
                &CollectionNameKey::new("Alias").bytes(),
                view.version_id.as_bytes(),
            )
            .await
            .unwrap();
        let names = super::registered_name_entries(&system).await.unwrap();
        drop(system);
        let versions = db.get_all_collection_versions_with_txn(&txn).await.unwrap();
        db.delete_selected_versions(
            &txn,
            &RequestContext::ambient(),
            vec![original.version_id],
            &versions,
            &[],
        )
        .await
        .unwrap();
        let system = txn.systemstore().unwrap();
        assert!(!system.has(&active).await.unwrap());
        assert_eq!(
            super::registered_name_from_entries(&system, &view.collection_id, &names)
                .await
                .unwrap(),
            Some("Alias")
        );
        assert!(system
            .has(&CollectionNameKey::new("Source").bytes())
            .await
            .unwrap());
    })
    .unwrap();
}

/// A database in development mode, the only one that exports without node
/// access control.
async fn development_node() -> Arc<DB> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let options = crate::DbOptions::new().with_development(true);
    Arc::new(
        DB::open_from_arc_with_options(store, options)
            .await
            .unwrap(),
    )
}

/// A development database whose `Commit` is active and concrete, stored as a
/// version from before built-in names were reserved stored it: without the
/// check of its name.
async fn node_with_commit_from_before() -> (Arc<DB>, CollectionVersion) {
    let db = development_node().await;
    let stored = add_from_before(&db, "type Commit { name: String }").await;
    (db, stored)
}

/// Store the collection `sdl` declares without the check of its name.
async fn add_from_before(db: &DB, sdl: &str) -> CollectionVersion {
    let schema = query::sdl_parse::SdlParser::new(sdl)
        .parse()
        .unwrap()
        .remove(0);
    let txn = db.new_txn(false).await.unwrap();
    let stored = db
        .create_collection_with_txn(&txn, schema, None)
        .await
        .unwrap();
    txn.commit().await.unwrap();
    db.load_collections().await.unwrap();
    stored
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn a_collection_from_before_switches_between_its_own_versions() {
    workers::block_on(async {
        let (db, original) = node_with_commit_from_before().await;
        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Commit/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let patched = db.require_collection("Commit").unwrap().schema().clone();
        assert_ne!(patched.version_id, original.version_id);
        for version in [&original, &patched] {
            db.set_active_collection_version(&version.version_id)
                .await
                .unwrap();
            let served = db.require_collection("Commit").unwrap();
            assert_eq!(served.version_id(), version.version_id);
        }
    })
    .unwrap();
}

/// A version stored but not served is what a sync leaves: activating it would
/// put a new collection in place of a built-in type.
#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn activating_a_reserved_name_the_node_does_not_serve_is_refused() {
    workers::block_on(async {
        let (db, mut stored) = node_with_commit_from_before().await;
        stored.is_active = false;
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        system
            .set(
                &CollectionKey::new(&stored.version_id).bytes(),
                &serde_json::to_vec(&stored).unwrap(),
            )
            .await
            .unwrap();
        system
            .delete(&CollectionNameKey::new("Commit").bytes())
            .await
            .unwrap();
        drop(system);
        txn.commit().await.unwrap();
        db.load_collections().await.unwrap();

        let error = db
            .set_active_collection_version(&stored.version_id)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "schema type already exists. Name: Commit"
        );
        assert!(!db.has_collection("Commit").unwrap());
    })
    .unwrap();
}

/// Export `source` and import the file into `target`.
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
async fn restore(source: &Arc<DB>, target: &Arc<DB>) -> crate::Result<()> {
    let mut file = crate::backup::export_backup(source, Default::default())
        .await
        .unwrap();
    let mut upload = crate::backup::import_backup(target).await.unwrap();
    while let Some(chunk) = file.next().await.unwrap() {
        upload.push(chunk).await.unwrap();
    }
    upload.finish().await.map(drop)
}

/// Run `request` as a GraphQL client would, and answer its data.
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
async fn data(db: &Arc<DB>, request: &str) -> serde_json::Value {
    let runner = QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(Arc::clone(db)),
        DbCollectionProvider::new_arc(Arc::clone(db)),
    )
    .with_mutator(Arc::new(crate::write::autocommit::AutoCommitMutator::new(
        Arc::clone(db),
    )));
    let response = runner.execute(QueryRequest::new(request.to_owned())).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap_or_default()
}

/// A restore gives back what the backup records, a collection from before
/// included: it is not a new collection taking the name.
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn restoring_a_collection_from_before_activates_it() {
    const DOCUMENTS: &str = "query { Commit { _docID name } Note { _docID about } }";
    workers::block_on(async {
        let (source, commit) = node_with_commit_from_before().await;
        let note = source
            .add_collection(&RequestContext::ambient(), "type Note { about: String }")
            .await
            .unwrap()
            .remove(0);
        data(
            &source,
            r#"mutation { add_Commit(input: {name: "first"}) { _docID } }"#,
        )
        .await;
        data(
            &source,
            r#"mutation { add_Note(input: {about: "second"}) { _docID } }"#,
        )
        .await;
        let documents = data(&source, DOCUMENTS).await;
        assert_eq!(documents["Commit"][0]["name"], "first");
        assert_eq!(documents["Note"][0]["about"], "second");

        let target = development_node().await;
        restore(&source, &target).await.unwrap();

        for (name, version) in [("Commit", &commit), ("Note", &note)] {
            let served = target.require_collection(name).unwrap();
            assert_eq!(served.version_id(), version.version_id);
            assert!(served.schema().is_active, "{name}");
        }
        assert_eq!(data(&target, DOCUMENTS).await, documents);
    })
    .unwrap();
}

#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn restoring_over_another_collection_under_a_reserved_name_is_refused() {
    workers::block_on(async {
        let (source, _) = node_with_commit_from_before().await;
        let target = development_node().await;
        let held = add_from_before(&target, "type Commit { title: String }").await;
        let error = restore(&source, &target).await.unwrap_err();
        assert!(
            error
                .to_string()
                .ends_with("collection Commit exists with a different collection ID"),
            "{error}"
        );
        assert_eq!(
            target.require_collection("Commit").unwrap().version_id(),
            held.version_id
        );
    })
    .unwrap();
}
