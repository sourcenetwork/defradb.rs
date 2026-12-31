//! Only a stored definition from an older node can carry null entries for
//! populated relations or a backfill cursor that already passed those rows.

use std::sync::Arc;

use db::definition::migration::format::{CURRENT_INDEX_FORMAT, INDEX_FORMAT_KEY};
use db::index::backfill::{encode_progress, BACKFILL_BATCH_DOCS};
use db::{AutoCommitMutator, IndexManager, DB};
use defra_core::{Action, ActionStatus, RequestContext};
use document::{DocID, Document, NormalValue};
use query::DocMutator;
use schema::{IndexDescription, IndexedFieldDescription};
use storage::corekv::Key;
use storage::keys::datastore::IndexedField;
use storage::keys::systemstore::{ActionProgressKey, CollectionKey};
use storage::keys::IndexDataStoreKey;
use storage::RegolithStore;

use crate::create::index_entries;

async fn posts(store: &RegolithStore) -> Arc<DB> {
    let db = Arc::new(DB::open(store.clone()).await.unwrap());
    db.add_collection(
        &RequestContext::ambient(),
        "type User { name: String posts: [Post] }
         type Post { title: String @index(name: \"titles\") author: User }",
    )
    .await
    .unwrap();
    db
}

fn foreign_key(author: &str) -> NormalValue {
    NormalValue::String(DocID::new_v0_from_seed(author).to_string())
}

fn post(db: &DB, title: &str, author: &str) -> Document {
    let mut doc = Document::new(db.require_collection("Post").unwrap().schema_arc());
    doc.set("title", NormalValue::String(title.to_owned()))
        .unwrap();
    doc.set("_authorID", foreign_key(author)).unwrap();
    doc
}

async fn install_old_index(db: &DB, collection: &str, field: &str) -> u32 {
    let mut schema = db.require_collection(collection).unwrap().schema().clone();
    let mut index = IndexDescription::new("legacy")
        .with_field(field, false)
        .as_unique();
    let id = schema
        .indexes
        .iter()
        .map(|index| index.id)
        .max()
        .unwrap_or(0)
        + 1;
    index.id = id;
    schema.indexes.push(index);
    let txn = db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .set(
            &CollectionKey::new(&schema.version_id).bytes(),
            &serde_json::to_vec(&schema).unwrap(),
        )
        .await
        .unwrap();
    txn.commit().await.unwrap();
    id
}

/// A cache load outside DB::open must neither rewrite an unreadable store
/// nor publish a usable null-key index on a readable one.
#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn loading_a_legacy_definition_checks_format_before_staging_a_build() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let (db, id) = old_posts(&store, false).await;
        let collection = db.get_collection("Post").unwrap().unwrap();
        let stamp = async |format: u32| {
            let txn = db.new_txn(false).await.unwrap();
            txn.systemstore()
                .unwrap()
                .set(INDEX_FORMAT_KEY, &format.to_be_bytes())
                .await
                .unwrap();
            txn.commit().await.unwrap();
        };
        stamp(CURRENT_INDEX_FORMAT + 1).await;
        let loaded = DB::new(store).unwrap();
        assert!(matches!(
            loaded.load_collections().await,
            Err(db::Error::UnsupportedIndexFormat { .. })
        ));
        assert!(loaded
            .list_index_actions(collection.collection_id())
            .await
            .unwrap()
            .is_empty());
        stamp(CURRENT_INDEX_FORMAT).await;
        loaded.load_collections().await.unwrap();
        let actions = loaded
            .list_index_actions(collection.collection_id())
            .await
            .unwrap();
        assert_eq!(actions[&id].status, ActionStatus::IN_PROGRESS);
        let schema = loaded.query_schema("Post").unwrap();
        assert!(!schema.indexes.iter().any(|index| index.id == id));
        let post = loaded.get_collection("Post").unwrap().unwrap();
        let index = post
            .get_indexes()
            .iter()
            .find(|index| index.id == id)
            .unwrap();
        assert_eq!(index.fields[0].name, "_authorID");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn a_primary_without_storage_is_never_ready() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = posts(&store).await;
        let id = install_old_index(&db, "Post", "author").await;
        let post = db.require_collection("Post").unwrap();
        let key = CollectionKey::new(post.version_id()).bytes();
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        let mut schema: schema::CollectionVersion =
            serde_json::from_slice(&system.get(&key).await.unwrap().unwrap()).unwrap();
        schema
            .fields
            .iter_mut()
            .find(|f| f.name == "_authorID")
            .unwrap()
            .id
            .clear();
        system
            .set(&key, &serde_json::to_vec(&schema).unwrap())
            .await
            .unwrap();
        drop(system);
        txn.commit().await.unwrap();
        drop(db);

        let db = Arc::new(DB::open(store).await.unwrap());
        db.resume_index_backfills().await.unwrap();
        let actions = db.list_index_actions(&schema.collection_id).await.unwrap();
        assert_eq!(actions[&id].status, ActionStatus::ERRORED);
        assert!(actions[&id].reason.contains("without a stored ID"));
        assert!(!db
            .query_schema("Post")
            .unwrap()
            .indexes
            .iter()
            .any(|i| i.id == id));
        db.drop_index("Post", "legacy").await.unwrap();
        for field in ["author", "_authorID"] {
            let result = db
                .ensure_ordinary_index(
                    "Post",
                    "missing",
                    vec![IndexedFieldDescription {
                        name: field.into(),
                        descending: false,
                    }],
                )
                .await;
            assert!(result.is_err_and(|e| e.to_string().contains("without a stored ID")));
        }
        assert!(!db.require_collection("Post").unwrap().has_index("missing"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn keeping_a_declared_index_compares_its_stored_terms() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let sdl = r#"type User { name: String posts: [Post] @index(name: "reverse") }
            type Post @index(name: "by_author", unique: true, includes: [{field: "author"}]) {
                title: String author: User
            }"#;
        let context = RequestContext::ambient();
        db.add_collection(&context, sdl).await.unwrap();
        let kept = db
            .add_collection_with(&context, sdl, schema::IfExists::KeepSame)
            .await
            .unwrap();
        for (name, index, field) in [
            ("User", "reverse", "posts"),
            ("Post", "by_author", "_authorID"),
        ] {
            let stored = db.require_collection(name).unwrap();
            let expected = stored.get_index(index).unwrap();
            assert_eq!(expected.fields[0].name, field);
            let returned = kept.iter().find(|c| c.name == name).unwrap();
            // The parser's optional kind and internal marker round-trip to
            // their canonical wire form when KeepSame reads the collection.
            let kept_index = returned.indexes.iter().find(|i| i.name == index).unwrap();
            assert_eq!(
                kept_index.clone().normalized(),
                expected.clone().normalized()
            );
        }
    })
    .unwrap()
}

async fn old_posts(store: &RegolithStore, duplicate: bool) -> (Arc<DB>, u32) {
    let db = posts(store).await;
    let mutator = AutoCommitMutator::new(db.clone());
    for (title, author) in [
        ("A", "alice"),
        ("B", if duplicate { "alice" } else { "bob" }),
    ] {
        mutator
            .create("Post", post(&db, title, author))
            .await
            .unwrap();
    }
    let id = install_old_index(&db, "Post", "author").await;
    (db, id)
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn opening_rebuilds_only_legacy_relation_keys_and_keeps_failures() {
    workers::block_on(async {
        for duplicate in [false, true] {
            let store = RegolithStore::in_memory().unwrap();
            let (db, id) = old_posts(&store, duplicate).await;
            let reverse = install_old_index(&db, "User", "posts").await;
            let posts = db.require_collection("Post").unwrap();
            let users = db.require_collection("User").unwrap();
            let titles = posts.get_index("titles").unwrap().id;
            let txn = db.new_txn(false).await.unwrap();
            {
                let data = txn.datastore().unwrap();
                let system = txn.systemstore().unwrap();
                // A full page and a tail. A witness under a different index
                // proves that opening did not clear the whole collection.
                for (index, count) in [(id, BACKFILL_BATCH_DOCS + 1), (titles, 1)] {
                    for doc in 1..=count {
                        let key = IndexDataStoreKey::with_doc_short_id(
                            posts.resolved_root_id(),
                            index,
                            vec![IndexedField::ascending(NormalValue::Null)],
                            doc as u64,
                        )
                        .try_bytes()
                        .unwrap();
                        data.set(&key, &[]).await.unwrap();
                    }
                }
                if duplicate {
                    let action = Action::BACKFILL_INDEX;
                    let subject = id.to_string();
                    drop(
                        db.stage_action(&system, posts.collection_id(), action, &subject)
                            .await
                            .unwrap(),
                    );
                    let key = ActionProgressKey::new(posts.collection_id(), action, &subject);
                    system
                        .set(&key.bytes(), &encode_progress(3, 2))
                        .await
                        .unwrap();
                }
            }
            txn.commit().await.unwrap();
            drop(db);
            let db = DB::open(store.clone()).await.unwrap();
            let actions = db.list_index_actions(posts.collection_id()).await.unwrap();
            assert_eq!(actions[&id].status, ActionStatus::IN_PROGRESS);
            assert_eq!(index_entries(&db, "Post", id).await, 0);
            assert_eq!(index_entries(&db, "Post", titles).await, 3);
            assert!(!db
                .query_schema("Post")
                .unwrap()
                .indexes
                .iter()
                .any(|i| i.id == id));
            // Stop between clearing and backfill. Opening again must finish
            // the strict build, not resume from the stale null watermark.
            drop(db);
            let db = DB::open(store.clone()).await.unwrap();
            db.resume_index_backfills().await.unwrap();
            drop(db);
            let db = Arc::new(DB::open(store).await.unwrap());
            let schema = db.require_collection("Post").unwrap();
            let rebuilt = schema.get_index("legacy").unwrap();
            assert_eq!(rebuilt.id, id);
            assert_eq!(rebuilt.fields[0].name, "_authorID");
            let actions = db.list_index_actions(posts.collection_id()).await.unwrap();
            if duplicate {
                assert_eq!(actions[&id].status, ActionStatus::ERRORED);
                assert!(actions[&id].reason.contains("can not index"));
            } else {
                assert!(!actions.contains_key(&id));
                assert_eq!(index_entries(&db, "Post", id).await, 2);
                let result = AutoCommitMutator::new(db.clone())
                    .create("Post", post(&db, "C", "alice"))
                    .await;
                assert!(result.is_err_and(|e| e.to_string().contains("violates unique index")));
            }
            assert_eq!(
                db.query_schema("Post")
                    .unwrap()
                    .indexes
                    .iter()
                    .any(|i| i.id == id),
                !duplicate
            );
            let actions = db.list_index_actions(users.collection_id()).await.unwrap();
            assert!(!actions.contains_key(&reverse));
            let unchanged = db.require_collection("User").unwrap();
            assert_eq!(
                unchanged.get_index("legacy").unwrap().fields[0].name,
                "posts"
            );
            db.drop_index("User", "legacy").await.unwrap();
            assert!(!db.require_collection("User").unwrap().has_index("legacy"));
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn reconciliation_matches_the_stored_foreign_key() {
    workers::block_on(async {
        let db = posts(&RegolithStore::in_memory().unwrap()).await;
        let fields = |name: &str| {
            vec![IndexedFieldDescription {
                name: name.to_owned(),
                descending: true,
            }]
        };
        let index = db
            .ensure_ordinary_index("Post", "posts_by_author", fields("author"))
            .await
            .unwrap();
        assert_eq!(index.fields, fields("_authorID"));
        for name in ["author", "_authorID"] {
            let existing = db
                .ensure_ordinary_index("Post", "posts_by_author", fields(name))
                .await
                .unwrap();
            assert_eq!(existing, index);
        }
        let schema = db.require_collection("Post").unwrap();
        let manager = IndexManager::new(schema.resolved_root_id());
        let alias = IndexDescription::new("alias").with_field("author", false);
        let values = manager
            .extract_index_values(&post(&db, "A", "alice"), &alias, schema.schema())
            .unwrap();
        assert_eq!(values, [vec![foreign_key("alice")]]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn a_null_projection_does_not_hide_a_change_of_author() {
    workers::block_on(async {
        let db = posts(&RegolithStore::in_memory().unwrap()).await;
        let collection = db.require_collection("Post").unwrap();
        let schema = collection.schema();
        let txn = db.new_txn(false).await.unwrap();
        let store = txn.datastore().unwrap();
        let mut manager = IndexManager::new(collection.resolved_root_id());
        manager
            .create_index(
                &store,
                "Post",
                "by_author".into(),
                vec![IndexedFieldDescription {
                    name: "author".into(),
                    descending: false,
                }],
                true,
            )
            .await
            .unwrap();

        let mut old = post(&db, "A", "alice");
        let mut new = post(&db, "A", "bob");
        old.set("author", NormalValue::Null).unwrap();
        new.set("author", NormalValue::Null).unwrap();
        manager
            .on_document_create(&store, &old, 1, schema)
            .await
            .unwrap();
        manager
            .on_document_update(&store, &old, &new, 1, schema)
            .await
            .unwrap();

        manager
            .on_document_create(&store, &post(&db, "B", "alice"), 2, schema)
            .await
            .expect("the old author is free");
        let error = manager
            .on_document_create(&store, &post(&db, "C", "bob"), 3, schema)
            .await
            .expect_err("the new author belongs to A");
        assert!(matches!(
            error,
            db::Error::Storage(storage::Error::UniqueConstraintViolation)
        ));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn activating_a_legacy_version_does_not_elect_a_unique_winner() {
    workers::block_on(async {
        let (db, id) = old_posts(&RegolithStore::in_memory().unwrap(), true).await;
        let posts = db.require_collection("Post").unwrap();
        db.set_active_collection_version(posts.version_id())
            .await
            .unwrap();
        let actions = db.list_index_actions(posts.collection_id()).await.unwrap();
        assert_eq!(actions[&id].status, ActionStatus::ERRORED);
        assert!(actions[&id].reason.contains("can not index"));
        assert!(!db
            .query_schema("Post")
            .unwrap()
            .indexes
            .iter()
            .any(|i| i.id == id));
    })
    .unwrap();
}
