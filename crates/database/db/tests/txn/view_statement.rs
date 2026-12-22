//! AddView and RefreshViews in an explicit transaction: a failed AddView
//! leaves nothing behind, and a RefreshViews is refused in the transaction
//! where its autocommit form would refuse it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use db::{ActionStatus, CollectionSelector, DbTransactionRegistry, DB};
use defra_core::RequestContext;
use events::{Bus, ChannelBus, EventName};
use query::txn::TransactionRegistry;
use query::{mutator::DocMutator, DocFetcher};
use storage::corekv::Key;
use storage::keys::datastore::ViewCacheKey;
use storage::keys::systemstore::CollectionNameKey;
use storage::keys::view::ViewPositionKey;
use storage::RegolithStore;

use crate::common::failing_write_store::FailingWriteStore;

/// Every row the view `root` serves, read a page at a time.
async fn view_rows<F>(fetcher: &F, root: u32) -> Vec<bytes::Bytes>
where
    F: DocFetcher,
{
    let mut stream = fetcher
        .open_view_cache_stream(root)
        .await
        .unwrap()
        .expect("the fetcher reads stored views");
    let mut rows = Vec::new();
    loop {
        let page = stream
            .next_page(
                query::fetcher::VIEW_CACHE_PAGE_MAX_ITEMS,
                query::fetcher::VIEW_CACHE_PAGE_MAX_BYTES,
            )
            .await
            .unwrap();
        rows.extend(page.items.into_iter().map(|item| item.bytes));
        if page.exhausted {
            break;
        }
    }
    stream.close().await.unwrap();
    rows
}

#[test]
fn an_add_view_that_fails_part_way_leaves_nothing_in_the_transaction() {
    workers::block_on(async {
        let armed = Arc::new(AtomicBool::new(false));
        let refusing = Arc::clone(&armed);
        let second = CollectionNameKey::new("Second").bytes();
        // `First` is staged whole; `Second` fails at its name key.
        let store =
            FailingWriteStore::in_memory(Arc::new(move |key: &[u8], _value: Option<&[u8]>| {
                if refusing.load(Ordering::SeqCst) && key.strip_prefix(b"s") == Some(&second[..]) {
                    return Err(storage::Error::Other("name key refused".into()));
                }
                Ok(())
            }));
        let db = Arc::new(DB::new(store).unwrap());
        let context = RequestContext::default();
        db.add_collection(&context, "type Source { name: String }")
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&context, false).await.unwrap();
        armed.store(true, Ordering::SeqCst);
        let added = registry
            .add_view(
                &context.with_txn(Some(handle.as_str().parse().unwrap())),
                "Source { name }",
                "type First { name: String } type Second { name: String }",
                None,
                Default::default(),
            )
            .await;
        armed.store(false, Ordering::SeqCst);
        let error = added.expect_err("the refused name key fails the add");
        assert!(error.to_string().contains("name key refused"));

        registry.commit(&handle).await.unwrap();
        let left: Vec<_> = db
            .get_all_collection_versions()
            .await
            .unwrap()
            .into_iter()
            .filter(|version| version.query.is_some())
            .map(|version| version.name)
            .collect();
        assert!(
            left.is_empty(),
            "the failed add left collections in the transaction: {left:?}"
        );
    })
    .unwrap();
}

#[test]
fn a_failed_build_keeps_its_view_and_output_and_can_be_retried() {
    workers::block_on(async {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let writes = calls.clone();
        let cache_prefix = ViewCacheKey::view_cache_prefix();
        let store = FailingWriteStore::in_memory(Arc::new(move |key, value| {
            let is_cache = key.strip_prefix(b"d").is_some_and(|key| {
                key.starts_with(&cache_prefix) || key.starts_with(ViewPositionKey::START)
            });
            if value.is_some() && is_cache && writes.load(Ordering::SeqCst) != 0
                && writes.fetch_sub(1, Ordering::SeqCst) == 1
            {
                return Err(storage::Error::Other("cache write refused".into()));
            }
            Ok(())
        }));
        let db = Arc::new(DB::new(store).unwrap());
        let context = RequestContext::ambient();
        let registry = DbTransactionRegistry::new(db.clone());
        let schema = db.add_collection(&context, "type Source { name: String }").await.unwrap().remove(0);
        let mutator = db::AutoCommitMutator::new(db.clone());
        let mut first = document::Document::new(schema.clone());
        first.set("name", document::NormalValue::String("first".into())).unwrap();
        mutator.create_as(&context, "Source", first).await.unwrap();
        // An autocommit AddView commits its view; the build that fails after
        // the commit leaves it, unbuilt, with an errored action.
        calls.store(1, Ordering::SeqCst);
        let error = registry
            .add_view(
                &context,
                "Source { name }",
                "type Unbuilt @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("refresh materialized views error:"));
        assert!(error.to_string().contains("cache write refused"));
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].action, db::Action::REFRESH_DATASTORE);
        assert_eq!(actions[0].status, db::ActionStatus::ERRORED);
        assert!(actions[0].reason.contains("cache write refused"));
        assert!(db.get_collection("Unbuilt").unwrap().is_some());

        // In an explicit transaction the AddView builds nothing; the build
        // its commit starts fails after the commit, which stands.
        let handle = registry.begin_as(&context, false).await.unwrap();
        let request = context.clone().with_txn(Some(handle.as_str().parse().unwrap()));
        registry
            .add_collection(&request, handle.as_str(), "type Kept { name: String }", schema::IfExists::Refuse)
            .await
            .unwrap();
        registry
            .add_view(
                &request,
                "Source { name }",
                "type Later @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        calls.store(1, Ordering::SeqCst);
        registry.commit(&handle).await.unwrap();
        assert!(db.get_collection("Kept").unwrap().is_some());
        assert!(db.get_collection("Later").unwrap().is_some());

        let views = registry.add_view(
            &context, "Source { name }",
            "type First @storage(mode: Materialized) { name: String } type Second @storage(mode: Materialized) { name: String }",
            None, Default::default(),
        ).await.unwrap();
        let mut second = document::Document::new(schema.clone());
        second.set("name", document::NormalValue::String("second".into())).unwrap();
        mutator.create_as(&context, "Source", second).await.unwrap();
        let first_only = CollectionSelector::with_names(vec!["First".into()]);

        for explicit in [false, true] {
            calls.store(2, Ordering::SeqCst);
            if explicit {
                let txn = registry.begin_as(&context, false).await.unwrap();
                registry.refresh_views_in_txn(&context, txn.as_str(), first_only.clone()).await.unwrap();
                registry.commit(&txn).await.unwrap();
            } else {
                db.refresh_views(CollectionSelector::all()).await
            };
            assert!(result.unwrap_err().to_string().contains("cache write refused"));
            let fetcher = db::DbDocFetcher::new(db.new_txn(true).await.unwrap());
            for view in &views {
                let rows = view_rows(&fetcher, view.root_id).await;
                assert_eq!(rows.len(), 1);
                assert_eq!(serde_json::from_slice::<serde_json::Value>(&rows[0]).unwrap()["name"], "first");
            }
            let fetcher = db::DbDocFetcher::new(db.new_txn(true).await.unwrap());
            let rows = fetcher.get_view_cache_items(views[0].root_id).await.unwrap();
            assert_eq!(rows.len(), 1, "a failed build keeps serving what the view served");
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&rows[0]).unwrap()["name"], "first");
        }

        db.refresh_views(CollectionSelector::all()).await.unwrap();
        let fetcher = db::DbDocFetcher::new(db.new_txn(true).await.unwrap());
        for view in &views {
            assert_eq!(view_rows(&fetcher, view.root_id).await.len(), 2);
        }

        let mut third = document::Document::new(schema.clone());
        third.set("name", document::NormalValue::String("third".into())).unwrap();
        mutator.create_as(&context, "Source", third).await.unwrap();
        let pending = registry.begin_as(&context, false).await.unwrap();
        registry.refresh_views_in_txn(&context, pending.as_str(), CollectionSelector::all()).await.unwrap();
        let outside = db::DbDocFetcher::new(db.new_txn(true).await.unwrap());
        for view in &views {
            assert_eq!(view_rows(&outside, view.root_id).await.len(), 2);
        }
        let mut fourth = document::Document::new(schema);
        fourth.set("name", document::NormalValue::String("fourth".into())).unwrap();
        mutator.create_as(&context, "Source", fourth).await.unwrap();
        db.refresh_views(CollectionSelector::all()).await.unwrap();
        // Its build record conflicts with the build that ran meanwhile.
        let conflict = registry.commit(&pending).await.unwrap_err();
        assert!(conflict.to_string().contains("transaction conflict"), "{conflict}");
        let fetcher = db::DbDocFetcher::new(db.new_txn(true).await.unwrap());
        for view in &views {
            assert_eq!(view_rows(&fetcher, view.root_id).await.len(), 4);
        }
    }).unwrap();
}

#[test]
fn a_refresh_of_an_unknown_collection_fails_in_the_transaction() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::default();
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let selector = CollectionSelector {
            collection_id: Some("bafy-unknown".into()),
            ..Default::default()
        };
        let outside = db.refresh_views(selector.clone()).await;
        assert!(outside.is_err(), "outside a transaction it fails");

        let handle = registry.begin_as(&context, false).await.unwrap();
        let inside = registry
            .refresh_views_in_txn(&context, handle.as_str(), selector)
            .await;
        assert_eq!(
            inside.map_err(|error| error.to_string()),
            outside.map_err(|error| error.to_string()),
            "in a transaction it fails the same way, at the request"
        );
    })
    .unwrap();
}

#[test]
fn a_refresh_in_a_read_only_transaction_is_refused() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::default();
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&context, true).await.unwrap();
        let refreshed = registry
            .refresh_views_in_txn(&context, handle.as_str(), CollectionSelector::all())
            .await;
        assert!(
            refreshed.is_err(),
            "a read-only transaction may not ask for the rebuild's writes"
        );
    })
    .unwrap();
}

/// An explicit refresh's source reads are validated: a source document
/// deleted outside the transaction before it commits makes the commit
/// conflict instead of writing the deleted document's row, even when the
/// refresh that follows the delete finds no row to remove.
#[test]
fn a_source_delete_before_commit_conflicts_an_explicit_refresh() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        let registry = DbTransactionRegistry::new(db.clone());
        let schema = db
            .add_collection(&context, "type Source { name: String }")
            .await
            .unwrap()
            .remove(0);
        let view = registry
            .add_view(
                &context,
                "Source { name }",
                "type Cached @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap()
            .remove(0);
        // Created after the view was built, so the cache range holds no row
        // until a refresh writes one.
        let mutator = db::AutoCommitMutator::new(db.clone());
        let mut only = document::Document::new(schema);
        only.set("name", document::NormalValue::String("only".into()))
            .unwrap();
        let created = mutator.create_as(&context, "Source", only).await.unwrap();

        let stale = registry.begin_as(&context, false).await.unwrap();
        registry
            .refresh_views_in_txn(&context, stale.as_str(), CollectionSelector::all())
            .await
            .unwrap();
        mutator
            .delete_as(&context, "Source", &created.doc_id)
            .await
            .unwrap();
        db.refresh_views(CollectionSelector::all()).await.unwrap();
        let conflict = registry.commit(&stale).await.unwrap_err();
        assert!(
            conflict.to_string().contains("transaction conflict"),
            "{conflict}"
        );
        let fetcher = db::DbDocFetcher::new(db.new_txn(true).await.unwrap());
        assert!(
            view_rows(&fetcher, view.root_id).await.is_empty(),
            "the deleted document's row came back"
        );
    })
    .unwrap();
}

/// A durable recovery batch owns its collection's refresh action, so an
/// explicit refresh refuses exactly as an autocommit refresh does.
#[test]
fn an_explicit_refresh_waits_for_an_owned_recovery_batch() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        let registry = DbTransactionRegistry::new(db.clone());
        db.add_collection(&context, "type Source { name: String }")
            .await
            .unwrap();
        let view = registry
            .add_view(
                &context,
                "Source { name }",
                "type Cached @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap()
            .remove(0);
        let batch = 9u64;
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        system
            .set(
                format!("/view-outcome/owner/{}", view.collection_id).as_bytes(),
                &batch.to_be_bytes(),
            )
            .await
            .unwrap();
        let record = serde_json::json!({
            "ids": [view.collection_id],
            "phase": "Attempted",
            "cleanup": "None",
        });
        system
            .set(
                &[b"/view-outcome/batch/".as_slice(), &batch.to_be_bytes()].concat(),
                &serde_json::to_vec(&record).unwrap(),
            )
            .await
            .unwrap();
        drop(system);
        txn.commit().await.unwrap();

        assert!(matches!(
            db.refresh_views(CollectionSelector::all()).await,
            Err(db::Error::ActionInProgress { .. })
        ));
        let handle = registry.begin_as(&context, false).await.unwrap();
        let explicit = registry
            .refresh_views_in_txn(&context, handle.as_str(), CollectionSelector::all())
            .await;
        assert!(
            matches!(explicit, Err(db::Error::ActionInProgress { .. })),
            "an explicit refresh must wait for the owned recovery batch: {explicit:?}"
        );
        registry.discard(&handle).await.unwrap();
    })
    .unwrap();
}

/// Recovery must not take the lease of a live refresh whose owner was retired
/// by a patch, nor publish COMPLETED over it.
#[test]
fn recovery_does_not_publish_completion_for_a_retired_live_refresh() {
    workers::block_on(async {
        let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
        let mut database = DB::open(RegolithStore::in_memory().unwrap()).await.unwrap();
        database.set_event_bus(bus.clone());
        let db = Arc::new(database);
        let context = RequestContext::ambient();
        let registry = DbTransactionRegistry::new(db.clone());
        db.add_collection(&context, "type Source { name: String }")
            .await
            .unwrap();
        let view = registry
            .add_view(
                &context,
                "Source { name }",
                "type Cached @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap()
            .remove(0);
        let live = db
            .register_action(&view.collection_id, db::Action::REFRESH_DATASTORE)
            .await
            .unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Cached/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();

        let batch = 7u64;
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        system
            .set(
                format!("/view-outcome/owner/{}", view.collection_id).as_bytes(),
                &batch.to_be_bytes(),
            )
            .await
            .unwrap();
        let record = serde_json::json!({
            "ids": [view.collection_id],
            "phase": "Attempted",
            "cleanup": "None",
        });
        system
            .set(
                &[b"/view-outcome/batch/".as_slice(), &batch.to_be_bytes()].concat(),
                &serde_json::to_vec(&record).unwrap(),
            )
            .await
            .unwrap();
        drop(system);
        txn.commit().await.unwrap();

        let mut events = bus.subscribe(&[EventName::ActionExecution]);
        db.resume_view_actions().await.unwrap();
        let mut statuses = Vec::new();
        while let Ok(event) = events.try_recv() {
            let execution = event.as_action_execution().unwrap();
            if execution.collection_id == view.collection_id {
                statuses.push(execution.status);
            }
        }
        assert!(
            !statuses.contains(&ActionStatus::COMPLETED),
            "recovery published completion for a retired live lease: {statuses:?}"
        );
        // Recovery did not take the live lease's batch either.
        let txn = db.new_txn(true).await.unwrap();
        let system = txn.systemstore().unwrap();
        assert!(system
            .get(&[b"/view-outcome/batch/".as_slice(), &batch.to_be_bytes()].concat())
            .await
            .unwrap()
            .is_some());
        assert!(system
            .get(format!("/view-outcome/owner/{}", view.collection_id).as_bytes())
            .await
            .unwrap()
            .is_some());
        drop(system);
        txn.discard().unwrap();
        drop(live);
    })
    .unwrap();
}
