use super::ReplaceViewCache;
use crate::database::action::refresh_generation;
use crate::{Action, ActionStatus, Error, DB};
use competing_store::{namespaced, CompetingStore};
use query::fetcher::ViewCacheStream;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use storage::corekv::{
    transact, Key, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture, RetryOptions, RetryTxn,
};
use storage::keys::datastore::ViewCacheKey;
use storage::RegolithStore;

#[path = "../common/competing_store.rs"]
mod competing_store;

async fn add_view(db: &Arc<DB>) -> schema::CollectionVersion {
    crate::DbTransactionRegistry::new(db.clone())
        .add_view(
            &defra_core::RequestContext::ambient(),
            "Source { value }",
            "type Cached @storage(mode: Materialized) { value: Int }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap()
        .remove(0)
}

async fn source_db() -> Arc<DB> {
    let mut db = DB::open(RegolithStore::in_memory().unwrap()).await.unwrap();
    db.set_event_bus(Arc::new(events::ChannelBus::new()));
    let db = Arc::new(db);
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type Source { value: Int }",
    )
    .await
    .unwrap();
    db
}

struct DeleteBeforeCommit {
    db: Arc<DB>,
    refresh: ReplaceViewCache,
}

impl RetryAttemptFn for DeleteBeforeCommit {
    fn run<'attempt>(
        &'attempt mut self,
        txn: &'attempt mut dyn RetryTxn,
    ) -> RetryAttemptFuture<'attempt> {
        Box::pin(async move {
            let staged = self.refresh.run(txn).await?;
            self.db
                .delete_collections(vec!["Cached".into()], false)
                .await
                .unwrap();
            Ok(staged)
        })
    }
}

async fn assert_empty_cache(db: &DB, root: u32) {
    let txn = db.new_txn(true).await.unwrap();
    let mut stream =
        views::CacheStream::open(&txn.headstore().unwrap(), &txn.datastore().unwrap(), root)
            .await
            .unwrap();
    let page = stream.next_page(1, usize::MAX).await.unwrap();
    assert!(page.items.is_empty());
    assert!(page.exhausted);
}

/// The key of the `index`th row the view `root` serves.
async fn serving_key(txn: &crate::txn::DbTxn, root: u32, index: u64) -> Vec<u8> {
    let generation = views::generation::serving_generation(&txn.headstore().unwrap(), root)
        .await
        .unwrap()
        .expect("the view serves a generation");
    ViewCacheKey::new(root, generation, index).bytes()
}

fn initial_refresh(db: &DB, view: &schema::CollectionVersion) -> ReplaceViewCache {
    ReplaceViewCache {
        version_id: view.version_id.clone(),
        collection_id: view.root_id,
        generation: 0,
        rows: vec![br#"{"value":7}"#.to_vec()],
        crdts: db.crdts().clone(),
    }
}

#[test]
#[mantra_macros::req_test("go.collection.delete.recreate")]
fn deleting_the_last_view_version_frees_the_root_owner_key_for_a_readded_view() {
    workers::block_on(async {
        let db = source_db().await;
        let old = add_view(&db).await;
        let batch = 7u64;
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        system
            .set(
                format!("/view-outcome/owner/{}", old.collection_id).as_bytes(),
                &batch.to_be_bytes(),
            )
            .await
            .unwrap();
        let old_batch = serde_json::json!({
            "ids": [old.collection_id],
            "phase": "Attempted",
            "cleanup": "None",
        });
        system
            .set(
                &[b"/view-outcome/batch/".as_slice(), &batch.to_be_bytes()].concat(),
                &serde_json::to_vec(&old_batch).unwrap(),
            )
            .await
            .unwrap();
        drop(system);
        txn.commit().await.unwrap();

        db.delete_collections(vec!["Cached".into()], false)
            .await
            .unwrap();
        let txn = db.new_txn(true).await.unwrap();
        assert!(
            txn.systemstore()
                .unwrap()
                .get(format!("/view-outcome/owner/{}", old.collection_id).as_bytes())
                .await
                .unwrap()
                .is_none(),
            "retiring the last version must release its owner key"
        );
        txn.discard().unwrap();
        let new = add_view(&db).await;
        assert_eq!(new.collection_id, old.collection_id);
        assert_ne!(new.root_id, old.root_id);
        assert!(db.list_actions().await.unwrap().is_empty());
        db.resume_view_actions().await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.recreate")]
fn prepared_refresh_cannot_repopulate_a_deleted_or_recreated_view() {
    workers::block_on(async {
        let db = source_db().await;
        let old = add_view(&db).await;
        let before_readd = initial_refresh(&db, &old);
        let after_readd = initial_refresh(&db, &old);
        let overlap = DeleteBeforeCommit {
            db: db.clone(),
            refresh: initial_refresh(&db, &old),
        };
        let error = transact::<_, ()>(&**db.store(), RetryOptions::new(1), None, Box::new(overlap))
            .await
            .unwrap_err();
        assert!(matches!(error, RetryAttemptError::Exhausted(conflict)
            if conflict.access == regolith::Access::Read));
        assert_empty_cache(&db, old.root_id).await;
        for attempt in [before_readd, after_readd] {
            let error =
                transact::<_, ()>(&**db.store(), RetryOptions::new(1), None, Box::new(attempt))
                    .await
                    .unwrap_err();
            assert!(matches!(error.downcast_abort::<crate::Error>(),
                Ok(crate::Error::CollectionVersionNotFound(id)) if id == old.version_id));
            assert_empty_cache(&db, old.root_id).await;
            if !db.has_collection("Cached").unwrap() {
                let new = add_view(&db).await;
                assert_eq!(new.version_id, old.version_id);
                assert_ne!(new.root_id, old.root_id);
            }
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn a_retired_refresh_cannot_fail_the_recreated_view() {
    workers::block_on(async {
        let db = source_db().await;
        let old = add_view(&db).await;
        let lease = db.register_view_refresh(&old).await.unwrap();
        db.delete_collections(vec!["Cached".into()], false)
            .await
            .unwrap();
        db.fail_action(lease, "deleted").await.unwrap();
        assert!(matches!(db.register_view_refresh(&old).await,
            Err(Error::CollectionVersionNotFound(id)) if id == old.version_id));
        assert!(db.list_actions().await.unwrap().is_empty());

        let new = add_view(&db).await;
        assert_eq!(old.collection_id, new.collection_id);
        assert_ne!(old.root_id, new.root_id);
        let current = db.register_view_refresh(&new).await.unwrap();
        db.fail_action(current, "current").await.unwrap();

        // Selection can precede deletion but registration follow the
        // replacement's own failure, even with the same version ID.
        let mut events = db
            .event_bus()
            .unwrap()
            .subscribe(&[events::EventName::ActionExecution]);
        assert!(matches!(db.register_view_refresh(&old).await,
            Err(Error::CollectionVersionNotFound(id)) if id == old.version_id));
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].status, ActionStatus::ERRORED);
        assert_eq!(actions[0].reason, "current");
        assert!(events.try_recv().is_err());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn a_refresh_cannot_claim_or_settle_a_rolled_view() {
    workers::block_on(async {
        for fail in [false, true] {
            let db = source_db().await;
            let old = add_view(&db).await;
            let stale = db.register_view_refresh(&old).await.unwrap();
            let new = add_note(&db).await;
            assert_eq!(new.collection_id, old.collection_id);
            assert_eq!(new.root_id, old.root_id);
            assert_ne!(new.version_id, old.version_id);
            assert!(db.list_actions().await.unwrap().is_empty());

            let current = db.register_view_refresh(&new).await.unwrap();
            assert!(matches!(
                db.register_action(&new.collection_id, Action::REFRESH_DATASTORE)
                    .await,
                Err(Error::ActionInProgress { .. })
            ));
            db.fail_action(current, "current").await.unwrap();
            let mut events = db
                .event_bus()
                .unwrap()
                .subscribe(&[events::EventName::ActionExecution]);
            if fail {
                db.fail_action(stale, "retired").await.unwrap();
            } else {
                db.complete_action(stale).await.unwrap();
            }
            assert!(matches!(db.register_view_refresh(&old).await,
                Err(Error::CollectionVersionNotFound(id)) if id == old.version_id));
            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].status, ActionStatus::ERRORED);
            assert_eq!(actions[0].reason, "current");
            assert!(events.try_recv().is_err());
            assert!(db.has_no_active_actions());
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn a_stale_lease_does_not_block_or_settle_a_replacement_refresh() {
    workers::block_on(async {
        for complete in [false, true] {
            let db = source_db().await;
            let old = add_view(&db).await;
            let stale = db.register_view_refresh(&old).await.unwrap();
            db.delete_collections(vec!["Cached".into()], false)
                .await
                .unwrap();
            let new = add_view(&db).await;
            let current = db.register_view_refresh(&new).await.unwrap();
            assert!(matches!(
                db.register_action(&new.collection_id, Action::REFRESH_DATASTORE)
                    .await,
                Err(Error::ActionInProgress { .. })
            ));
            db.fail_action(current, "current").await.unwrap();

            let mut events = db
                .event_bus()
                .unwrap()
                .subscribe(&[events::EventName::ActionExecution]);
            if complete {
                db.complete_action(stale).await.unwrap();
            } else {
                db.fail_action(stale, "retired").await.unwrap();
            }
            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].status, ActionStatus::ERRORED);
            assert_eq!(actions[0].reason, "current");
            assert!(events.try_recv().is_err());
            assert!(db.has_no_active_actions());
        }
    })
    .unwrap();
}

async fn add_note(db: &Arc<DB>) -> schema::CollectionVersion {
    db.patch_collection(
        &defra_core::RequestContext::ambient(),
        r#"[{"op":"add","path":"/Cached/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
        None,
    )
    .await
    .unwrap();
    db.require_collection("Cached").unwrap().schema().clone()
}

fn storage(materialized: bool) -> &'static str {
    if materialized {
        "Materialized"
    } else {
        "OnDemand"
    }
}

async fn set_materialized(db: &Arc<DB>, value: bool) -> schema::CollectionVersion {
    let patch = serde_json::json!([
        {"op": "replace", "path": "/Cached/ViewStorage", "value": storage(value)}
    ]);
    db.patch_collection(
        &defra_core::RequestContext::ambient(),
        &patch.to_string(),
        None,
    )
    .await
    .unwrap();
    let view = db.require_collection("Cached").unwrap().schema().clone();
    assert!(view.is_active);
    assert_eq!(view.view_storage.is_stored(), value);
    view
}

async fn patch_view_active(db: &Arc<DB>, version_id: &str, active: bool) {
    let patch = serde_json::json!([
        {"op": "replace", "path": format!("/{version_id}/IsActive"), "value": active}
    ]);
    db.patch_collection(
        &defra_core::RequestContext::ambient(),
        &patch.to_string(),
        None,
    )
    .await
    .unwrap();
    assert!(db
        .get_all_collection_versions()
        .await
        .unwrap()
        .iter()
        .any(|v| v.version_id == version_id && v.is_active == active));
}

async fn assert_current_error(db: &DB) {
    let actions = db.list_actions().await.unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].status, ActionStatus::ERRORED);
    assert_eq!(actions[0].reason, "current");
    assert!(db.has_no_active_actions());
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn deriving_an_active_view_from_an_inactive_version_retires_the_current_refresh() {
    workers::block_on(async {
        let db = source_db().await;
        let parent = add_view(&db).await;
        let active = add_note(&db).await;
        assert!(db
            .get_all_collection_versions()
            .await
            .unwrap()
            .iter()
            .any(|v| v.version_id == parent.version_id && !v.is_active));
        let stale = db.register_view_refresh(&active).await.unwrap();

        // A new version keeps its parent's activity unless the patch writes
        // it, so this one activates the derived version and switches the
        // sibling off, which keeps exactly one version active.
        let patch = serde_json::json!([
            {
                "op": "add",
                "path": format!("/{}/Fields/-", parent.version_id),
                "value": {"Name": "label", "Kind": "String"}
            },
            {"op": "replace", "path": format!("/{}/IsActive", parent.version_id), "value": true},
            {"op": "replace", "path": format!("/{}/IsActive", active.version_id), "value": false},
        ]);
        db.patch_collection(
            &defra_core::RequestContext::ambient(),
            &patch.to_string(),
            None,
        )
        .await
        .unwrap();
        let derived = db
            .get_all_collection_versions()
            .await
            .unwrap()
            .into_iter()
            .find(|v| v.fields.iter().any(|field| field.name == "label"))
            .unwrap();
        assert!(derived.is_active);
        assert_eq!(derived.collection_id, active.collection_id);
        assert!(db.list_actions().await.unwrap().is_empty());

        // The sibling no longer owns the registered name. It cannot claim
        // the new generation.
        assert!(matches!(db.register_view_refresh(&active).await,
            Err(Error::CollectionVersionNotFound(id)) if id == active.version_id));
        let generic = db
            .register_action(&derived.collection_id, Action::REFRESH_DATASTORE)
            .await
            .unwrap();
        assert!(matches!(
            db.register_view_refresh(&derived).await,
            Err(Error::ActionInProgress { .. })
        ));
        db.complete_action(generic).await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
        let current = db.register_view_refresh(&derived).await.unwrap();
        db.fail_action(current, "current").await.unwrap();
        db.fail_action(stale, "displaced").await.unwrap();
        assert_current_error(&db).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn deleting_the_active_view_version_retires_its_refresh_with_a_sibling() {
    workers::block_on(async {
        let db = source_db().await;
        let old = add_view(&db).await;
        let active = add_note(&db).await;
        let stale = db.register_view_refresh(&active).await.unwrap();
        db.delete_collection_version(&active.version_id, &[])
            .await
            .unwrap();
        assert!(db
            .get_all_collection_versions()
            .await
            .unwrap()
            .iter()
            .any(|v| v.version_id == old.version_id));
        assert!(db.list_actions().await.unwrap().is_empty());
        db.fail_action(stale, "deleted").await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn a_refresh_rejects_a_subject_before_staging_a_record() {
    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        let result = db.register_action_with_subject(&view.collection_id, Action::REFRESH_DATASTORE, "other").await;
        assert!(matches!(result, Err(Error::Other(message)) if message == "a datastore refresh has no subject"));
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn a_view_selected_before_an_in_place_query_change_cannot_claim_the_new_generation() {
    use query::DocMutator;

    workers::block_on(async {
        let db = source_db().await;
        let selected = add_view(&db).await;
        let source = db.require_collection("Source").unwrap();
        let mutator = crate::AutoCommitMutator::new(db.clone());
        for value in [7, 11] {
            let mut doc = document::Document::new(source.schema().clone());
            doc.set("value", document::NormalValue::Int(value)).unwrap();
            mutator.create("Source", doc).await.unwrap();
        }

        // Commit between selection and registration, before there is a lease to retire.
        db.patch_collection(
            &defra_core::RequestContext::ambient(),
            r#"[
                {"op":"replace","path":"/Cached/IsActive","value":true},
                {"op":"add","path":"/Cached/Query/Query/Filter","value":{"Conditions":{"value":{"_eq":11}}}}
            ]"#,
            None,
        )
        .await
        .unwrap();
        let current = db.require_collection("Cached").unwrap();
        assert_eq!(current.schema().root_id, selected.root_id);
        assert_eq!(current.schema().version_id, selected.version_id);
        assert_ne!(current.schema().query, selected.query);

        let mut events = db
            .event_bus()
            .unwrap()
            .subscribe(&[events::EventName::ActionExecution]);
        assert!(matches!(db.register_view_refresh(&selected).await,
            Err(Error::CollectionVersionNotFound(id)) if id == selected.version_id));
        assert!(events.try_recv().is_err());
        assert!(db.has_no_active_actions());
        assert!(db.list_actions().await.unwrap().is_empty());
        assert_empty_cache(&db, selected.root_id).await;

        db.refresh_views(crate::CollectionSelector::all()).await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
        let txn = db.new_txn(true).await.unwrap();
        let mut stream = views::CacheStream::open(
            &txn.headstore().unwrap(),
            &txn.datastore().unwrap(),
            selected.root_id,
        )
        .await
        .unwrap();
        let page = stream.next_page(usize::MAX, usize::MAX).await.unwrap();
        assert!(page.exhausted);
        let rows: Vec<serde_json::Value> = page
            .items
            .iter()
            .map(|item| serde_json::from_slice(&item.bytes).unwrap())
            .collect();
        assert_eq!(rows, vec![serde_json::json!({"value": 11})]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn changing_a_query_in_place_fences_the_old_refresh() {
    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        let stale = db.register_view_refresh(&view).await.unwrap();
        let rows = initial_refresh(&db, &view);
        db.patch_collection(
            &defra_core::RequestContext::ambient(),
            r#"[{"op":"replace","path":"/Cached/IsActive","value":true},{"op":"add","path":"/Cached/Query/Query/Limit","value":1}]"#,
            None,
        ).await.unwrap();
        let current = db.require_collection("Cached").unwrap().schema().clone();
        assert_eq!(current.version_id, view.version_id);
        assert_ne!(current.query, view.query);
        assert!(db.list_actions().await.unwrap().is_empty());
        let replacement = db.register_view_refresh(&current).await.unwrap();
        db.fail_action(stale, "old query").await.unwrap();
        let error = transact::<_, ()>(&**db.store(), RetryOptions::new(1), None, Box::new(rows)).await.unwrap_err();
        assert!(matches!(error.downcast_abort::<Error>(), Ok(Error::CollectionVersionNotFound(id)) if id == view.version_id));
        assert_empty_cache(&db, view.root_id).await;
        db.fail_action(replacement, "current").await.unwrap();
        assert_current_error(&db).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn dematerializing_a_view_in_place_retires_its_refresh() {
    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        let stale = db.register_view_refresh(&view).await.unwrap();
        let plain = set_materialized(&db, false).await;
        assert_eq!(plain.version_id, view.version_id);
        assert!(db.list_actions().await.unwrap().is_empty());
        db.fail_action(stale, "dematerialized").await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn patching_a_view_inactive_in_place_retires_its_refresh() {
    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        let stale = db.register_view_refresh(&view).await.unwrap();
        db.patch_collection(
            &defra_core::RequestContext::ambient(),
            r#"[{"op":"replace","path":"/Cached/IsActive","value":false}]"#,
            None,
        )
        .await
        .unwrap();
        assert!(db
            .get_all_collection_versions()
            .await
            .unwrap()
            .iter()
            .any(|v| v.version_id == view.version_id && !v.is_active));
        assert!(db.list_actions().await.unwrap().is_empty());
        db.fail_action(stale, "inactive").await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn deactivating_a_view_retires_its_refresh_only_on_commit() {
    use query::txn::TransactionRegistry;

    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        let stale = db.register_view_refresh(&view).await.unwrap();
        let registry = crate::DbTransactionRegistry::new(db.clone());
        for commit in [false, true] {
            let handle = registry.begin(false).await.unwrap();
            registry
                .set_collection_active_in_txn_as(
                    &defra_core::RequestContext::ambient(),
                    handle.as_str(),
                    &view.version_id,
                    false,
                )
                .await
                .unwrap();
            if commit {
                registry.commit(&handle).await.unwrap();
            } else {
                registry.discard(&handle).await.unwrap();
                let actions = db.list_actions().await.unwrap();
                assert_eq!(actions.len(), 1);
                assert_eq!(actions[0].status, ActionStatus::IN_PROGRESS);
                assert!(matches!(
                    db.register_view_refresh(&view).await,
                    Err(Error::ActionInProgress { .. })
                ));
            }
        }
        assert!(db.list_actions().await.unwrap().is_empty());
        db.fail_action(stale, "deactivated").await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn rematerializing_a_view_retires_a_generic_refresh() {
    workers::block_on(async {
        let db = source_db().await;
        add_view(&db).await;
        let plain = set_materialized(&db, false).await;
        let stale = db
            .register_action(&plain.collection_id, Action::REFRESH_DATASTORE)
            .await
            .unwrap();
        let view = set_materialized(&db, true).await;
        assert_eq!(view.version_id, plain.version_id);
        let current = db.register_view_refresh(&view).await.unwrap();
        db.fail_action(current, "current").await.unwrap();
        db.fail_action(stale, "generic").await.unwrap();
        assert_current_error(&db).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn reactivating_a_non_materialized_view_in_place_retires_a_generic_refresh() {
    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        let plain = set_materialized(&db, false).await;
        assert_eq!(plain.version_id, view.version_id);
        patch_view_active(&db, &plain.version_id, false).await;
        let stale = db
            .register_action(&plain.collection_id, Action::REFRESH_DATASTORE)
            .await
            .unwrap();
        patch_view_active(&db, &plain.version_id, true).await;
        let reactivated = db.require_collection("Cached").unwrap();
        assert!(!reactivated.schema().view_storage.is_stored());
        assert!(db.list_actions().await.unwrap().is_empty());

        let current = db
            .register_action(&plain.collection_id, Action::REFRESH_DATASTORE)
            .await
            .unwrap();
        db.fail_action(current, "current").await.unwrap();
        db.fail_action(stale, "inactive").await.unwrap();
        assert_current_error(&db).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn adding_an_active_version_retires_a_generic_refresh() {
    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        patch_view_active(&db, &view.version_id, false).await;
        let stale = db
            .register_action(&view.collection_id, Action::REFRESH_DATASTORE)
            .await
            .unwrap();
        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[view.version_id.parse().unwrap()],
        )
        .unwrap();
        // Isolate the added-version write. A deactivation in the same
        // patch would itself retire the claim and mask a missing fence.
        let mut txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        let mut added = view.clone();
        added.version_id = block.cid.to_string();
        db.store_added_version(&mut txn, added).await.unwrap();
        txn.commit().await.unwrap();
        assert_eq!(
            db.require_collection("Cached").unwrap().version_id(),
            block.cid.to_string()
        );
        assert!(db.list_actions().await.unwrap().is_empty());
        let current = db
            .register_action(&view.collection_id, Action::REFRESH_DATASTORE)
            .await
            .unwrap();
        db.fail_action(current, "current").await.unwrap();
        db.fail_action(stale, "displaced").await.unwrap();
        assert_current_error(&db).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn reactivating_a_view_fences_a_refresh_claimed_before_its_record_exists() {
    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        // Keep the local claim without publishing its start record, as when
        // registration pauses between acquiring the lease and writing it.
        let txn = db.new_txn(false).await.unwrap();
        let stale = db
            .stage_action(
                &txn.systemstore().unwrap(),
                &view.collection_id,
                Action::REFRESH_DATASTORE,
                "",
            )
            .await
            .unwrap();
        let before = refresh_generation(&txn.systemstore().unwrap(), &view.collection_id)
            .await
            .unwrap();
        txn.discard().unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());

        patch_view_active(&db, &view.version_id, false).await;
        patch_view_active(&db, &view.version_id, true).await;
        let stale_write = ReplaceViewCache {
            generation: before,
            ..initial_refresh(&db, &view)
        };
        let error = transact::<_, ()>(
            &**db.store(),
            RetryOptions::new(1),
            None,
            Box::new(stale_write),
        )
        .await
        .unwrap_err();
        assert!(matches!(error.downcast_abort::<Error>(),
            Ok(Error::CollectionVersionNotFound(id)) if id == view.version_id));
        assert_empty_cache(&db, view.root_id).await;

        let current = db.register_view_refresh(&view).await.unwrap();
        let generation = {
            let txn = db.new_txn(true).await.unwrap();
            refresh_generation(&txn.systemstore().unwrap(), &view.collection_id)
                .await
                .unwrap()
        };
        assert_ne!(generation, before);
        db.fail_action(current, "current").await.unwrap();
        db.fail_action(stale, "retired").await.unwrap();
        assert_current_error(&db).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn reactivating_the_original_view_version_does_not_revive_its_refresh() {
    workers::block_on(async {
        let db = source_db().await;
        let old = add_view(&db).await;
        let stale = db.register_view_refresh(&old).await.unwrap();
        let prepared = initial_refresh(&db, &old);
        let new = add_note(&db).await;
        assert_ne!(new.version_id, old.version_id);
        let displaced = db.register_view_refresh(&new).await.unwrap();
        db.set_active_collection_version(&old.version_id)
            .await
            .unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
        let current = db.register_view_refresh(&old).await.unwrap();
        let error = transact::<_, ()>(
            &**db.store(),
            RetryOptions::new(1),
            None,
            Box::new(prepared),
        )
        .await
        .unwrap_err();
        assert!(matches!(error.downcast_abort::<Error>(),
            Ok(Error::CollectionVersionNotFound(id)) if id == old.version_id));
        assert_empty_cache(&db, old.root_id).await;
        db.fail_action(current, "current").await.unwrap();
        db.fail_action(stale, "retired").await.unwrap();
        assert_eq!(db.list_actions().await.unwrap()[0].reason, "current");
        assert!(!db.has_no_active_actions());
        db.fail_action(displaced, "displaced").await.unwrap();
        assert_current_error(&db).await;
    })
    .unwrap();
}

async fn competing_refresh() -> (Arc<DB>, CompetingStore, schema::CollectionVersion) {
    let (store, control) = CompetingStore::over(Arc::new(RegolithStore::in_memory().unwrap()));
    let db = Arc::new(DB::new(store).unwrap());
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type Source { value: Int }",
    )
    .await
    .unwrap();
    let old = add_view(&db).await;
    (db, control, old)
}

fn replace_root_before_commit(control: &CompetingStore, old: &schema::CollectionVersion) {
    use storage::keys::systemstore::CollectionID;
    use storage::namespace::Namespace;

    control.write.store(Some((
        namespaced(
            Namespace::Systemstore,
            &CollectionID::new(&old.collection_id).bytes(),
        ),
        (old.root_id + 1).to_string().into_bytes(),
    )));
    control.attempts.store(0, Ordering::SeqCst);
    control.owed.store(1, Ordering::SeqCst);
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn registering_a_refresh_rechecks_the_root_on_retry() {
    workers::block_on(async {
        let (db, control, _) = competing_refresh().await;
        let source = db.require_collection("Source").unwrap();
        let old = source.schema();
        replace_root_before_commit(&control, old);
        assert!(matches!(
            db.register_action(&old.collection_id, Action::REFRESH_DATASTORE).await,
            Err(Error::CollectionNotFound(id)) if id == old.collection_id
        ));
        assert_eq!(control.attempts.load(Ordering::SeqCst), 2);
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
    workers::block_on(async {
        let (db, control, old) = competing_refresh().await;
        replace_root_before_commit(&control, &old);
        assert!(
            matches!(db.register_action(&old.collection_id, Action::REFRESH_DATASTORE).await,
            Err(Error::CollectionVersionNotFound(id)) if id == old.version_id)
        );
        assert_eq!(control.attempts.load(Ordering::SeqCst), 2);
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
    workers::block_on(async {
        let (db, control, old) = competing_refresh().await;
        replace_root_before_commit(&control, &old);
        assert!(matches!(db.register_view_refresh(&old).await,
            Err(Error::CollectionVersionNotFound(id)) if id == old.version_id));
        assert_eq!(control.attempts.load(Ordering::SeqCst), 2);
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn registering_a_refresh_rechecks_a_live_owner_on_retry() {
    workers::block_on(async {
        for view_refresh in [false, true] {
            let (db, control, view) = competing_refresh().await;
            control.write.store(Some((
                namespaced(
                    storage::namespace::Namespace::Systemstore,
                    format!("/view-outcome/owner/{}", view.collection_id).as_bytes(),
                ),
                5u64.to_be_bytes().to_vec(),
            )));
            control.attempts.store(0, Ordering::SeqCst);
            control.owed.store(1, Ordering::SeqCst);
            let result = if view_refresh {
                db.register_view_refresh(&view).await.err()
            } else {
                db.register_action(&view.collection_id, Action::REFRESH_DATASTORE)
                    .await
                    .err()
            };
            assert!(
                matches!(result, Some(Error::ActionInProgress { .. })),
                "{view_refresh}: {result:?}"
            );
            assert_eq!(control.attempts.load(Ordering::SeqCst), 2);
            assert!(db.list_actions().await.unwrap().is_empty());
            assert!(db.has_no_active_actions());
            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert_eq!(
                system
                    .get(format!("/view-outcome/owner/{}", view.collection_id).as_bytes())
                    .await
                    .unwrap()
                    .as_deref(),
                Some(&5u64.to_be_bytes()[..])
            );
            drop(system);
            txn.discard().unwrap();
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn a_failed_refresh_rechecks_the_root_on_retry() {
    workers::block_on(async {
        for complete in [false, true] {
            let (db, control, old) = competing_refresh().await;
            let lease = db.register_view_refresh(&old).await.unwrap();
            // The competitor changes just the mapping, leaving an in-progress
            // record that neither terminal write may touch on retry.
            replace_root_before_commit(&control, &old);
            if complete {
                db.complete_action(lease).await.unwrap();
            } else {
                db.fail_action(lease, "old refresh").await.unwrap();
            }
            assert_eq!(control.attempts.load(Ordering::SeqCst), 2);
            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].status, ActionStatus::IN_PROGRESS);
            assert!(actions[0].reason.is_empty());
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch_replacement")]
fn replacing_the_only_view_version_cannot_retire_the_replacement_root() {
    workers::block_on(async {
        let db = source_db().await;
        let old = add_view(&db).await;
        let stale = initial_refresh(&db, &old);
        let mut replacement = old.clone();
        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[old.version_id.parse().unwrap()],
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
        let patch = serde_json::json!([
            {"op": "remove", "path": format!("/{}", old.version_id)},
            {"op": "add", "path": format!("/{}", replacement.version_id), "value": replacement}
        ]);
        // A reservation for an unrelated definition made on the old snapshot
        // must still commit after the patch allocates the replacement's root.
        let unrelated = db.new_txn(false).await.unwrap();
        let other_root = db
            .ensure_persisted_collection_short_id(&unrelated.systemstore().unwrap(), "other")
            .await
            .unwrap();
        db.patch_collection(
            &defra_core::RequestContext::ambient(),
            &patch.to_string(),
            None,
        )
        .await
        .unwrap();
        unrelated.commit().await.unwrap();
        let versions = db.get_all_collection_versions().await.unwrap();
        assert!(!versions.iter().any(|v| v.version_id == old.version_id));
        let retained = versions
            .iter()
            .find(|v| v.version_id == replacement.version_id)
            .unwrap();
        assert_ne!(retained.root_id, old.root_id);
        assert_ne!(retained.root_id, other_root);
        assert_ne!(retained.root_id, 0);
        assert_eq!(
            db.require_collection("Cached").unwrap().schema().root_id,
            retained.root_id
        );
        assert!(!db.is_collection_forbidden(&old.collection_id).unwrap());
        let txn = db.new_txn(true).await.unwrap();
        let blocks = txn.blockstore().unwrap();
        let stored = blocks.get(&block.cid.to_bytes()).await.unwrap().unwrap();
        assert_eq!(stored.as_ref(), block.bytes.as_slice());
        for id in std::iter::once(&retained.collection_id)
            .chain(retained.fields.iter().map(|field| &field.id))
            .filter(|id| !id.is_empty())
        {
            let cid = id.parse::<cid::Cid>().unwrap();
            assert!(blocks.has(&cid.to_bytes()).await.unwrap(), "missing {id}");
        }
        let error = transact::<_, ()>(&**db.store(), RetryOptions::new(1), None, Box::new(stale))
            .await
            .unwrap_err();
        assert!(matches!(error.downcast_abort::<crate::Error>(),
            Ok(crate::Error::CollectionVersionNotFound(id)) if id == old.version_id));
        assert_empty_cache(&db, old.root_id).await;
        assert_empty_cache(&db, retained.root_id).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn mixed_view_versions_share_one_cache() {
    use storage::keys::systemstore::{CollectionKey, CollectionVersionKey};

    workers::block_on(async {
        let db = source_db().await;
        let mut view = add_view(&db).await;
        // A cacheless head and its inactive materialized sibling use one
        // root. The head sorts first in the version scan.
        view.is_active = false;
        let mut head = view.clone();
        head.version_id = format!("a{}", view.version_id);
        head.is_active = true;
        head.view_storage = schema::ViewStorage::OnDemand;
        let txn = db.new_txn(false).await.unwrap();
        {
            let system = txn.systemstore().unwrap();
            for version in [&view, &head] {
                system
                    .set(
                        &CollectionKey::new(&version.version_id).bytes(),
                        &serde_json::to_vec(version).unwrap(),
                    )
                    .await
                    .unwrap();
            }
            system
                .set(
                    &CollectionVersionKey::new(&head.collection_id, &head.version_id).bytes(),
                    b"1",
                )
                .await
                .unwrap();
            system
                .set(
                    &storage::keys::systemstore::CollectionNameKey::new(&head.name).bytes(),
                    head.version_id.as_bytes(),
                )
                .await
                .unwrap();
            txn.datastore()
                .unwrap()
                .set(
                    &ViewCacheKey::new(view.root_id, 0, 0).bytes(),
                    br#"{"value":7}"#,
                )
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        let error = db
            .delete_collections(vec![view.name.clone()], false)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cannot delete a collection that has documents"),
            "{error}"
        );
        db.delete_collection_version(&view.version_id, &[])
            .await
            .unwrap();
        let error = db
            .delete_collection_version(&head.version_id, &[])
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cannot delete a collection that has documents"),
            "{error}"
        );
    })
    .unwrap();
}

struct OverlappingRefresh {
    store: Arc<storage::DynStore>,
    shorter: ReplaceViewCache,
    longer: Option<ReplaceViewCache>,
}

impl RetryAttemptFn for OverlappingRefresh {
    fn run<'attempt>(
        &'attempt mut self,
        txn: &'attempt mut dyn RetryTxn,
    ) -> RetryAttemptFuture<'attempt> {
        Box::pin(async move {
            let result = self.shorter.run(txn).await?;
            // Publish the larger result after the short refresh has scanned,
            // so only a fresh scan can discover and remove the trailing row.
            if let Some(longer) = self.longer.take() {
                transact::<_, ()>(&*self.store, RetryOptions::new(1), None, Box::new(longer))
                    .await?;
            } else {
                // The longer refresh switched the view first: the shorter one
                // read the h/vg/ record it rewrites, so it re-runs.
                assert_eq!(
                    txn.previous_conflict().unwrap().access,
                    regolith::Access::Read,
                );
            }
            Ok(result)
        })
    }
}

#[test]
fn concurrent_cache_replacement_removes_rows_inserted_after_its_scan() {
    workers::block_on(async {
        let db = source_db().await;
        let view = add_view(&db).await;
        let collection_id = view.root_id;
        let first = br#"{"value":1}"#;
        let trailing = br#"{"value":2}"#;
        transact::<_, ()>(
            &**db.store(),
            RetryOptions::new(1),
            None,
            Box::new(ReplaceViewCache {
                version_id: view.version_id.clone(),
                collection_id,
                generation: 0,
                rows: vec![first.to_vec()],
                crdts: db.crdts().clone(),
            }),
        )
        .await
        .unwrap();
        let attempt = OverlappingRefresh {
            store: db.store().clone(),
            shorter: ReplaceViewCache {
                version_id: view.version_id.clone(),
                collection_id,
                generation: 0,
                rows: vec![first.to_vec()],
                crdts: db.crdts().clone(),
            },
            longer: Some(ReplaceViewCache {
                version_id: view.version_id,
                collection_id,
                generation: 0,
                rows: vec![first.to_vec(), trailing.to_vec()],
                crdts: db.crdts().clone(),
            }),
        };

        transact::<_, ()>(&**db.store(), RetryOptions::new(2), None, Box::new(attempt))
            .await
            .unwrap();

        let txn = db.new_txn(true).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let first_key = serving_key(&txn, collection_id, 0).await;
        let trailing_key = serving_key(&txn, collection_id, 1).await;
        assert_eq!(
            datastore.get(&first_key).await.unwrap().as_deref(),
            Some(first.as_slice())
        );
        assert!(
            !datastore.has(&trailing_key).await.unwrap(),
            "the shorter refresh left a row from the longer refresh"
        );
    })
    .unwrap();
}
