//! `@docIDBitmap` is opt-in: a collection without it keeps no bitmap and no
//! count reads one; a new root starts with an empty built bitmap, and an older
//! root is rebuilt from its documents at the next open; a patch that turns the
//! flag off deletes the bitmap in the patch's transaction.

use crate::common::schema::parsed;
use db::{AutoCommitFetcher, AutoCommitMutator, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::{DocFetcher, DocMutator};
use std::sync::Arc;
use storage::corekv::Key;
use storage::keys::{DocIDBitmapBuiltKey, DocIDBitmapKey};
use storage::merge::docid_bitmap::state_from_ids;
use storage::RegolithStore;

pub(super) const PLAIN_SDL: &str = "type Users { name: String }";
pub(super) const BITMAP_SDL: &str = "type Users @docIDBitmap { name: String }";

/// The version `sdl` defines, so a document built from it carries the same
/// IDs the stored collection has.
fn users(sdl: &str) -> schema::CollectionVersion {
    parsed(sdl)
}

pub(super) async fn create_user(db: &Arc<DB>, name: &str) -> document::DocID {
    let mut doc = Document::new(users(BITMAP_SDL));
    doc.set("name", NormalValue::String(name.to_owned()))
        .unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .create("Users", doc)
        .await
        .unwrap()
        .doc_id
}

/// Whether the store holds the collection's bitmap value and its built marker.
pub(super) async fn bitmap_keys(db: &Arc<DB>, short_id: u32) -> (bool, bool) {
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let value = datastore
        .get(&DocIDBitmapKey::new(short_id).bytes())
        .await
        .unwrap()
        .is_some();
    let built = datastore
        .get(&DocIDBitmapBuiltKey::new(short_id).bytes())
        .await
        .unwrap()
        .is_some();
    let _ = txn.discard();
    (value, built)
}

pub(super) async fn count(db: &Arc<DB>) -> Option<u64> {
    AutoCommitFetcher::new(Arc::clone(db))
        .count_all_live("Users")
        .await
        .unwrap()
}

/// A collection without `@docIDBitmap` keeps no bitmap, so no count reads one
/// and every write pays nothing for it.
#[test]
fn a_collection_without_the_directive_keeps_no_bitmap() {
    workers::block_on(async {
        let db = Arc::new(
            DB::open_from_arc(Arc::new(RegolithStore::in_memory().unwrap()))
                .await
                .unwrap(),
        );
        db.add_collection(&RequestContext::ambient(), PLAIN_SDL)
            .await
            .unwrap();
        let short_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .resolved_root_id();

        for name in ["alice", "bob"] {
            let mut doc = Document::new(users(PLAIN_SDL));
            doc.set("name", NormalValue::String(name.into())).unwrap();
            AutoCommitMutator::new(Arc::clone(&db))
                .create("Users", doc)
                .await
                .unwrap();
        }

        assert_eq!(bitmap_keys(&db, short_id).await, (false, false));
        assert_eq!(count(&db).await, None);
        // The scan the caller falls back to is right.
        assert_eq!(
            AutoCommitFetcher::new(Arc::clone(&db))
                .get_all("Users")
                .await
                .unwrap()
                .len(),
            2
        );
    })
    .unwrap();
}

/// A flagged collection is rebuilt at the next open from the documents the
/// store already holds, and only then answers a count from the bitmap.
#[test]
fn enabling_at_the_next_open_rebuilds_from_the_stored_documents() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), PLAIN_SDL)
            .await
            .unwrap();
        let short_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .resolved_root_id();
        for name in ["alice", "bob"] {
            let mut doc = Document::new(users(PLAIN_SDL));
            doc.set("name", NormalValue::String(name.into())).unwrap();
            AutoCommitMutator::new(Arc::clone(&db))
                .create("Users", doc)
                .await
                .unwrap();
        }
        assert_eq!(bitmap_keys(&db, short_id).await, (false, false));

        // Enabling is a patch of the stored version, effective at the next open.
        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Users/DocIDBitmap","value":true}]"#,
            None,
        )
        .await
        .unwrap();
        assert!(
            db.get_collection("Users")
                .unwrap()
                .unwrap()
                .schema()
                .docid_bitmap
        );
        // This open built none, so its count still has none to read.
        assert_eq!(bitmap_keys(&db, short_id).await, (false, false));
        assert_eq!(count(&db).await, None);
        drop(db);

        let reopened = Arc::new(DB::open_from_arc(store).await.unwrap());
        assert_eq!(bitmap_keys(&reopened, short_id).await, (true, true));
        assert_eq!(count(&reopened).await, Some(2));

        // After the rebuild the writes keep it in step.
        let carol = create_user(&reopened, "carol").await;
        assert_eq!(count(&reopened).await, Some(3));
        AutoCommitMutator::new(Arc::clone(&reopened))
            .delete("Users", &carol)
            .await
            .unwrap();
        assert_eq!(count(&reopened).await, Some(2));
    })
    .unwrap();
}

/// Clearing the flag deletes the value and the marker in the patch's
/// transaction, so no later count reads a bitmap the collection dropped.
#[test]
fn disabling_deletes_the_bitmap_in_the_patch() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), BITMAP_SDL)
            .await
            .unwrap();
        let short_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .resolved_root_id();
        assert_eq!(bitmap_keys(&db, short_id).await, (true, true));

        create_user(&db, "alice").await;
        assert_eq!(count(&db).await, Some(1));

        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"replace","path":"/Users/DocIDBitmap","value":false}]"#,
            None,
        )
        .await
        .unwrap();
        assert_eq!(bitmap_keys(&db, short_id).await, (false, false));
        assert_eq!(count(&db).await, None);
        drop(db);

        // An open of the store leaves the flag off: the rows are the only
        // source a count has.
        let reopened = Arc::new(DB::open_from_arc(store).await.unwrap());
        assert_eq!(bitmap_keys(&reopened, short_id).await, (false, false));
        assert_eq!(count(&reopened).await, None);
    })
    .unwrap();
}

/// A stored bitmap the rows disagree with is rebuilt rather than trusted: the
/// open replaces the value instead of merging onto it.
#[test]
fn a_stale_stored_bitmap_is_rebuilt_at_open() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), BITMAP_SDL)
            .await
            .unwrap();
        let short_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .resolved_root_id();
        create_user(&db, "alice").await;
        create_user(&db, "bob").await;

        // A value that claims three documents are live, one of them short ID
        // 99 which no row holds: the rows say two.
        let txn = db.new_txn(false).await.unwrap();
        txn.datastore()
            .unwrap()
            .set(
                &DocIDBitmapKey::new(short_id).bytes(),
                &state_from_ids([1u64, 2, 99], []),
            )
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert_eq!(count(&db).await, Some(3));
        drop(db);

        let reopened = Arc::new(DB::open_from_arc(store).await.unwrap());
        assert_eq!(count(&reopened).await, Some(2));
    })
    .unwrap();
}

/// A patch that gives two versions of one collection different `@docIDBitmap`
/// values is refused, naming the collection: one root cannot keep a bitmap and
/// not keep it at once.
#[test]
fn a_patch_that_disagrees_across_one_roots_versions_is_refused() {
    workers::block_on(async {
        let db = Arc::new(
            DB::open_from_arc(Arc::new(RegolithStore::in_memory().unwrap()))
                .await
                .unwrap(),
        );
        let context = RequestContext::ambient();
        db.add_collection(&context, PLAIN_SDL).await.unwrap();
        let first = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_string();
        // A second version of the same collection, still unflagged.
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let second = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_string();
        assert_ne!(first, second);

        let error = db
            .patch_collection(
                &context,
                &format!(
                    r#"[{{"op":"add","path":"/{first}/DocIDBitmap","value":true}},{{"op":"add","path":"/{second}/DocIDBitmap","value":false}}]"#
                ),
                None,
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("different @docIDBitmap values. Collection: Users"),
            "unexpected error: {error}"
        );
        // The refusal left both versions as they were.
        assert!(!db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .docid_bitmap);
    })
    .unwrap();
}

/// Writing the flag on one version of a root sets it on every version, so
/// activating another version later keeps the same count meaning.
#[test]
fn a_patch_writes_the_flag_on_every_version_of_the_root() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, PLAIN_SDL).await.unwrap();
        let short_id = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .resolved_root_id();
        let first = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_string();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let second = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_string();

        db.patch_collection(
            &context,
            &format!(r#"[{{"op":"add","path":"/{second}/DocIDBitmap","value":true}}]"#),
            None,
        )
        .await
        .unwrap();
        for version_id in [&first, &second] {
            let version = db
                .get_collection_by_version_id_full(version_id)
                .await
                .unwrap()
                .unwrap();
            assert!(
                version.schema().docid_bitmap,
                "version {version_id} carries the root's flag"
            );
        }
        // Activating the older version keeps the root's bitmap, which the open
        // after the patch built.
        drop(db);
        let reopened = Arc::new(DB::open_from_arc(store).await.unwrap());
        assert_eq!(bitmap_keys(&reopened, short_id).await, (true, true));
        reopened
            .set_active_collection_version_as(&context, &first)
            .await
            .unwrap();
        assert_eq!(
            AutoCommitFetcher::new(Arc::clone(&reopened))
                .count_all_live("Users")
                .await
                .unwrap(),
            Some(0)
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn a_document_created_through_the_datastore_is_counted_live() {
    workers::block_on(async {
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        db.add_collection(&RequestContext::ambient(), BITMAP_SDL)
            .await
            .unwrap();
        create_user(&db, "alice").await;
        let collection = db.get_collection("Users").unwrap().unwrap();

        let txn = db.new_txn(false).await.unwrap();
        {
            let datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();
            let mut doc = Document::new(users(BITMAP_SDL));
            doc.set("name", NormalValue::String("bob".to_owned()))
                .unwrap();
            let hash = multihash::Multihash::<64>::wrap(
                defra_core::SHA2_256_CODE,
                &<sha2::Sha256 as sha2::Digest>::digest(b"created-through-the-datastore"),
            )
            .unwrap();
            doc.set_id(document::DocID::new_v0(cid::Cid::new_v1(0x55, hash)));
            let doc_short_id = db::docid::map::next_doc_short_id(&systemstore)
                .await
                .unwrap();
            collection
                .create_with_datastore(&datastore, &doc, doc_short_id)
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        assert_eq!(count(&db).await, Some(2));
    })
    .unwrap();
}
