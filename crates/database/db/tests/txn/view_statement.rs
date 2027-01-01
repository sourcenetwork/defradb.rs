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
use storage::corekv::{Key, Store as _};
use storage::keys::datastore::ViewCacheKey;
use storage::keys::systemstore::CollectionNameKey;
use storage::keys::view::ViewPositionKey;
use storage::RegolithStore;

use crate::common::failing_write_store::FailingWriteStore;

/// Every row the view `root` serves, read a page at a time.
async fn view_rows<F>(fetcher: &F, root: u32) -> Vec<serde_json::Value>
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
        rows.extend(
            page.items
                .into_iter()
                .map(|item| item.row.into_json().unwrap()),
        );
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
                let error = db.refresh_views(first_only.clone()).await.unwrap_err();
                assert!(error.to_string().contains("cache write refused"));
            }
            let fetcher = db::DbDocFetcher::new(db.new_txn(true).await.unwrap());
            let rows = view_rows(&fetcher, views[0].root_id).await;
            assert_eq!(rows.len(), 1, "a failed build keeps serving what the view served");
            assert_eq!(rows[0]["name"], "first");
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

/// The raw key of the allocator that numbers view build batches.
const BATCH_SEQUENCE: &[u8] = b"/view-outcome/sequence";

/// An allocation hook that refuses the next `failures` batch allocations,
/// and refuses every write from the first refusal on while `jam` is set.
fn refuse_batches(
    failures: Arc<std::sync::atomic::AtomicUsize>,
    jam: Option<Arc<AtomicBool>>,
) -> crate::common::failing_write_store::AllocationHook {
    Arc::new(move |key: &[u8]| {
        if key.ends_with(BATCH_SEQUENCE)
            && failures
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
        {
            if let Some(jam) = &jam {
                jam.store(true, Ordering::SeqCst);
            }
            return Err(storage::Error::Other("batch allocation refused".into()));
        }
        Ok(())
    })
}

/// A build whose registration fails after the commit that wrote its record,
/// an `AddView`'s or an explicit `RefreshViews`'s, is listed `ERRORED` with
/// the registration's error, and the next build clears it.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.registration_failure")]
fn a_build_whose_registration_fails_is_listed_errored() {
    workers::block_on(async {
        let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let store = FailingWriteStore::in_memory(Arc::new(|_: &[u8], _: Option<&[u8]>| Ok(())))
            .with_allocation_hook(refuse_batches(failures.clone(), None));
        let db = Arc::new(DB::new(store).unwrap());
        let context = RequestContext::ambient();
        let registry = DbTransactionRegistry::new(db.clone());
        db.add_collection(&context, "type Source { name: String }")
            .await
            .unwrap();
        let assert_errored = |actions: Vec<db::ActionExecution>| {
            assert_eq!(actions.len(), 1, "{actions:?}");
            assert_eq!(actions[0].status, ActionStatus::ERRORED, "{actions:?}");
            assert!(
                actions[0].reason.contains("batch allocation refused"),
                "{actions:?}"
            );
        };

        failures.store(1, Ordering::SeqCst);
        let error = registry
            .add_view(
                &context,
                "Source { name }",
                "type Unregistered @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("refresh materialized views error:"),
            "{error}"
        );
        assert!(
            error.to_string().contains("batch allocation refused"),
            "{error}"
        );
        assert!(db.get_collection("Unregistered").unwrap().is_some());
        assert_errored(db.list_actions().await.unwrap());
        db.refresh_views(CollectionSelector::all()).await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());

        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .refresh_views_in_txn(&context, handle.as_str(), CollectionSelector::all())
            .await
            .unwrap();
        failures.store(1, Ordering::SeqCst);
        registry.commit(&handle).await.unwrap();
        assert_errored(db.list_actions().await.unwrap());
        db.refresh_views(CollectionSelector::all()).await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
    })
    .unwrap();
}

/// An explicit `RefreshViews` commits its build record, and the build it
/// asks for never starts: registering it fails and so does marking it
/// failed, as when the process stops between the commit and the start. The
/// next start finds the committed record that no batch owns and builds the
/// view.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.restart")]
fn a_committed_refresh_nobody_started_is_built_after_a_restart() {
    let disk = tempfile::tempdir().unwrap();
    workers::block_on(async {
        let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let jam = Arc::new(AtomicBool::new(false));
        let jammed = jam.clone();
        let store = Arc::new(
            FailingWriteStore::on_disk(
                disk.path(),
                Arc::new(move |_: &[u8], _: Option<&[u8]>| {
                    if jammed.load(Ordering::SeqCst) {
                        return Err(storage::Error::Other("store stopped".into()));
                    }
                    Ok(())
                }),
            )
            .with_allocation_hook(refuse_batches(failures.clone(), Some(jam.clone()))),
        );
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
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
                "type Later @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap()
            .remove(0);
        let mut doc = document::Document::new(schema);
        doc.set("name", document::NormalValue::String("ada".into()))
            .unwrap();
        db::AutoCommitMutator::new(db.clone())
            .create_as(&context, "Source", doc)
            .await
            .unwrap();

        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .refresh_views_in_txn(&context, handle.as_str(), CollectionSelector::all())
            .await
            .unwrap();
        failures.store(1, Ordering::SeqCst);
        registry.commit(&handle).await.unwrap();
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].status, ActionStatus::IN_PROGRESS, "{actions:?}");
        drop(registry);
        drop(db);
        store.close().await.unwrap();
        drop(store);

        let reopened = Arc::new(
            DB::open_from_arc(Arc::new(RegolithStore::open(disk.path()).unwrap()))
                .await
                .unwrap(),
        );
        reopened.resume_view_actions().await.unwrap();
        reopened.start_owed_view_builds();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut actions = reopened.list_actions().await.unwrap();
        while !actions.is_empty() && std::time::Instant::now() < deadline {
            workers::yield_now().await;
            actions = reopened.list_actions().await.unwrap();
        }
        assert!(
            actions.is_empty(),
            "the committed build never ran: {actions:?}"
        );
        let fetcher = db::DbDocFetcher::new(reopened.new_txn(true).await.unwrap());
        assert_eq!(view_rows(&fetcher, view.root_id).await.len(), 1);
    })
    .unwrap();
}

/// A build is registered, its durable batch owning the view's action, and the
/// process stops before the build writes anything. The next start settles the
/// batch before it hands builds over, so the build is registered again rather
/// than refused, and runs.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.restart")]
#[mantra_macros::req_test("defra.view.generation.restart")]
fn a_build_a_stop_ended_is_built_after_a_restart() {
    let disk = tempfile::tempdir().unwrap();
    workers::block_on(async {
        let store = Arc::new(RegolithStore::open(disk.path()).unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        let context = RequestContext::ambient();
        let schema = db
            .add_collection(&context, "type Source { name: String }")
            .await
            .unwrap()
            .remove(0);
        let view = DbTransactionRegistry::new(db.clone())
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
        let mut doc = document::Document::new(schema);
        doc.set("name", document::NormalValue::String("ada".into()))
            .unwrap();
        db::AutoCommitMutator::new(db.clone())
            .create_as(&context, "Source", doc)
            .await
            .unwrap();
        let batch = 9u64;
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        let status = storage::keys::systemstore::ActionStatusKey::with_subject(
            &view.collection_id,
            db::Action::REFRESH_DATASTORE,
            &view.version_id,
        );
        let owner = format!("/view-outcome/owner/{}", view.collection_id);
        let record = serde_json::json!({
            "ids": [view.collection_id],
            "subjects": [view.version_id],
            "phase": "Attempted",
            "cleanup": "None",
        });
        for (key, value) in [
            (
                status.bytes(),
                vec![ActionStatus::IN_PROGRESS.value() as u8],
            ),
            (owner.into_bytes(), batch.to_be_bytes().to_vec()),
            (
                [b"/view-outcome/batch/".as_slice(), &batch.to_be_bytes()].concat(),
                serde_json::to_vec(&record).unwrap(),
            ),
        ] {
            system.set(&key, &value).await.unwrap();
        }
        drop(system);
        txn.commit().await.unwrap();
        drop(db);
        store.close().await.unwrap();
        drop(store);

        let reopened = Arc::new(
            DB::open_from_arc(Arc::new(RegolithStore::open(disk.path()).unwrap()))
                .await
                .unwrap(),
        );
        assert_eq!(reopened.list_actions().await.unwrap().len(), 1);
        reopened.start_owed_view_builds();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut actions = reopened.list_actions().await.unwrap();
        while !actions.is_empty() && std::time::Instant::now() < deadline {
            workers::yield_now().await;
            actions = reopened.list_actions().await.unwrap();
        }
        assert!(actions.is_empty(), "the build never ran again: {actions:?}");
        let fetcher = db::DbDocFetcher::new(reopened.new_txn(true).await.unwrap());
        assert_eq!(view_rows(&fetcher, view.root_id).await.len(), 1);
    })
    .unwrap();
}

/// Once armed, holds every build at its start until released, counting the
/// builds.
#[derive(Default)]
struct CountingHold {
    armed: AtomicBool,
    entries: std::sync::atomic::AtomicUsize,
    started: regolith::sync::Event,
    release: regolith::sync::Event,
}

impl db::ActionStartGate for CountingHold {
    fn enter<'gate>(
        &'gate self,
        _collection: &'gate str,
        _action: db::Action,
    ) -> db::ActionStartWait<'gate> {
        Box::pin(async move {
            if self.armed.load(Ordering::SeqCst) {
                self.entries.fetch_add(1, Ordering::SeqCst);
                self.started.set();
                self.release.wait().await;
            }
        })
    }
}

/// While a build of an All-scope view runs, a second refresh queues one
/// follow-up and a third joins it: two builds run in all, and both later
/// refreshes get the follow-up's outcome, here a success after the first
/// build failed.
#[test]
#[mantra_macros::req_test("defra.view.refresh.all_scope_follow_up")]
fn refreshes_during_a_build_share_one_follow_up() {
    workers::block_on(async {
        let gate = Arc::new(CountingHold::default());
        let refuse_cache = Arc::new(AtomicBool::new(false));
        let refusing = refuse_cache.clone();
        let cache_prefix = ViewCacheKey::view_cache_prefix();
        let store = FailingWriteStore::in_memory(Arc::new(move |key: &[u8], value| {
            let is_cache = key.strip_prefix(b"d").is_some_and(|key| {
                key.starts_with(&cache_prefix) || key.starts_with(ViewPositionKey::START)
            });
            if value.is_some() && is_cache && refusing.swap(false, Ordering::SeqCst) {
                return Err(storage::Error::Other("cache write refused".into()));
            }
            Ok(())
        }));
        let db = Arc::new(
            DB::open_with_options(
                store,
                db::database::DbOptions::default().with_action_start_gate(gate.clone()),
            )
            .await
            .unwrap(),
        );
        let context = RequestContext::ambient();
        let registry = DbTransactionRegistry::new(db.clone());
        let schema = db
            .add_collection(&context, "type Source { name: String }")
            .await
            .unwrap()
            .remove(0);
        let mut doc = document::Document::new(schema);
        doc.set("name", document::NormalValue::String("ada".into()))
            .unwrap();
        db::AutoCommitMutator::new(db.clone())
            .create_as(&context, "Source", doc)
            .await
            .unwrap();
        let view = registry
            .add_view(
                &context,
                "Source { name }",
                "type Everyone @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap()
            .remove(0);
        gate.armed.store(true, Ordering::SeqCst);
        refuse_cache.store(true, Ordering::SeqCst);

        let first = db.refresh_views(CollectionSelector::all());
        let (first, (second, third)) = futures::join!(first, async {
            gate.started.wait().await;
            let second = db.refresh_views(CollectionSelector::all());
            let third = db.refresh_views(CollectionSelector::all());
            let (second, third, ()) = futures::join!(second, third, async {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while db.view_build_follow_up(&view.collection_id) != Some(1) {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the later refreshes never queued and joined a follow-up"
                    );
                    workers::yield_now().await;
                }
                gate.release.set();
            });
            (second, third)
        });
        let error = first.unwrap_err();
        assert!(error.to_string().contains("cache write refused"), "{error}");
        second.unwrap();
        third.unwrap();
        assert_eq!(
            gate.entries.load(Ordering::SeqCst),
            2,
            "one build and one follow-up ran"
        );
        assert!(db.list_actions().await.unwrap().is_empty());
        let fetcher = db::DbDocFetcher::new(db.new_txn(true).await.unwrap());
        assert_eq!(view_rows(&fetcher, view.root_id).await.len(), 1);
    })
    .unwrap();
}

/// A client that stops waiting for its commit while the commit's view build
/// runs holds up nothing: other transactions begin at once, and the build,
/// which needs transactions of its own, completes
/// (`proofs/tla/PostCommitBuild.tla`).
#[test]
#[mantra_macros::req_test("defra.view.refresh")]
fn a_commit_abandoned_during_its_view_build_blocks_no_transaction() {
    workers::block_on(async {
        let gate = Arc::new(CountingHold::default());
        let db = Arc::new(
            DB::open_with_options(
                RegolithStore::in_memory().unwrap(),
                db::database::DbOptions::default().with_action_start_gate(gate.clone()),
            )
            .await
            .unwrap(),
        );
        let context = RequestContext::ambient();
        let registry = DbTransactionRegistry::new(db.clone());
        db.add_collection(&context, "type Source { name: String }")
            .await
            .unwrap();
        registry
            .add_view(
                &context,
                "Source { name }",
                "type Everyone @storage(mode: Materialized) { name: String }",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        gate.armed.store(true, Ordering::SeqCst);

        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .refresh_views_in_txn(&context, handle.as_str(), CollectionSelector::all())
            .await
            .unwrap();
        {
            let commit = std::pin::pin!(registry.commit(&handle));
            let started = std::pin::pin!(gate.started.wait());
            if let futures::future::Either::Left((outcome, _)) =
                futures::future::select(commit, started).await
            {
                panic!("the commit returned before its view was built: {outcome:?}");
            }
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let begun = before(deadline, db.new_txn(false)).await;
        begun
            .expect("a transaction waits for a commit whose client left")
            .unwrap()
            .discard()
            .unwrap();
        gate.release.set();
        let listed = before(deadline, async {
            while !db.list_actions().await.unwrap().is_empty() {
                workers::yield_now().await;
            }
        })
        .await;
        listed.expect("the abandoned commit's view build never ended");
    })
    .unwrap();
}

/// What `work` returns, or `None` if it has not by `deadline`.
async fn before<F>(deadline: std::time::Instant, work: F) -> Option<F::Output>
where
    F: std::future::Future,
{
    let late = std::pin::pin!(async {
        while std::time::Instant::now() < deadline {
            workers::yield_now().await;
        }
    });
    match futures::future::select(std::pin::pin!(work), late).await {
        futures::future::Either::Left((output, _)) => Some(output),
        futures::future::Either::Right(_) => None,
    }
}

/// Adds `Users` and a stored view of it, then deletes `Users`, so the next
/// refresh of the view starts a switch: this node no longer holds the
/// source, so it is a view-only peer for the view
/// (`defra.view.sync.view_only.role`). Returns the view once its switch is
/// listed, `IN_PROGRESS` and waiting for a peer.
async fn start_a_switch(db: &Arc<DB>) -> schema::CollectionVersion {
    let context = RequestContext::ambient();
    let registry = DbTransactionRegistry::new(db.clone());
    db.add_collection(&context, "type Users { name: String }")
        .await
        .unwrap();
    let view = registry
        .add_view(
            &context,
            "Users { name }",
            "type UserView @storage(mode: Materialized) { name: String }",
            None,
            Default::default(),
        )
        .await
        .unwrap()
        .remove(0);
    db.delete_collection("Users").await.unwrap();
    {
        let refresh = std::pin::pin!(db.refresh_views(CollectionSelector::all()));
        let listed = std::pin::pin!(switch_listed(db, &view));
        if let futures::future::Either::Left((outcome, _)) =
            futures::future::select(refresh, listed).await
        {
            panic!("a refresh with no peer to pull from returned: {outcome:?}");
        }
    }
    assert_switch_running(db, &view).await;
    view
}

/// Waits until the view's switch is listed. The refresh that started it
/// returns only once the switch completes, which it never does with no peer
/// to pull from (`defra.view.sync.view_only.refresh`), so the caller stops
/// waiting on it here, as one whose deadline passed does, and the switch goes
/// on.
async fn switch_listed(db: &Arc<DB>, view: &schema::CollectionVersion) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let actions = db.list_actions().await.unwrap();
        if actions.iter().any(|action| {
            action.collection_id == view.collection_id
                && action.reason == views::switch_status::waiting_for_peer(&view.version_id)
        }) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the switch was never listed: {actions:?}"
        );
        workers::yield_now().await;
    }
}

/// The view's only action is its switch: `IN_PROGRESS`, waiting for a peer,
/// with nothing pending.
async fn assert_switch_running(db: &Arc<DB>, view: &schema::CollectionVersion) {
    let actions = db.list_actions().await.unwrap();
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert_eq!(actions[0].collection_id, view.collection_id, "{actions:?}");
    assert_eq!(actions[0].status, ActionStatus::IN_PROGRESS, "{actions:?}");
    assert_eq!(
        actions[0].reason,
        views::switch_status::waiting_for_peer(&view.version_id),
        "{actions:?}"
    );
    assert_eq!(actions[0].pending, Some(0), "{actions:?}");
}

/// A refresh of a view whose switch runs, and whose registration fails,
/// leaves the switch's action as it was: the switch still runs, so its
/// action is not marked `ERRORED` with the refresh's error.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.registration_failure")]
fn a_failed_registration_leaves_a_running_switch_listed() {
    workers::block_on(async {
        let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let store = FailingWriteStore::in_memory(Arc::new(|_: &[u8], _: Option<&[u8]>| Ok(())))
            .with_allocation_hook(refuse_batches(failures.clone(), None));
        let db = Arc::new(DB::new(store).unwrap());
        let view = start_a_switch(&db).await;

        failures.store(1, Ordering::SeqCst);
        let error = db
            .refresh_views(CollectionSelector::all())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("batch allocation refused"),
            "{error}"
        );
        assert_switch_running(&db, &view).await;
    })
    .unwrap();
}

/// A restart finds the switch's action, which names its definition and that
/// no batch owns, as it finds a committed build that never started; the
/// switch goes on in its own generation, so its action is still the
/// switch's, waiting for a peer, and no rebuild replaces it, though the node
/// has added the source it was missing. A refresh does replace it: the node
/// now maintains the view.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.restart")]
#[mantra_macros::req_test("defra.view.sync.view_only.role")]
fn a_restart_leaves_a_running_switch_listed() {
    let disk = tempfile::tempdir().unwrap();
    workers::block_on(async {
        let store = Arc::new(RegolithStore::open(disk.path()).unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        let view = start_a_switch(&db).await;
        db.add_collection(&RequestContext::ambient(), "type Users { name: String }")
            .await
            .unwrap();
        assert_switch_running(&db, &view).await;
        drop(db);
        store.close().await.unwrap();
        drop(store);

        let reopened = Arc::new(
            DB::open_from_arc(Arc::new(RegolithStore::open(disk.path()).unwrap()))
                .await
                .unwrap(),
        );
        reopened.resume_view_actions().await.unwrap();
        reopened.start_owed_view_builds();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while std::time::Instant::now() < deadline {
            workers::yield_now().await;
        }
        assert_switch_running(&reopened, &view).await;
        reopened
            .refresh_views(CollectionSelector::all())
            .await
            .unwrap();
        assert!(reopened.list_actions().await.unwrap().is_empty());
    })
    .unwrap();
}

/// An explicit `RefreshViews` of a view whose switch runs commits its own
/// build record in place of the switch's. When the node still lacks the
/// source, the refresh joins the switch, whose action is listed again with
/// what it waits on.
#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.switch_status")]
fn an_explicit_refresh_that_joins_a_switch_keeps_it_listed() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let view = start_a_switch(&db).await;
        let context = RequestContext::ambient();
        let registry = DbTransactionRegistry::new(db.clone());
        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .refresh_views_in_txn(&context, handle.as_str(), CollectionSelector::all())
            .await
            .unwrap();
        registry.commit(&handle).await.unwrap();
        assert_switch_running(&db, &view).await;
    })
    .unwrap();
}

/// A refresh asked for while a switch runs, once the node holds the source,
/// and lost to a stop before its build starts, still replaces the switch
/// with a rebuild after the restart.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.restart")]
#[mantra_macros::req_test("defra.view.sync.view_only.role")]
fn a_restart_runs_the_refresh_that_replaces_a_switch() {
    let disk = tempfile::tempdir().unwrap();
    workers::block_on(async {
        let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let jam = Arc::new(AtomicBool::new(false));
        let jammed = jam.clone();
        let store = Arc::new(
            FailingWriteStore::on_disk(
                disk.path(),
                Arc::new(move |_: &[u8], _: Option<&[u8]>| {
                    if jammed.load(Ordering::SeqCst) {
                        return Err(storage::Error::Other("store stopped".into()));
                    }
                    Ok(())
                }),
            )
            .with_allocation_hook(refuse_batches(failures.clone(), Some(jam.clone()))),
        );
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        start_a_switch(&db).await;
        let context = RequestContext::ambient();
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(db.clone());
        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .refresh_views_in_txn(&context, handle.as_str(), CollectionSelector::all())
            .await
            .unwrap();
        failures.store(1, Ordering::SeqCst);
        registry.commit(&handle).await.unwrap();
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].status, ActionStatus::IN_PROGRESS, "{actions:?}");
        assert_eq!(actions[0].pending, None, "{actions:?}");
        drop(registry);
        drop(db);
        store.close().await.unwrap();
        drop(store);

        let reopened = Arc::new(
            DB::open_from_arc(Arc::new(RegolithStore::open(disk.path()).unwrap()))
                .await
                .unwrap(),
        );
        reopened.resume_view_actions().await.unwrap();
        reopened.start_owed_view_builds();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut actions = reopened.list_actions().await.unwrap();
        while !actions.is_empty() && std::time::Instant::now() < deadline {
            workers::yield_now().await;
            actions = reopened.list_actions().await.unwrap();
        }
        assert!(
            actions.is_empty(),
            "the committed refresh never replaced the switch: {actions:?}"
        );
    })
    .unwrap();
}
