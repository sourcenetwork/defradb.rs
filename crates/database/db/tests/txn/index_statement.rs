//! Index statements roll back on failure. Create waits for backfill at
//! commit, and a committed drop removes the index and its entries.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use db::index::build_gate::{GateWait, IndexBuildGate};
use db::{AutoCommitMutator, DbOptions, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::runner::DocFetcher;
use query::txn::TransactionRegistry;
use query::DocMutator;
use regolith::sync::Event;
use schema::{IndexDescription, IndexKind, IndexedFieldDescription, OrderedIndexDescription};
use storage::corekv::{IterOptions, Key};
use storage::keys::datastore::{IndexDataStoreKey, IndexedField};
use storage::keys::systemstore::CollectionNameKey;
use storage::RegolithStore;

use crate::common::failing_write_store::FailingWriteStore;
use crate::common::schema::{users_schema, USERS_SDL};

#[derive(Default)]
struct BuildGate {
    entered: Event,
    open: Event,
}

impl IndexBuildGate for BuildGate {
    fn enter<'gate>(&'gate self, _collection_id: &'gate str, _index_id: u32) -> GateWait<'gate> {
        Box::pin(async move {
            self.entered.set();
            self.open.wait().await;
        })
    }
}

async fn assert_committed_index(
    db: &DB,
    root: u32,
    index: &IndexDescription,
    expected_keys: &[Vec<u8>],
) {
    // Use the original prefix even after the definition is gone: a catalog
    // lookup alone cannot distinguish an empty index from orphaned entries.
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let prefix = IndexDataStoreKey::index_prefix(root, index.id);
    let mut entries = datastore
        .iterator(IterOptions::new().with_prefix(prefix).with_keys_only(true))
        .await
        .unwrap();
    for expected in expected_keys {
        let entry = entries.next().await.unwrap().expect("missing index entry");
        assert_eq!(&entry.key[..], expected.as_slice());
    }
    assert!(entries.next().await.unwrap().is_none(), "extra index entry");
    entries.close().await.unwrap();

    let users = txn.get_collection("Users").await.unwrap().unwrap();
    let expected = if expected_keys.is_empty() {
        &[][..]
    } else {
        std::slice::from_ref(index)
    };
    assert_eq!(users.get_index("by_name"), expected.first());
    assert_eq!(
        db.query_schema("Users").unwrap().indexes.as_slice(),
        expected
    );
    let actions = db.list_actions().await.unwrap();
    assert!(actions.is_empty(), "unfinished index work: {actions:?}");
}

#[test]
fn commit_waits_for_backfill_and_a_committed_drop_removes_the_index() {
    workers::block_on(async {
        let gate = Arc::new(BuildGate::default());
        let db = Arc::new(
            DB::with_options(
                RegolithStore::in_memory().unwrap(),
                DbOptions::default().with_index_build_gate(gate.clone()),
            )
            .unwrap(),
        );
        let context = RequestContext::default();
        db.add_collection(&context, USERS_SDL).await.unwrap();
        let users = db.require_collection("Users").unwrap();
        let root = users.resolved_root_id();
        let mutator = AutoCommitMutator::new(db.clone());
        let mut seeded = Vec::new();
        for name in ["Grace", "Ada"] {
            let mut doc = Document::new(users_schema());
            doc.set("name", name).unwrap();
            let id = mutator.create("Users", doc).await.unwrap().doc_id;
            seeded.push((name, id));
        }

        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let create = registry.begin_as(&context, false).await.unwrap();
        let index = registry
            .create_index_in_txn(
                &context,
                create.as_str(),
                "Users",
                Some("by_name"),
                vec![IndexedFieldDescription {
                    name: "name".into(),
                    descending: false,
                }],
                IndexKind::Ordered(OrderedIndexDescription { unique: false }),
            )
            .await
            .unwrap();
        let (staged, _) = registry
            .indexes_in_txn(&context, create.as_str(), "Users")
            .await
            .unwrap();
        assert_eq!(staged.indexes.as_slice(), std::slice::from_ref(&index));
        assert_committed_index(&db, root, &index, &[]).await;

        let mut keys = Vec::new();
        {
            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            for (name, id) in &seeded {
                let short_id = users
                    .resolve_doc_short_id(&system, id)
                    .await
                    .unwrap()
                    .unwrap();
                let field = IndexedField::ascending(NormalValue::String((*name).into()));
                keys.push(
                    IndexDataStoreKey::with_doc_short_id(root, index.id, vec![field], short_id)
                        .try_bytes()
                        .unwrap(),
                );
            }
        }
        keys.sort_unstable();

        let committing = Arc::clone(&registry);
        let mut commit = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move { committing.commit(&create).await },
        )
        .unwrap();
        let wait = Duration::from_secs(10);
        let entered = workers::timeout(wait, gate.entered.wait()).await;
        let early = workers::timeout(Duration::from_millis(100), &mut commit).await;
        gate.open.set();
        assert!(
            matches!(early, Err(workers::Error::TimedOut)),
            "commit finished before the backfill was released: {early:?}"
        );
        workers::timeout(wait, commit)
            .await
            .expect("commit stalled after releasing the backfill")
            .unwrap()
            .unwrap();
        entered.expect("backfill never reached the build gate");
        assert_committed_index(&db, root, &index, &keys).await;

        let discard = registry.begin_as(&context, false).await.unwrap();
        registry
            .drop_index_in_txn(&context, discard.as_str(), "Users", "by_name")
            .await
            .unwrap();
        let (staged, _) = registry
            .indexes_in_txn(&context, discard.as_str(), "Users")
            .await
            .unwrap();
        assert!(staged.indexes.is_empty());
        assert_committed_index(&db, root, &index, &keys).await;
        registry.discard(&discard).await.unwrap();
        assert_committed_index(&db, root, &index, &keys).await;

        let remove = registry.begin_as(&context, false).await.unwrap();
        registry
            .drop_index_in_txn(&context, remove.as_str(), "Users", "by_name")
            .await
            .unwrap();
        assert_committed_index(&db, root, &index, &keys).await;
        registry.commit(&remove).await.unwrap();
        assert_committed_index(&db, root, &index, &[]).await;

        let reader = LensedAutoCommitFetcher::new(db);
        for (name, id) in seeded {
            let found = reader.get_by_ids("Users", &[id.to_string()]).await.unwrap();
            let [doc] = found.docs() else {
                panic!("expected exactly one document for {id}");
            };
            assert_eq!(doc.id(), Some(&id));
            assert_eq!(doc.get("name").and_then(NormalValue::as_str), Some(name));
        }
    })
    .unwrap();
}

#[test]
fn a_create_that_fails_part_way_leaves_nothing_in_the_transaction() {
    workers::block_on(async {
        let armed = Arc::new(AtomicBool::new(false));
        let refusing = Arc::clone(&armed);
        let name_key = CollectionNameKey::new("User").bytes();
        // The definition is written first, then the name key: refusing the
        // name key fails the create after its first write.
        let store =
            FailingWriteStore::in_memory(Arc::new(move |key: &[u8], _value: Option<&[u8]>| {
                if refusing.load(Ordering::SeqCst) && key.strip_prefix(b"s") == Some(&name_key[..])
                {
                    return Err(storage::Error::Other("name key refused".into()));
                }
                Ok(())
            }));
        let db = Arc::new(DB::new(store).unwrap());
        let context = RequestContext::default();
        db.add_collection(&context, "type User { name: String }")
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&context, false).await.unwrap();

        armed.store(true, Ordering::SeqCst);
        let created = registry
            .create_index_in_txn(
                &context,
                handle.as_str(),
                "User",
                None,
                vec![IndexedFieldDescription {
                    name: "name".into(),
                    descending: false,
                }],
                IndexKind::Ordered(OrderedIndexDescription { unique: false }),
            )
            .await;
        armed.store(false, Ordering::SeqCst);
        assert!(created.is_err(), "the refused name key fails the create");

        registry.commit(&handle).await.unwrap();

        let indexed: Vec<_> = db
            .get_all_collection_versions()
            .await
            .unwrap()
            .into_iter()
            .filter(|version| !version.indexes.is_empty())
            .map(|version| version.version_id)
            .collect();
        assert!(
            indexed.is_empty(),
            "the failed create left an index definition in the transaction: {indexed:?}"
        );
        let cached = db.get_collection("User").unwrap().unwrap();
        assert!(cached.get_indexes().is_empty(), "nor in the cache");
    })
    .unwrap();
}

fn user_name_field() -> Vec<IndexedFieldDescription> {
    vec![IndexedFieldDescription {
        name: "name".into(),
        descending: false,
    }]
}

/// A read of the catalog that decides something conflicts with a definition
/// that commits first; one that only reports conflicts with nothing.
#[test]
fn a_catalog_read_conflicts_with_a_definition_only_when_it_is_validated() {
    workers::block_on(async {
        for (validated, conflicts) in [(false, false), (true, true)] {
            let store = FailingWriteStore::in_memory(Arc::new(|_: &[u8], _: Option<&[u8]>| Ok(())));
            let db = Arc::new(DB::new(store).unwrap());
            let context = RequestContext::default();
            db.add_collection(&context, "type User { name: String }")
                .await
                .unwrap();
            let registry = DbTransactionRegistry::new(Arc::clone(&db));
            let handle = registry.begin_as(&context, false).await.unwrap();

            registry
                .catalog_in_txn(&context, handle.as_str(), validated)
                .await
                .unwrap();
            db.add_collection(&context, "type Other { name: String }")
                .await
                .unwrap();
            registry
                .create_index_in_txn(
                    &context,
                    handle.as_str(),
                    "User",
                    None,
                    user_name_field(),
                    IndexKind::Ordered(OrderedIndexDescription { unique: false }),
                )
                .await
                .unwrap();
            assert_eq!(
                registry.commit(&handle).await.is_err(),
                conflicts,
                "validated: {validated}"
            );
        }
    })
    .unwrap();
}

/// The node drops an index that failed to build, and only that: one that
/// is built is not its to drop.
#[test]
fn only_an_index_that_failed_to_build_is_dropped_by_the_node() {
    workers::block_on(async {
        let store = FailingWriteStore::in_memory(Arc::new(|_: &[u8], _: Option<&[u8]>| Ok(())));
        let db = Arc::new(DB::new(store).unwrap());
        let context = RequestContext::default();
        db.add_collection(&context, "type User { name: String }")
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&context, false).await.unwrap();
        let index = registry
            .create_index_in_txn(
                &context,
                handle.as_str(),
                "User",
                None,
                user_name_field(),
                IndexKind::Ordered(OrderedIndexDescription { unique: false }),
            )
            .await
            .unwrap();
        registry.commit(&handle).await.unwrap();

        let handle = registry.begin_as(&context, false).await.unwrap();
        let dropped = registry
            .drop_failed_index_in_txn(&context, handle.as_str(), "User", &index.name)
            .await;
        assert!(
            matches!(dropped, Err(db::Error::IndexNotFound { .. })),
            "{dropped:?}"
        );
        registry.commit(&handle).await.unwrap();
        assert_eq!(
            db.get_collection("User")
                .unwrap()
                .unwrap()
                .get_indexes()
                .len(),
            1
        );
    })
    .unwrap();
}
