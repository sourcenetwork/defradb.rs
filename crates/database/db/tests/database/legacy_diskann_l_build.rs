//! An index created while `lBuild` defaulted to 100 keeps running with 100.
//!
//! Such an index was stored without a DiskANN block when it was created
//! through the index API, so the store holds no `lBuild` for it: wherever an
//! index that exists is built, listed or compared with a new request, it has
//! to read as 100, never as the default a new index gets (64). A restore
//! keeps it as exported (no block), and the restore duplicate check compares
//! the raw stored blocks. No API writes that store any more, so each test
//! rewrites the stored collection the way the old binary left it.

use std::sync::Arc;

use db::{DbOptions, DB};
use defra_core::RequestContext;
use schema::{
    DiskAnnParams, DistanceMetric, IfExists, IndexKind, IndexedFieldDescription, VectorAlgorithm,
    VectorIndexDescription,
};
use storage::corekv::Key;
use storage::keys::systemstore::CollectionKey;
use storage::RegolithStore;

use super::backup_export::{export, node_in};

/// An `Item` collection whose DiskANN index asks for `diskann`.
fn sdl(diskann: &str) -> String {
    format!(
        "type Item {{ embedding: [Float32!] @index(vector: {{dimensions: 4, diskann: {{metric: COSINE{diskann}}}}}) }}"
    )
}

fn embedding() -> Vec<IndexedFieldDescription> {
    vec![IndexedFieldDescription {
        name: "embedding".into(),
        descending: false,
    }]
}

fn diskann_kind(diskann: Option<DiskAnnParams>) -> IndexKind {
    IndexKind::Vector(VectorIndexDescription {
        diskann,
        ..VectorIndexDescription::with_defaults(VectorAlgorithm::DiskAnn, DistanceMetric::Cosine, 4)
    })
}

/// The `lBuild` each of `database`'s `Item` indexes stored, `None` for an
/// index that stored no DiskANN block.
fn stored_l_builds(database: &DB) -> Vec<Option<u32>> {
    let collection = database.require_collection("Item").unwrap();
    let mut indexes = collection.get_indexes().to_vec();
    indexes.sort_by(|a, b| a.name.cmp(&b.name));
    indexes
        .iter()
        .map(|index| match &index.kind {
            Some(IndexKind::Vector(vector)) => vector.diskann.map(|params| params.l_build),
            other => panic!("not a vector index: {other:?}"),
        })
        .collect()
}

fn without_diskann(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.remove("DISKANN");
            map.values_mut().for_each(without_diskann);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(without_diskann),
        _ => {}
    }
}

/// A node holding `Item` with the DiskANN indexes named and spelled (or
/// stripped of their block) by `spec`, in that order, as an older binary
/// could store them.
async fn node_with_spellings(spec: &[(&str, bool)]) -> (Arc<RegolithStore>, Arc<DB>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let options = || DbOptions::new().with_development(true);
    let first = Arc::new(
        DB::open_from_arc_with_options(store.clone(), options())
            .await
            .unwrap(),
    );
    let version = first
        .add_collection(&RequestContext::ambient(), &sdl(", lBuild: 100"))
        .await
        .unwrap()
        .remove(0);
    let key = CollectionKey::new(version.version_id.as_str()).bytes();
    let txn = first.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let stored = systemstore.get(&key).await.unwrap().unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&stored).unwrap();
    let template = json["Indexes"][0].clone();
    let mut indexes = Vec::with_capacity(spec.len());
    for (id, (name, spelled)) in spec.iter().enumerate() {
        let mut index = template.clone();
        index["Name"] = (*name).into();
        index["ID"] = (id as u64 + 1).into();
        if !spelled {
            without_diskann(&mut index);
        }
        indexes.push(index);
    }
    json["Indexes"] = serde_json::Value::Array(indexes);
    systemstore
        .set(&key, &serde_json::to_vec(&json).unwrap())
        .await
        .unwrap();
    drop(systemstore);
    txn.commit().await.unwrap();
    drop(first);

    let database = Arc::new(
        DB::open_from_arc_with_options(store.clone(), options())
            .await
            .unwrap(),
    );
    (store, database)
}

/// A node holding `Item` with one DiskANN index stored without a DiskANN
/// block, as the index API left it while `lBuild` defaulted to 100.
async fn legacy_node() -> (Arc<RegolithStore>, Arc<DB>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let options = || DbOptions::new().with_development(true);
    let first = Arc::new(
        DB::open_from_arc_with_options(store.clone(), options())
            .await
            .unwrap(),
    );
    let version = first
        .add_collection(&RequestContext::ambient(), &sdl(", lBuild: 100"))
        .await
        .unwrap()
        .remove(0);
    let key = CollectionKey::new(version.version_id.as_str()).bytes();
    let txn = first.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let stored = systemstore.get(&key).await.unwrap().unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&stored).unwrap();
    without_diskann(&mut json);
    systemstore
        .set(&key, &serde_json::to_vec(&json).unwrap())
        .await
        .unwrap();
    drop(systemstore);
    txn.commit().await.unwrap();
    drop(first);

    let database = Arc::new(
        DB::open_from_arc_with_options(store.clone(), options())
            .await
            .unwrap(),
    );
    assert_eq!(stored_l_builds(&database), [None], "the index is legacy");
    (store, database)
}

/// The `lBuild` the vector engine runs `name` with.
fn effective_l_build(database: &DB, name: &str) -> u32 {
    let collection = database.require_collection("Item").unwrap();
    let manager = db::index::IndexManager::from_collection(
        collection.resolved_root_id(),
        collection.schema(),
        &crdt::Crdts::default(),
    )
    .unwrap();
    manager
        .get_index(name)
        .unwrap()
        .as_vector()
        .unwrap()
        .diskann_params()
        .l_build
}

/// Reopens `database` with the DiskANN block removed from the index called
/// `name`, as an index the old index API created without a block was stored.
async fn without_diskann_block(
    store: Arc<RegolithStore>,
    database: Arc<DB>,
    name: &str,
) -> Arc<DB> {
    let version = database
        .require_collection("Item")
        .unwrap()
        .schema()
        .version_id
        .clone();
    let key = CollectionKey::new(version.as_str()).bytes();
    let txn = database.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let stored = systemstore.get(&key).await.unwrap().unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&stored).unwrap();
    let mut found = false;
    for index in json["Indexes"].as_array_mut().unwrap() {
        if index["Name"] == name {
            without_diskann(index);
            found = true;
        }
    }
    assert!(found, "no index named {name}");
    systemstore
        .set(&key, &serde_json::to_vec(&json).unwrap())
        .await
        .unwrap();
    drop(systemstore);
    txn.commit().await.unwrap();
    drop(database);
    Arc::new(
        DB::open_from_arc_with_options(store, DbOptions::new().with_development(true))
            .await
            .unwrap(),
    )
}

/// Adding `sdl` over the collection `database` holds with `KeepSame`.
async fn kept(database: &Arc<DB>, sdl: &str) -> bool {
    database
        .add_collection_with(&RequestContext::ambient(), sdl, IfExists::KeepSame)
        .await
        .is_ok()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_new_index_with_the_default_is_not_a_copy_of_a_legacy_index() {
    workers::block_on(async {
        let (_store, database) = legacy_node().await;
        // The legacy index runs with 100; this one runs with 64.
        database
            .create_index("Item", Some("fresh"), embedding(), diskann_kind(None))
            .await
            .unwrap();
        assert_eq!(stored_l_builds(&database), [None, Some(64)]);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn an_index_spelling_out_a_legacy_indexes_l_build_is_a_copy() {
    workers::block_on(async {
        let (_store, database) = legacy_node().await;
        let legacy = DiskAnnParams {
            l_build: DiskAnnParams::LEGACY_L_BUILD,
            ..DiskAnnParams::default()
        };
        let error = database
            .create_index(
                "Item",
                Some("again"),
                embedding(),
                diskann_kind(Some(legacy)),
            )
            .await
            .expect_err("the index runs the same as the legacy one");
        assert!(
            error
                .to_string()
                .starts_with("index with the same definition already exists"),
            "{error}"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn keep_same_reads_a_legacy_index_as_100() {
    workers::block_on(async {
        let (_store, database) = legacy_node().await;
        assert!(kept(&database, &sdl(", lBuild: 100")).await);
        // An SDL that omits `lBuild` names the collection that was created
        // while omitting it meant 100.
        assert!(kept(&database, &sdl("")).await);
        assert!(!kept(&database, &sdl(", lBuild: 128")).await);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn keep_same_does_not_read_a_stored_64_as_100() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let database = Arc::new(DB::from_arc(store).unwrap());
        database
            .add_collection(&RequestContext::ambient(), &sdl(""))
            .await
            .unwrap();
        assert_eq!(stored_l_builds(&database), [Some(64)]);
        assert!(kept(&database, &sdl("")).await);
        assert!(kept(&database, &sdl(", lBuild: 64")).await);
        assert!(!kept(&database, &sdl(", lBuild: 100")).await);
        assert!(!kept(&database, &sdl(", lBuild: 128")).await);
    })
    .unwrap()
}

/// A collection created while `lBuild` defaulted to 100 with two DiskANN
/// indexes, one spelling out `lBuild: 100` and one omitting it (both stored
/// 100, omitted), is kept by that same SDL: the allowance is per index.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn keep_same_keeps_a_collection_with_two_legacy_diskann_indexes() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let options = || DbOptions::new().with_development(true);
        let first = Arc::new(
            DB::open_from_arc_with_options(store.clone(), options())
                .await
                .unwrap(),
        );
        let spelled = "type Item { a: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE, lBuild: 100}}) b: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE, lBuild: 100}}) }";
        first
            .add_collection(&RequestContext::ambient(), spelled)
            .await
            .unwrap();
        let version_id = first
            .require_collection("Item")
            .unwrap()
            .schema()
            .version_id
            .clone();
        let key = CollectionKey::new(version_id.as_str()).bytes();
        let txn = first.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let stored = systemstore.get(&key).await.unwrap().unwrap();
        let mut json: serde_json::Value = serde_json::from_slice(&stored).unwrap();
        for index in json["Indexes"].as_array_mut().unwrap() {
            if index["Fields"][0]["Name"] == "b" {
                without_diskann(index);
            }
        }
        systemstore
            .set(&key, &serde_json::to_vec(&json).unwrap())
            .await
            .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();
        drop(first);
        let database = Arc::new(
            DB::open_from_arc_with_options(store.clone(), options())
                .await
                .unwrap(),
        );
        let stored = database.require_collection("Item").unwrap();
        let mut stored_l_builds: Vec<Option<u32>> = stored
            .get_indexes()
            .iter()
            .map(|index| {
                index
                    .vector()
                    .and_then(|vector| vector.diskann)
                    .map(|params| params.l_build)
            })
            .collect();
        stored_l_builds.sort();
        assert_eq!(stored_l_builds, [None, Some(100)]);
        let original = "type Item { a: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE, lBuild: 100}}) b: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE}}) }";
        database
            .add_collection_with(&RequestContext::ambient(), original, IfExists::KeepSame)
            .await
            .unwrap_or_else(|error| panic!("the SDL that created the legacy collection was refused: {error}"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_listing_shows_a_legacy_indexes_effective_l_build() {
    workers::block_on(async {
        let (_store, database) = legacy_node().await;
        let listed = database
            .list_indexes_as(&RequestContext::ambient(), Some("Item"))
            .await
            .unwrap();
        // A listing carries the block the index runs with; the stored
        // collection has none (`stored_l_builds` in `legacy_node`).
        let vector = listed[0].indexes[0].0.vector().unwrap();
        assert_eq!(vector.diskann.map(|params| params.l_build), Some(100));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_backup_restores_a_legacy_index_with_100() {
    workers::block_on(async {
        let (_store, source) = legacy_node().await;
        let file = export(&source, false).await.unwrap();

        let (_, target, _) = node_in(
            "type Other { x: Int }",
            DbOptions::new().with_development(true),
        )
        .await;
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();

        // The backup's index is stored as exported and still runs at 100.
        assert_eq!(stored_l_builds(&target), [None]);
        assert_eq!(effective_l_build(&target, "Item_embedding_ASC"), 100);
    })
    .unwrap()
}

/// A node holding `Item` with two DiskANN indexes on one field as the old
/// binary allowed them: one spelling out `lBuild: 100`, stored with its block,
/// and one stored without a DiskANN block, running at 100.
async fn mixed_node() -> (Arc<RegolithStore>, Arc<DB>) {
    let (store, database) = node_with_spellings(&[("spelled", true), ("bare", false)]).await;
    assert_eq!(stored_l_builds(&database), [None, Some(100)]);
    (store, database)
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_backup_restores_a_legacy_index_beside_an_explicit_100() {
    workers::block_on(async {
        let (_store, source) = mixed_node().await;
        let file = export(&source, false).await.unwrap();

        let (_, target, _) = node_in(
            "type Other { x: Int }",
            DbOptions::new().with_development(true),
        )
        .await;
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();

        assert_eq!(stored_l_builds(&target), [None, Some(100)]);
        assert_eq!(effective_l_build(&target, "bare"), 100);
        assert_eq!(effective_l_build(&target, "spelled"), 100);
    })
    .unwrap()
}

/// The legacy pair restores in either record order: a backup listing the
/// block-less index before the one spelling out `lBuild: 100` restores both.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_backup_restores_a_legacy_index_listed_before_an_explicit_100() {
    workers::block_on(async {
        let (_store, source) = node_with_spellings(&[("bare", false), ("spelled", true)]).await;
        let file = export(&source, false).await.unwrap();

        let (_, target, _) = node_in(
            "type Other { x: Int }",
            DbOptions::new().with_development(true),
        )
        .await;
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();

        assert_eq!(stored_l_builds(&target), [None, Some(100)]);
        assert_eq!(effective_l_build(&target, "bare"), 100);
    })
    .unwrap()
}

/// A restored legacy pair exports and restores again unchanged: the restore
/// stores what the backup stored, so the pair is still distinct and valid.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_restored_legacy_pair_survives_export_and_import() {
    workers::block_on(async {
        let (_store, source) = mixed_node().await;
        let file = export(&source, false).await.unwrap();

        let (_, first, _) = node_in(
            "type Other { x: Int }",
            DbOptions::new().with_development(true),
        )
        .await;
        let mut upload = db::backup::import_backup(&first).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();
        assert_eq!(stored_l_builds(&first), [None, Some(100)]);

        let file = export(&first, false).await.unwrap();
        let (_, second, _) = node_in(
            "type Other { x: Int }",
            DbOptions::new().with_development(true),
        )
        .await;
        let mut upload = db::backup::import_backup(&second).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();
        assert_eq!(stored_l_builds(&second), [None, Some(100)]);
        assert_eq!(effective_l_build(&second, "bare"), 100);
    })
    .unwrap()
}

/// A backup with two copies of one legacy definition, both stored without a
/// DiskANN block, is refused on restore like any other duplicate.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_backup_with_two_legacy_copies_is_refused() {
    workers::block_on(async {
        let (_store, source) = node_with_spellings(&[("one", false), ("two", false)]).await;
        let file = export(&source, false).await.unwrap();

        let (_, target, _) = node_in(
            "type Other { x: Int }",
            DbOptions::new().with_development(true),
        )
        .await;
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        let error = upload
            .finish()
            .await
            .expect_err("the backup's identical legacy second index must be refused");
        assert!(
            error
                .to_string()
                .contains("index with the same definition already exists. Name: one"),
            "{error}"
        );
    })
    .unwrap()
}

/// A target's explicit-100 index and a backup's legacy block-less index on
/// the same field are distinct stored definitions, kept beside each other in
/// either direction, each stored as it came.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_targets_explicit_100_and_a_backups_legacy_index_are_distinct_definitions() {
    let bare = "type Item { embedding: [Float32!] }";
    let explicit_100 = DiskAnnParams {
        l_build: DiskAnnParams::LEGACY_L_BUILD,
        ..DiskAnnParams::default()
    };
    workers::block_on(async {
        // Target holds an explicit-100 `local`; the backup's `remote` is
        // stored without a DiskANN block.
        let (source_store, source, _) =
            node_in(bare, DbOptions::new().with_development(true)).await;
        source
            .create_index("Item", Some("remote"), embedding(), diskann_kind(None))
            .await
            .unwrap();
        let source = without_diskann_block(source_store, source, "remote").await;
        assert_eq!(stored_l_builds(&source), [None]);
        let file = export(&source, false).await.unwrap();

        let (_, target, _) = node_in(bare, DbOptions::new().with_development(true)).await;
        target
            .create_index(
                "Item",
                Some("local"),
                embedding(),
                diskann_kind(Some(explicit_100)),
            )
            .await
            .unwrap();
        assert_eq!(stored_l_builds(&target), [Some(100)]);
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file.clone()).await.unwrap();
        upload.finish().await.unwrap();
        // Sorted by name: `local` (explicit 100), then `remote` (legacy none).
        assert_eq!(stored_l_builds(&target), [Some(100), None]);
        assert_eq!(effective_l_build(&target, "remote"), 100);

        // Reverse: the backup's `remote` spells out 100, the target's `local`
        // is stored without a DiskANN block.
        let (_, source, _) = node_in(bare, DbOptions::new().with_development(true)).await;
        source
            .create_index(
                "Item",
                Some("remote"),
                embedding(),
                diskann_kind(Some(explicit_100)),
            )
            .await
            .unwrap();
        assert_eq!(stored_l_builds(&source), [Some(100)]);
        let file = export(&source, false).await.unwrap();

        let (target_store, target, _) =
            node_in(bare, DbOptions::new().with_development(true)).await;
        target
            .create_index("Item", Some("local"), embedding(), diskann_kind(None))
            .await
            .unwrap();
        let target = without_diskann_block(target_store, target, "local").await;
        assert_eq!(stored_l_builds(&target), [None]);
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        upload.finish().await.unwrap();
        assert_eq!(stored_l_builds(&target), [None, Some(100)]);
        assert_eq!(effective_l_build(&target, "local"), 100);
    })
    .unwrap();
}

/// A target that already serves an identical index under another name still
/// refuses the import: a stored definition that repeats one already listed is
/// refused, whether or not either is legacy.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_backup_does_not_restore_a_copy_of_the_targets_index() {
    workers::block_on(async {
        let bare = "type Item { embedding: [Float32!] }";
        let (_, source, _) = node_in(bare, DbOptions::new().with_development(true)).await;
        source
            .create_index("Item", Some("remote"), embedding(), diskann_kind(None))
            .await
            .unwrap();
        let file = export(&source, false).await.unwrap();

        let (_, target, _) = node_in(bare, DbOptions::new().with_development(true)).await;
        target
            .create_index("Item", Some("local"), embedding(), diskann_kind(None))
            .await
            .unwrap();
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        let error = upload
            .finish()
            .await
            .expect_err("the import must refuse the target's copy");
        assert!(
            error
                .to_string()
                .contains("index with the same definition already exists. Name: local"),
            "{error}"
        );
        assert_eq!(stored_l_builds(&target), [Some(64)]);
    })
    .unwrap()
}

/// A backup that stores two copies of one index definition is refused on
/// restore, as a creation would refuse the second.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_backup_with_two_identical_indexes_is_refused() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let options = || DbOptions::new().with_development(true);
        let first = Arc::new(
            DB::open_from_arc_with_options(store.clone(), options())
                .await
                .unwrap(),
        );
        let version = first
            .add_collection(&RequestContext::ambient(), &sdl(", lBuild: 100"))
            .await
            .unwrap()
            .remove(0);
        let key = CollectionKey::new(version.version_id.as_str()).bytes();
        let txn = first.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let stored = systemstore.get(&key).await.unwrap().unwrap();
        let mut json: serde_json::Value = serde_json::from_slice(&stored).unwrap();
        let mut copy = json["Indexes"][0].clone();
        copy["Name"] = "two".into();
        copy["ID"] = 2.into();
        json["Indexes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .next()
            .unwrap()["Name"] = "one".into();
        json["Indexes"].as_array_mut().unwrap().push(copy);
        systemstore
            .set(&key, &serde_json::to_vec(&json).unwrap())
            .await
            .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();
        drop(first);
        let source = Arc::new(
            DB::open_from_arc_with_options(store.clone(), options())
                .await
                .unwrap(),
        );
        let file = export(&source, false).await.unwrap();

        let (_, target, _) = node_in(
            "type Other { x: Int }",
            DbOptions::new().with_development(true),
        )
        .await;
        let mut upload = db::backup::import_backup(&target).await.unwrap();
        upload.push(file).await.unwrap();
        let error = upload
            .finish()
            .await
            .expect_err("the backup's identical second index must be refused");
        assert!(
            error
                .to_string()
                .contains("index with the same definition already exists. Name: one"),
            "{error}"
        );
    })
    .unwrap()
}
