//! A merge stored off the active version owes its collection a reindex only
//! when the active version is indexed and its history crosses a lens, whether
//! the lens leads into the active version or into an older one, and a walk
//! that merges several blocks in one transaction, owing it on the first,
//! leaves its record for post-commit maintenance.

use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use datastore::{Namespace, NamespaceView, SharedTxn};
use db::merge::DbMergeHandler;
use db::DB;
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use document::{Document, NormalValue};
use lens::{LensConfig, LensModule, MemoryTransformStore};
use schema::CollectionVersion;
use storage::corekv::Key as _;
use storage::keys::systemstore::CollectionKey;
use storage::{RegolithStore, Store};

const CREATOR: &str = "did:key:z6MkrOffVersionReindex";

const USERS_SDL: &str = r#"type Users { name: String @index(name: "idx_name") }"#;
const FULLTEXT_SDL: &str = "type Users { name: String @fulltext }";

async fn add_field(db: &Arc<DB<RegolithStore>>, field: &str) -> String {
    db.patch_collection(
        &defra_core::RequestContext::default(),
        &format!(
            r#"[{{"op":"add","path":"/Users/Fields/-","value":{{"Name":"{field}","Kind":"Int"}}}}]"#
        ),
        None,
    )
    .await
    .unwrap();
    db.get_collection("Users")
        .unwrap()
        .unwrap()
        .version_id()
        .to_string()
}

async fn migrate(db: &DB<RegolithStore>, source: &str, destination: &str) {
    db.set_migration(
        LensConfig::new(
            source,
            destination,
            LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
        ),
        None,
    )
    .await
    .unwrap();
}

/// Merges `revisions` blocks of one document, written at `v1`, into `db` in
/// one walk, and returns whether that merge left the collection owed a
/// reindex.
async fn merge_at_v1_owes(
    db: Arc<DB<RegolithStore>>,
    store: Arc<RegolithStore>,
    v1: Arc<CollectionVersion>,
    revisions: usize,
) -> bool {
    db.settle_owed_reindexes().await.unwrap();
    assert!(db.owed_reindexes().await.unwrap().is_empty());

    let source = RegolithStore::in_memory()
        .unwrap()
        .new_txn(false)
        .await
        .unwrap();
    let shared = SharedTxn::new(source, storage::Crdts::default());
    let source_blocks = NamespaceView::new(shared.clone(), Namespace::Blockstore);
    let source_heads = NamespaceView::new(shared, Namespace::Headstore);
    let modified: rapidhash::RapidHashSet<String> = ["name".to_string()].into_iter().collect();
    let mut cids = Vec::new();
    let mut doc_id: Option<String> = None;
    let mut tip = None;
    for revision in 0..revisions {
        let mut doc = Document::new(v1.clone());
        doc.set("name", NormalValue::String(format!("Ada-{revision}")))
            .unwrap();
        if let Some(doc_id) = &doc_id {
            doc.set_id(document::DocID::from_string(doc_id).unwrap());
        }
        let written = db::block::builder::write_document_blocks(
            &source_blocks,
            &source_heads,
            &doc,
            &v1,
            db::block::builder::DocRef::new(1, 1),
            (revision > 0).then_some(&modified),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        cids.push(written.cid);
        cids.extend(written.field_cids.iter().copied());
        doc_id = Some(written.doc_id.clone());
        tip = Some((written.cid, written.block));
    }
    let (tip_cid, tip_block) = tip.expect("at least one revision");
    let doc_id = doc_id.expect("at least one revision");

    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    for cid in cids {
        let bytes = source_blocks.get(&cid.to_bytes()).await.unwrap().unwrap();
        blockstore.put(&cid, &bytes).await.unwrap();
    }
    let handler = DbMergeHandler::new(db.clone(), blockstore);
    let metadata = BlockMetadata::normal(&doc_id, &v1.collection_id, CREATOR, None, false);
    let outcome = handler
        .handle_block(&tip_cid, &tip_block, metadata)
        .await
        .unwrap();
    assert!(matches!(outcome, MergeOutcome::Merged), "{outcome:?}");
    let owed = db.owed_reindexes().await.unwrap();
    if !owed.is_empty() {
        assert_eq!(owed, [v1.collection_id.as_str()]);
    }
    !owed.is_empty()
}

async fn database(
    sdl: &str,
) -> (
    Arc<DB<RegolithStore>>,
    Arc<RegolithStore>,
    Arc<CollectionVersion>,
) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let mut raw = DB::from_arc(store.clone()).unwrap();
    raw.set_lens_store(Arc::new(MemoryTransformStore::new()));
    let db = Arc::new(raw);
    let v1 = db
        .add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .unwrap()
        .remove(0);
    (db, store, Arc::new(v1))
}

#[test]
fn a_lens_into_the_active_version_owes_a_reindex() {
    workers::block_on(async {
        let (db, store, v1) = database(USERS_SDL).await;
        let v2 = add_field(&db, "level").await;
        migrate(&db, &v1.version_id, &v2).await;
        assert!(merge_at_v1_owes(db, store, v1, 1).await);
    })
    .unwrap()
}

#[test]
fn a_collection_owed_a_reindex_is_still_found_by_its_root_id() {
    workers::block_on(async {
        let (db, store, v1) = database(USERS_SDL).await;
        let v2 = add_field(&db, "level").await;
        migrate(&db, &v1.version_id, &v2).await;
        let root = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .resolved_root_id();

        assert!(merge_at_v1_owes(db.clone(), store, v1, 1).await);

        let found = db.find_collection_by_root_id(root);
        assert_eq!(found.as_ref().map(|c| c.name()), Some("Users"));
    })
    .unwrap()
}

#[test]
fn a_lens_behind_an_unlensed_active_version_owes_a_reindex() {
    workers::block_on(async {
        let (db, store, v1) = database(USERS_SDL).await;
        let v2 = add_field(&db, "level").await;
        migrate(&db, &v1.version_id, &v2).await;
        let v3 = add_field(&db, "rank").await;
        assert_eq!(
            db.get_collection("Users").unwrap().unwrap().version_id(),
            v3,
            "the unlensed patch is the active version"
        );
        assert!(merge_at_v1_owes(db, store, v1, 1).await);
    })
    .unwrap()
}

#[test]
fn a_history_without_a_lens_owes_nothing() {
    workers::block_on(async {
        let (db, store, v1) = database(USERS_SDL).await;
        add_field(&db, "level").await;
        assert!(!merge_at_v1_owes(db, store, v1, 1).await);
    })
    .unwrap()
}

#[test]
fn a_walk_of_several_blocks_owes_a_reindex() {
    workers::block_on(async {
        let (db, store, v1) = database(USERS_SDL).await;
        let v2 = add_field(&db, "level").await;
        migrate(&db, &v1.version_id, &v2).await;
        assert!(merge_at_v1_owes(db, store, v1, 4).await);
    })
    .unwrap()
}

#[test]
fn a_full_text_only_collection_owes_its_reindex_after_merge() {
    workers::block_on(async {
        let (db, store, v1) = database(FULLTEXT_SDL).await;
        let v2 = add_field(&db, "level").await;
        migrate(&db, &v1.version_id, &v2).await;
        let active = db.get_collection("Users").unwrap().unwrap();
        assert!(active.schema().indexes.is_empty());
        assert!(!active.schema().fulltext_indexes.is_empty());
        assert!(merge_at_v1_owes(db, store, v1, 1).await);
    })
    .unwrap()
}

#[test]
fn a_stored_full_text_index_with_null_regular_indexes_owes_a_reindex() {
    workers::block_on(async {
        let (db, store, v1) = database(FULLTEXT_SDL).await;
        let v2 = add_field(&db, "level").await;
        migrate(&db, &v1.version_id, &v2).await;

        // A null list instead of an omitted one forces the merge to decode
        // the stored definition rather than reuse the cached bytes.
        let txn = db.new_txn(false).await.unwrap();
        {
            let system = txn.systemstore().unwrap();
            let key = CollectionKey::new(&v2).bytes();
            let mut wire: serde_json::Value =
                serde_json::from_slice(&system.get(&key).await.unwrap().unwrap()).unwrap();
            wire["Indexes"] = serde_json::Value::Null;
            system
                .set(&key, &serde_json::to_vec(&wire).unwrap())
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        let active = db.require_collection("Users").unwrap();
        let read = db.new_txn(true).await.unwrap();
        let stored = read
            .systemstore()
            .unwrap()
            .get(&CollectionKey::new(&v2).bytes())
            .await
            .unwrap()
            .unwrap();
        read.discard().unwrap();
        assert_ne!(
            serde_json::to_vec(active.schema()).unwrap().as_slice(),
            stored.as_ref(),
            "the stored definition must not take the cached-wire shortcut"
        );
        assert!(merge_at_v1_owes(db, store, v1, 1).await);
    })
    .unwrap()
}

#[test]
fn an_encrypted_only_collection_owes_no_secondary_index_rebuild() {
    workers::block_on(async {
        let (db, store, v1) = database("type Users { name: String @encryptedIndex }").await;
        let v2 = add_field(&db, "level").await;
        migrate(&db, &v1.version_id, &v2).await;
        let active = db.get_collection("Users").unwrap().unwrap();
        assert_ne!(active.version_id(), v1.version_id);
        assert!(!active.schema().encrypted_indexes.is_empty());
        assert!(active
            .schema()
            .previous_version
            .as_ref()
            .unwrap()
            .transform
            .is_some());
        assert!(!merge_at_v1_owes(db, store, v1, 1).await);
    })
    .unwrap()
}
