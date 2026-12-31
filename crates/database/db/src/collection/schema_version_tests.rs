//! Every writer of a collection view advances the committed schema version,
//! and a transaction that changed no schema answers the view of the version
//! its snapshot sees.
//!
//! The version is what a cache of decoded definitions keys on, so a writer
//! that changed a definition without advancing it would leave every
//! schema-unchanged transaction answering the previous definition. Each test
//! below is one such writer: it makes its change, opens a transaction
//! afterwards, and requires the provider to answer the change.

use std::sync::Arc;

use crate::collection::provider::TxnCollectionProvider;
use crate::collection::Collection;
use crate::database::DB;
use crate::txn::{reclaim, DbTxn, LentTxn};
use crate::DbCollectionProvider;
use crate::DbTransactionRegistry;
use crate::LensedAutoCommitFetcher;
use defra_core::RequestContext;
use lens::{LensConfig, LensModule};
use query::fetcher::CollectionProvider;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::{CType, CollectionVersion, FieldDescription, FieldKind, IndexedFieldDescription};
use storage::corekv::Key;
use storage::keys::systemstore::{CollectionKey, CollectionNameKey};
use storage::RegolithStore;

const SDL: &str = "type Users { name: String @index age: Int }";

async fn db() -> Arc<DB> {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    db
}

fn empty_module() -> LensModule {
    LensModule::from_bytes(vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00])
}

/// The collections a transaction opened now answers, through its own provider.
async fn view(db: &Arc<DB>) -> Vec<Arc<CollectionVersion>> {
    let txn: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
    let collections = view_through(db, &txn).await;
    reclaim(txn).unwrap().discard().unwrap();
    collections
}

/// The collections `txn` answers, through the provider a request on it would
/// be given.
async fn view_through(db: &Arc<DB>, txn: &LentTxn) -> Vec<Arc<CollectionVersion>> {
    let provider = TxnCollectionProvider::new(Arc::clone(db), txn);
    let mut names = provider.list_collections().await.unwrap();
    names.sort_unstable();
    let mut collections = Vec::new();
    for name in names {
        collections.push(provider.get_collection(&name).await.unwrap().unwrap());
    }
    collections
}

fn users(collections: &[Arc<CollectionVersion>]) -> &CollectionVersion {
    collections
        .iter()
        .find(|collection| collection.name == "Users")
        .expect("the view holds Users")
}

fn has_field(collection: &CollectionVersion, name: &str) -> bool {
    collection.fields.iter().any(|field| field.name == name)
}

#[test]
fn a_patch_that_adds_a_field_is_visible_to_a_transaction_started_after_it() {
    workers::block_on(async {
        let db = db().await;
        let before = view(&db).await;
        assert!(!has_field(users(&before), "nickname"));

        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"nickname","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();

        let after = view(&db).await;
        assert!(has_field(users(&after), "nickname"));
    })
    .unwrap()
}

#[test]
fn an_added_collection_is_visible_to_a_transaction_started_after_it() {
    workers::block_on(async {
        let db = db().await;
        assert!(!view(&db)
            .await
            .iter()
            .any(|collection| collection.name == "Books"));

        db.add_collection(&RequestContext::ambient(), "type Books { title: String }")
            .await
            .unwrap();

        assert!(view(&db)
            .await
            .iter()
            .any(|collection| collection.name == "Books"));
    })
    .unwrap()
}

#[test]
fn an_index_created_after_a_view_is_built_is_visible_to_the_next_transaction() {
    workers::block_on(async {
        let db = db().await;
        assert_eq!(users(&view(&db).await).indexes.len(), 1);

        db.create_index(
            "Users",
            Some("by_age"),
            vec![IndexedFieldDescription {
                name: "age".into(),
                descending: false,
            }],
            schema::IndexKind::default(),
        )
        .await
        .unwrap();

        assert_eq!(users(&view(&db).await).indexes.len(), 2);
    })
    .unwrap()
}

#[test]
fn an_index_dropped_after_a_view_is_built_is_gone_from_the_next_transaction() {
    workers::block_on(async {
        let db = db().await;
        assert_eq!(users(&view(&db).await).indexes.len(), 1);

        db.drop_index("Users", "Users_name_ASC").await.unwrap();

        assert!(users(&view(&db).await).indexes.is_empty());
    })
    .unwrap()
}

/// A staged migration writes collection keys but names no collection, so the
/// check is on the version it advanced: a transaction opened afterwards reads
/// a newer version, and one opened before reads the one it began at.
#[test]
fn a_staged_migration_advances_the_committed_version() {
    workers::block_on(async {
        let db = db().await;
        let before = {
            let txn: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
            let version = txn.schema_version().await.unwrap().unwrap();
            reclaim(txn).unwrap().discard().unwrap();
            version
        };
        let source = users(&view(&db).await).version_id.clone();

        db.set_migration(
            LensConfig::new(&source, "members-next", empty_module()),
            None,
        )
        .await
        .unwrap();

        let txn: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
        let after = txn.schema_version().await.unwrap().unwrap();
        reclaim(txn).unwrap().discard().unwrap();
        assert!(after > before, "the migration did not advance {before}");
    })
    .unwrap()
}

#[test]
fn an_active_version_change_is_visible_to_a_transaction_started_after_it() {
    workers::block_on(async {
        let db = db().await;
        let first = users(&view(&db).await).version_id.clone();
        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"nickname","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();
        let patched = users(&view(&db).await).version_id.clone();
        assert_ne!(patched, first);

        db.set_active_collection_version(&first).await.unwrap();

        assert_eq!(users(&view(&db).await).version_id, first);
        assert!(!has_field(users(&view(&db).await), "nickname"));
    })
    .unwrap()
}

/// A definition written straight into the store, the way a sync or a repair
/// writes one, still moves the version the next transaction reads.
#[test]
fn a_definition_written_straight_to_the_store_is_visible_to_the_next_transaction() {
    workers::block_on(async {
        let db = db().await;
        let before = view(&db).await;
        let mut schema = (*users(&before)).clone();
        schema.fields.push(FieldDescription::new(
            "99",
            "nickname",
            FieldKind::string(),
            CType::LwwRegister,
        ));
        schema.version_id = "sideloaded-version".into();

        let txn = db.new_txn(false).await.unwrap();
        {
            let systemstore = txn.systemstore().unwrap();
            let name_key = CollectionNameKey::new("Users");
            systemstore
                .set(&name_key.bytes(), schema.version_id.as_bytes())
                .await
                .unwrap();
            systemstore
                .set(
                    &CollectionKey::new(&schema.version_id).bytes(),
                    &serde_json::to_vec(&schema).unwrap(),
                )
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        let after = view(&db).await;
        assert!(has_field(users(&after), "nickname"));
        assert_eq!(users(&after).version_id, "sideloaded-version");
    })
    .unwrap()
}

/// A rollback of a schema write does not leave the version advanced ahead of
/// the store: the write after it advances the version again, so a definition
/// that commits still moves it.
#[test]
fn a_schema_write_after_a_rollback_still_advances_the_version() {
    workers::block_on(async {
        let db = db().await;
        let before = {
            let txn: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
            let version = txn.schema_version().await.unwrap().unwrap();
            reclaim(txn).unwrap().discard().unwrap();
            version
        };
        let mut txn = db.new_txn(false).await.unwrap();
        txn.make_explicit();
        txn.set_statement_savepoint().unwrap();
        txn.systemstore()
            .unwrap()
            .set(&CollectionNameKey::new("Rolled").bytes(), b"v")
            .await
            .unwrap();
        txn.rollback_statement_savepoint().unwrap();
        // The write after the rollback is the one that must land and bump.
        txn.systemstore()
            .unwrap()
            .set(&CollectionNameKey::new("Kept").bytes(), b"v")
            .await
            .unwrap();
        txn.force_commit().await.unwrap();

        let after = {
            let txn: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
            let version = txn.schema_version().await.unwrap().unwrap();
            reclaim(txn).unwrap().discard().unwrap();
            version
        };
        assert!(
            after > before,
            "a schema write after a rollback did not advance {before} ({after})"
        );
    })
    .unwrap()
}

/// A build for an older version never replaces a newer one: a transaction
/// that opened before the change and reads late does not make the next
/// transaction on the current version rebuild.
#[test]
fn a_build_for_an_older_version_does_not_replace_a_newer_one() {
    workers::block_on(async {
        let db = db().await;
        let _ = view(&db).await;
        let builds = db.schema_views.build_count();

        // Hold a read-only transaction at the current version, then move it.
        let old: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
        db.add_collection(&RequestContext::ambient(), "type Books { title: String }")
            .await
            .unwrap();
        let _ = view(&db).await;
        assert_eq!(db.schema_views.build_count(), builds + 1);

        // The old transaction reads its own (older) view: it builds, but the
        // newer view stays current.
        let _ = view_through(&db, &old).await;
        reclaim(old).unwrap().discard().unwrap();
        assert_eq!(
            db.schema_views.refusal_count(),
            1,
            "the older build was not counted as refused"
        );

        let current = view(&db).await;
        assert_eq!(
            db.schema_views.build_count(),
            builds + 2,
            "the older build replaced the current view"
        );
        assert!(current.iter().any(|collection| collection.name == "Books"));
    })
    .unwrap()
}

/// A transaction that started before a change keeps answering its snapshot,
/// both while the change commits and after it.
#[test]
fn a_transaction_that_started_before_a_change_keeps_its_view() {
    workers::block_on(async {
        let db = db().await;
        let txn: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
        let provider = TxnCollectionProvider::new(Arc::clone(&db), &txn);
        let before = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(!has_field(&before, "nickname"));

        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"nickname","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();

        // Still its snapshot's definition, after the change committed.
        let after_commit = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(!has_field(&after_commit, "nickname"));

        // And a transaction opened now sees the change.
        assert!(has_field(users(&view(&db).await), "nickname"));

        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

/// A second transaction on the same committed version reads no definition
/// key: the view the first one materialized answers it.
#[test]
fn a_second_transaction_on_the_same_version_reuses_the_view() {
    workers::block_on(async {
        let db = db().await;
        let builds = || db.schema_views.build_count();

        let first = view(&db).await;
        assert_eq!(builds(), 1, "the first transaction materializes the view");

        let second = view(&db).await;
        assert_eq!(builds(), 1, "the second transaction re-read the store");
        assert_eq!(
            first
                .iter()
                .map(|collection| (&collection.name, &collection.version_id))
                .collect::<Vec<_>>(),
            second
                .iter()
                .map(|collection| (&collection.name, &collection.version_id))
                .collect::<Vec<_>>()
        );

        // A change moves the version, so the next transaction builds again and
        // answers the new view.
        db.add_collection(&RequestContext::ambient(), "type Books { title: String }")
            .await
            .unwrap();
        let third = view(&db).await;
        assert_eq!(builds(), 2, "a new version was not read from the store");
        assert!(third.iter().any(|collection| collection.name == "Books"));
    })
    .unwrap()
}

/// A writable transaction is never served from the shared view: it answers
/// the committed handle (or its own uncommitted state), which is what PR
/// #3897 put in place and this change leaves alone.
#[test]
fn a_writable_transaction_is_not_served_from_the_shared_view() {
    workers::block_on(async {
        let db = db().await;
        let builds = || db.schema_views.build_count();
        let committed = db.query_schema("Users").unwrap();
        let txn: LentTxn = Arc::new(db.new_txn(false).await.unwrap());
        let provider = TxnCollectionProvider::new(Arc::clone(&db), &txn);
        let answered = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&answered, &committed));
        assert_eq!(builds(), 0, "a writable transaction built the shared view");

        // A schema write in the transaction keeps it off the shared view too.
        {
            let systemstore = txn.systemstore().unwrap();
            systemstore
                .set(&CollectionNameKey::new("Stale").bytes(), b"v")
                .await
                .unwrap();
        }
        let after_write = provider.get_collection("Users").await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&after_write, &committed));
        assert_eq!(builds(), 0);

        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

/// The runner over a node, which is what a GraphQL client reaches.
fn runner(db: &Arc<DB>) -> QueryRunner {
    QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(db)),
        DbCollectionProvider::new_arc(Arc::clone(db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(db))),
    )
    .with_mutator(Arc::new(crate::write::autocommit::AutoCommitMutator::new(
        Arc::clone(db),
    )))
}

/// A query after a patch sees the new field, at the GraphQL layer.
#[test]
fn a_query_after_a_patch_sees_the_new_field() {
    workers::block_on(async {
        let db = db().await;
        let runner = runner(&db);
        // Warm the shared view first: without this, the first transaction
        // after the patch would build the view anyway and the test would pass
        // even if the patch never advanced the version.
        let _ = view(&db).await;

        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"nickname","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();

        let handle = runner.begin_txn(true).await.unwrap();
        let response = runner
            .execute_in_txn(
                QueryRequest::new(
                    r#"query($c: String) { Users(filter: {nickname: {_eq: $c}}) { name } }"#,
                )
                .with_variables(serde_json::json!({ "c": "nick" })),
                &handle,
            )
            .await;
        runner.discard_txn(&handle).await.unwrap();
        assert!(
            response.errors.is_empty(),
            "the patched field was refused: {:?}",
            response.errors
        );
    })
    .unwrap()
}

/// An explicit transaction keeps its snapshot's schema across a change, at the
/// GraphQL layer: a statement naming a field added after it began is refused.
#[test]
fn an_explicit_transaction_keeps_its_snapshots_schema() {
    workers::block_on(async {
        let db = db().await;
        let runner = runner(&db);
        let _ = view(&db).await;
        let handle = runner.begin_txn(true).await.unwrap();

        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"nickname","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();

        let stale = runner
            .execute_in_txn(
                QueryRequest::new(
                    r#"query($n: String) { Users(filter: {nickname: {_eq: $n}}) { name } }"#,
                )
                .with_variables(serde_json::json!({ "n": "nick" })),
                &handle,
            )
            .await;
        assert!(!stale.errors.is_empty(), "{:?}", stale.data);
        assert!(
            stale
                .errors
                .iter()
                .any(|error| error.message.contains("Unknown field")),
            "the snapshot's schema was not kept: {:?}",
            stale.errors
        );

        runner.discard_txn(&handle).await.unwrap();

        let fresh = runner.begin_txn(true).await.unwrap();
        let answered = runner
            .execute_in_txn(
                QueryRequest::new(
                    r#"query($n: String) { Users(filter: {nickname: {_eq: $n}}) { name } }"#,
                )
                .with_variables(serde_json::json!({ "n": "nick" })),
                &fresh,
            )
            .await;
        runner.discard_txn(&fresh).await.unwrap();
        assert!(answered.errors.is_empty(), "{:?}", answered.errors);
    })
    .unwrap()
}

/// A placeholder rename leaves the definition named `Actors` under the
/// registered key `Users`. A read-only transaction's view answers that
/// registered name, as the per-collection path does, and never the
/// definition's own name, which has no key: a client listing or looking up
/// the collection sees `Users`, and `Actors` is not found.
#[test]
fn a_renamed_collection_is_answered_by_its_registered_name() {
    workers::block_on(async {
        let db = db().await;
        let _ = view(&db).await;

        for ops in [
            r#"[{"op":"replace","path":"/Users/IsPlaceholder","value":true}]"#,
            r#"[{"op":"replace","path":"/Users/Name","value":"Actors"},
                {"op":"replace","path":"/Users/IsPlaceholder","value":false}]"#,
        ] {
            db.patch_collection(&RequestContext::ambient(), ops, None)
                .await
                .unwrap();
        }

        // The definition is `Actors`; the name key still says `Users`.
        let renamed = db.get_collection("Users").unwrap().expect("registered");
        assert_eq!(renamed.name(), "Actors");

        let txn: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
        let provider = TxnCollectionProvider::new(Arc::clone(&db), &txn);
        let names = provider.list_collections().await.unwrap();
        assert_eq!(
            names,
            vec!["Users".to_string()],
            "the view lists the registered name, not the definition's"
        );
        let answered = provider
            .get_collection("Users")
            .await
            .unwrap()
            .expect("the registered name answers");
        assert_eq!(answered.name, "Actors", "the definition keeps its own name");
        assert!(
            provider.get_collection("Actors").await.unwrap().is_none(),
            "the definition's name has no registered key"
        );
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

/// Two registered lists, `A` and `Z`, whose definitions a pair of placeholder
/// renames leaves named `Z` and `Y`. Loading `A` first must not answer a later
/// lookup of registered `Z` with `A`'s definition: each lookup is cached under
/// the registered name it was made for, never the definition's own.
#[test]
fn a_definition_named_like_another_key_does_not_answer_it() {
    workers::block_on(async {
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            "type A { one: String } type Z { two: String }",
        )
        .await
        .unwrap();

        for ops in [
            r#"[{"op":"replace","path":"/Z/IsPlaceholder","value":true}]"#,
            r#"[{"op":"replace","path":"/Z/Name","value":"Y"},
                {"op":"replace","path":"/Z/IsPlaceholder","value":false}]"#,
            r#"[{"op":"replace","path":"/A/IsPlaceholder","value":true}]"#,
            r#"[{"op":"replace","path":"/A/Name","value":"Z"},
                {"op":"replace","path":"/A/IsPlaceholder","value":false}]"#,
        ] {
            db.patch_collection(&RequestContext::ambient(), ops, None)
                .await
                .unwrap();
        }
        assert_eq!(db.get_collection("A").unwrap().unwrap().name(), "Z");
        assert_eq!(db.get_collection("Z").unwrap().unwrap().name(), "Y");

        let txn: LentTxn = Arc::new(db.new_txn(true).await.unwrap());
        let provider = TxnCollectionProvider::new(Arc::clone(&db), &txn);
        let names = provider.list_collections().await.unwrap();
        assert_eq!(names, vec!["A".to_string(), "Z".to_string()]);
        // In this order: `A` first, whose definition is named `Z`.
        let a = provider.get_collection("A").await.unwrap().unwrap();
        assert_eq!(a.name, "Z");
        let z = provider.get_collection("Z").await.unwrap().unwrap();
        assert_eq!(
            z.name, "Y",
            "registered Z answered A's definition, which is named Z"
        );
        assert!(
            z.fields.iter().any(|field| field.name == "two"),
            "registered Z did not answer its own definition"
        );
        reclaim(txn).unwrap().discard().unwrap();
    })
    .unwrap()
}

/// The collection a load of `Users` through `txn` answers, as every fetcher
/// loads it.
async fn loaded(txn: &DbTxn) -> Collection {
    crate::collection::loader::get_collection_with_lazy_load(txn, "Users")
        .await
        .unwrap()
        .0
}

/// The collection kept for `Users` at the version `txn` sees.
async fn kept(txn: &DbTxn) -> Option<Arc<Collection>> {
    let (version, committed) = txn.committed_collections().await.unwrap()?;
    committed.get(version, "Users")
}

#[test]
fn a_load_is_kept_for_the_next_read_only_transaction() {
    workers::block_on(async {
        let db = db().await;
        let first = db.new_txn(true).await.unwrap();
        assert!(kept(&first).await.is_none());
        let answered = loaded(&first).await;

        let second = db.new_txn(true).await.unwrap();
        assert!(kept(&second).await.is_some(), "the first load was not kept");
        // A load of its own would have built a definition of its own.
        assert!(Arc::ptr_eq(
            &loaded(&second).await.schema_for_queries(),
            &answered.schema_for_queries()
        ));
        first.discard().unwrap();
        second.discard().unwrap();
    })
    .unwrap()
}

/// Keeping a load copies the cache, so a view build, which loads every
/// collection, keeps all of them in one copy.
#[test]
fn a_view_build_keeps_all_of_its_loads_at_once() {
    workers::block_on(async {
        let db = db().await;
        for name in ["Books", "Films", "Songs"] {
            db.add_collection(
                &RequestContext::ambient(),
                &format!("type {name} {{ title: String }}"),
            )
            .await
            .unwrap();
        }
        let before = db.collections.committed.publishes();
        assert_eq!(view(&db).await.len(), 4);
        assert_eq!(db.collections.committed.publishes(), before + 1);

        let txn = db.new_txn(true).await.unwrap();
        let (version, committed) = txn.committed_collections().await.unwrap().unwrap();
        for name in ["Users", "Books", "Films", "Songs"] {
            assert!(committed.get(version, name).is_some(), "{name} is not kept");
        }
        txn.discard().unwrap();
    })
    .unwrap()
}

/// Two snapshots, one on each side of a change, each load their own
/// definition, whichever of them loaded last.
#[test]
fn a_kept_load_never_answers_a_snapshot_of_another_version() {
    workers::block_on(async {
        let db = db().await;
        let warm = db.new_txn(true).await.unwrap();
        loaded(&warm).await;
        warm.discard().unwrap();

        let old = db.new_txn(true).await.unwrap();
        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"nickname","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();
        let new = db.new_txn(true).await.unwrap();
        assert!(has_field(loaded(&new).await.schema(), "nickname"));
        assert!(!has_field(loaded(&old).await.schema(), "nickname"));
        let newer = db.new_txn(true).await.unwrap();
        assert!(has_field(loaded(&newer).await.schema(), "nickname"));
        for txn in [old, new, newer] {
            txn.discard().unwrap();
        }
    })
    .unwrap()
}

/// Whether an index answers queries is part of what is kept.
#[test]
fn a_kept_load_follows_the_indexes() {
    workers::block_on(async {
        let db = db().await;
        let indexes = || async {
            let txn = db.new_txn(true).await.unwrap();
            let indexes = loaded(&txn).await.schema_for_queries().indexes.len();
            txn.discard().unwrap();
            indexes
        };
        assert_eq!(indexes().await, 1);
        db.drop_index("Users", "Users_name_ASC").await.unwrap();
        assert_eq!(indexes().await, 0);
    })
    .unwrap()
}

/// A transaction that writes loads its definitions itself: its commit
/// validates those reads, and what it staged is not committed.
#[test]
fn a_writable_transaction_neither_uses_nor_keeps_a_load() {
    workers::block_on(async {
        let db = db().await;
        let txn = db.new_txn(false).await.unwrap();
        loaded(&txn).await;
        assert!(txn.committed_collections().await.unwrap().is_none());
        txn.discard().unwrap();

        let reader = db.new_txn(true).await.unwrap();
        assert!(kept(&reader).await.is_none());
        reader.discard().unwrap();
    })
    .unwrap()
}

/// The process's own handle follows a commit a step late, so what it says
/// beyond the definition, whether a lens is in the history, may be old. A kept
/// load would stay that old, so it takes nothing from that handle.
#[test]
fn a_kept_load_comes_from_the_snapshot_alone() {
    workers::block_on(async {
        let db = db().await;
        let handle = db
            .collections
            .peek(|map| map.get("Users").cloned())
            .unwrap();
        db.collections.rcu(|old| {
            let mut map = old.clone();
            map.put(handle.clone().with_lens_in_history(Some(true)));
            map
        });

        let txn = db.new_txn(true).await.unwrap();
        loaded(&txn).await;
        assert_ne!(kept(&txn).await.unwrap().lens_in_history, Some(true));
        txn.discard().unwrap();
    })
    .unwrap()
}
