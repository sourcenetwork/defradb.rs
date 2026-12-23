//! An unreadable action record cannot turn uncertainty into a false failure.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acp::DocumentACP;
use db::{CollectionSelector, DbTransactionRegistry, DB};
use defra_core::{ActionStatus, RequestContext};
use events::{Bus, ChannelBus, EventName};
use query::TransactionRegistry as _;
use regolith::sync::Event;
use storage::corekv::{IterOptions, Store};

use super::common::status_read_failure::{ReadFamily, StatusReadFailure};
use super::external_registration::{alice, RemoteAcp};
use super::external_view_cleanup::{
    add_view, as_alice, materialized_view, LostCommitAnswer, LIVE_VIEW, ONE_MATERIALIZED_VIEW,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Read,
    ReadAndReconcile,
}

fn outcome_store(
    inner: Arc<LostCommitAnswer>,
    fault: Fault,
    family: ReadFamily,
) -> Arc<StatusReadFailure<LostCommitAnswer>> {
    Arc::new(
        match fault {
            Fault::None => StatusReadFailure::without_read_failure(inner),
            Fault::Read => StatusReadFailure::new(inner),
            Fault::ReadAndReconcile => StatusReadFailure::with_reconcile_failure(inner),
        }
        .failing_reads_of(family),
    )
}

fn outcome_inner(lands: bool, disk: Option<&tempfile::TempDir>) -> Arc<LostCommitAnswer> {
    Arc::new(match disk {
        Some(disk) => {
            LostCommitAnswer::with_store(storage::RegolithStore::open(disk.path()).unwrap(), lands)
        }
        None => LostCommitAnswer::new(lands),
    })
}

async fn reopened_outcome(
    store: Arc<StatusReadFailure<LostCommitAnswer>>,
    path: &Path,
    lands: bool,
    parked_cleanup: bool,
) {
    assert_eq!(store.reconcile_injected(), 1);
    store.close().await.unwrap();
    drop(store);
    let store = Arc::new(storage::RegolithStore::open(path).unwrap());
    let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
    let mut events = bus.subscribe(&[EventName::ActionExecution]);
    let mut reopened = DB::open_from_arc(store.clone()).await.unwrap();
    reopened.set_event_bus(bus);
    let reopened = Arc::new(reopened);
    reopened.resume_view_actions().await.unwrap();
    let actions = reopened.list_actions().await.unwrap();
    if lands {
        assert!(actions.is_empty(), "{actions:?}");
    } else {
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].status, ActionStatus::ERRORED, "{actions:?}");
        assert_eq!(
            actions[0].reason,
            "view execution was interrupted before its outcome could be recorded"
        );
    }
    let message = events.try_recv().unwrap();
    let event = message.as_action_execution().unwrap();
    assert_eq!(event.status, expected_statuses(lands)[1]);
    if lands {
        assert!(reopened.get_collection("UserView").unwrap().is_some());
    }
    let txn = store.new_txn(true).await.unwrap();
    let mut parked = txn
        .iterator(IterOptions::new().with_prefix(b"s/view-outcome/cleanup/".to_vec()))
        .await
        .unwrap();
    assert_eq!(parked.next().await.unwrap().is_some(), parked_cleanup);
    parked.close().await.unwrap();
    txn.discard();
}

/// Reopens the store of an `AddView` whose outcome read failed, and whose
/// landed build then failed too. An unlanded one runs nothing after the
/// failed read: the reopened node finds no view and no action, and its
/// cleanup, with the registration it would undo, stays owed for recovery
/// with the provider. A landed one keeps its view and registration, owes no
/// cleanup, and the reopened node builds the view.
async fn reopened_add_view(
    store: Arc<StatusReadFailure<LostCommitAnswer>>,
    path: &Path,
    lands: bool,
    remote: &Arc<RemoteAcp>,
) {
    assert_eq!(store.reconcile_injected(), usize::from(lands));
    store.close().await.unwrap();
    drop(store);
    let store = Arc::new(storage::RegolithStore::open(path).unwrap());
    let reopened = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
    reopened.resume_view_actions().await.unwrap();
    reopened.start_owed_view_builds();
    assert_eq!(
        reopened.get_collection("UserView").unwrap().is_some(),
        lands
    );
    // A landed view's build record is written by its commit and deleted by
    // its build, so no record left means the view was built.
    let actions = settled_actions(&reopened).await;
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(remote.registered_objects(), 1);
    assert_eq!(cleanup_is_owed(&store).await, !lands);
}

/// Whether a standalone view cleanup obligation is still owed in `store`.
async fn cleanup_is_owed<S>(store: &Arc<S>) -> bool
where
    S: Store,
{
    let txn = store.new_txn(true).await.unwrap();
    let mut parked = txn
        .iterator(IterOptions::new().with_prefix(b"s/view-outcome/cleanup/".to_vec()))
        .await
        .unwrap();
    let owed = parked.next().await.unwrap().is_some();
    parked.close().await.unwrap();
    txn.discard();
    owed
}

/// The actions left once the builds running in the background have ended
/// and cleared their records, or what is left when they do not.
async fn settled_actions(db: &Arc<DB>) -> Vec<db::ActionExecution> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let actions = db.list_actions().await.unwrap();
        if actions.is_empty() || std::time::Instant::now() > deadline {
            return actions;
        }
        workers::yield_now().await;
    }
}

async fn add_view_outcome(lands: bool, fault: Fault) {
    let disk = (fault == Fault::ReadAndReconcile).then(|| tempfile::tempdir().unwrap());
    let inner = outcome_inner(lands, disk.as_ref());
    // An AddView's outcome is read from its standalone cleanup obligation,
    // which its commit retires, so that is the read the fault fails.
    let store = outcome_store(inner.clone(), fault, ReadFamily::ViewCleanup);
    let remote = RemoteAcp::new();
    let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
    let mut database = DB::open_from_arc(store.clone()).await.unwrap();
    database.set_event_bus(bus.clone());
    let db = Arc::new(database);
    db.add_collection(
        &RequestContext::ambient(),
        r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
    )
    .await
    .unwrap();
    db.set_document_acp(Arc::new(acp::ExternalDocumentAcp::new(
        remote.clone(),
        store.clone(),
    )));
    let registry = DbTransactionRegistry::new(db.clone());
    let armed = Arc::new(AtomicBool::new(false));
    let arm_store = Arc::downgrade(&inner);
    drop(inner);
    remote.on_registration(Arc::new(move || {
        if !armed.swap(true, Ordering::SeqCst) {
            arm_store.upgrade().unwrap().arm();
        }
    }));
    let mut events = bus.subscribe(&[EventName::ActionExecution]);

    let error = add_view(&registry, ONE_MATERIALIZED_VIEW)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("answer was lost"), "{error}");
    assert_eq!(store.injected(), usize::from(fault != Fault::None));
    if fault == Fault::ReadAndReconcile {
        drop(registry);
        drop(db);
        reopened_add_view(store, disk.as_ref().unwrap().path(), lands, &remote).await;
        return;
    }
    // No AddView commit holds a build, so its outcome comes from its retired
    // cleanup obligation, never from an action record: a landed view is
    // built after the commit, even when that obligation cannot be read, and
    // an unlanded one leaves no action behind. A failed read keeps the
    // cleanup owed, so an unlanded registration is undone by the recovery
    // that settles it.
    assert_eq!(db.get_collection("UserView").unwrap().is_some(), lands);
    if fault == Fault::Read && !lands {
        // Without an answer the cleanup stays owed, with the registration it
        // would undo, for recovery to settle.
        assert_eq!(remote.registered_objects(), 1);
        assert!(cleanup_is_owed(&store).await);
    } else {
        assert_eq!(remote.registered_objects(), usize::from(lands));
    }
    let mut statuses = Vec::new();
    while let Ok(event) = events.try_recv() {
        statuses.push(event.as_action_execution().unwrap().status);
    }
    let built = if lands {
        expected_statuses(true)
    } else {
        Vec::new()
    };
    assert_eq!(statuses, built);
    let actions = db.list_actions().await.unwrap();
    assert!(actions.is_empty(), "{actions:?}");
    drop(disk);
}

async fn refresh_outcome(lands: bool, fault: Fault) {
    let disk = (fault == Fault::ReadAndReconcile).then(|| tempfile::tempdir().unwrap());
    let inner = outcome_inner(lands, disk.as_ref());
    let store = outcome_store(inner.clone(), fault, ReadFamily::ActionStatus);
    let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
    let mut database = DB::open_from_arc(store.clone()).await.unwrap();
    database.set_event_bus(bus.clone());
    let db = Arc::new(database);
    db.add_collection(&RequestContext::ambient(), "type Users { name: String }")
        .await
        .unwrap();
    db.create_view_collections_as(
        &RequestContext::ambient(),
        vec![materialized_view()],
        None,
        None,
    )
    .await
    .unwrap();
    let mut events = bus.subscribe(&[EventName::ActionExecution]);
    inner.arm();
    drop(inner);
    let error = db
        .refresh_views(CollectionSelector::all())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("answer was lost"), "{error}");
    assert_eq!(store.injected(), usize::from(fault != Fault::None));
    if fault == Fault::ReadAndReconcile {
        drop(db);
        reopened_outcome(store, disk.as_ref().unwrap().path(), lands, false).await;
        return;
    }
    let mut statuses = Vec::new();
    while let Ok(event) = events.try_recv() {
        statuses.push(event.as_action_execution().unwrap().status);
    }
    assert_eq!(statuses, expected_statuses(lands));
    let actions = db.list_actions().await.unwrap();
    if lands {
        assert!(
            actions.is_empty(),
            "a landed refresh was failed: {actions:?}"
        );
    } else {
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].status, ActionStatus::ERRORED, "{actions:?}");
    }
}

fn expected_statuses(lands: bool) -> Vec<ActionStatus> {
    vec![
        ActionStatus::IN_PROGRESS,
        if lands {
            ActionStatus::COMPLETED
        } else {
            ActionStatus::ERRORED
        },
    ]
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_add_view_is_not_failed_when_its_action_read_fails() {
    workers::block_on(add_view_outcome(true, Fault::Read)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_unlanded_add_view_settles_when_its_action_read_fails() {
    workers::block_on(add_view_outcome(false, Fault::Read)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_refresh_is_not_failed_when_its_action_read_fails() {
    workers::block_on(refresh_outcome(true, Fault::Read)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_unlanded_refresh_settles_when_its_action_read_fails() {
    workers::block_on(refresh_outcome(false, Fault::Read)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_add_view_reports_completion_without_commit_callbacks() {
    workers::block_on(add_view_outcome(true, Fault::None)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_refresh_reports_completion_without_commit_callbacks() {
    workers::block_on(refresh_outcome(true, Fault::None)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_unlanded_add_view_recovers_after_both_outcome_paths_fail() {
    workers::block_on(add_view_outcome(false, Fault::ReadAndReconcile)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_unlanded_refresh_recovers_after_both_outcome_paths_fail() {
    workers::block_on(refresh_outcome(false, Fault::ReadAndReconcile)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_add_view_recovers_after_both_outcome_paths_fail() {
    workers::block_on(add_view_outcome(true, Fault::ReadAndReconcile)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_refresh_recovers_after_both_outcome_paths_fail() {
    workers::block_on(refresh_outcome(true, Fault::ReadAndReconcile)).unwrap();
}

/// Without a document ACP provider an `AddView` holds no cleanup
/// obligation, so a lost commit answer leaves nothing to say whether it
/// landed: the catalog is reloaded, and a view that landed is built rather
/// than left with an `IN_PROGRESS` build record.
#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_add_view_without_a_document_acp_provider_builds_what_landed() {
    workers::block_on(async {
        for lands in [true, false] {
            let store = Arc::new(LostCommitAnswer::new(lands));
            let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
            db.add_collection(&RequestContext::ambient(), "type Users { name: String }")
                .await
                .unwrap();
            let registry = DbTransactionRegistry::new(db.clone());
            store.arm();
            let error = registry
                .add_view(
                    &RequestContext::ambient(),
                    "Users { name }",
                    "type UserView @storage(mode: Materialized) { name: String }",
                    None,
                    Default::default(),
                )
                .await
                .unwrap_err();
            assert!(error.to_string().contains("answer was lost"), "{error}");
            assert_eq!(db.get_collection("UserView").unwrap().is_some(), lands);
            let actions = db.list_actions().await.unwrap();
            assert!(actions.is_empty(), "lands: {lands}, {actions:?}");
        }
    })
    .unwrap();
}

#[derive(Default)]
struct HoldRefresh {
    armed: AtomicBool,
    started: Event,
    release: Event,
}

impl db::ActionStartGate for HoldRefresh {
    fn enter<'gate>(
        &'gate self,
        _collection: &'gate str,
        _action: db::Action,
    ) -> db::ActionStartWait<'gate> {
        Box::pin(async move {
            if self.armed.load(Ordering::SeqCst) {
                self.started.set();
                self.release.wait().await;
            }
        })
    }
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn view_maintenance_leaves_a_live_action_batch_alone() {
    workers::block_on(async {
        let gate = Arc::new(HoldRefresh::default());
        let db = Arc::new(
            DB::open_with_options(
                storage::RegolithStore::in_memory().unwrap(),
                db::database::DbOptions::default().with_action_start_gate(gate.clone()),
            )
            .await
            .unwrap(),
        );
        db.add_collection(&RequestContext::ambient(), "type Users { name: String }")
            .await
            .unwrap();
        db.create_view_collections_as(
            &RequestContext::ambient(),
            vec![materialized_view()],
            None,
            None,
        )
        .await
        .unwrap();
        gate.armed.store(true, Ordering::SeqCst);
        let (refresh, ()) = futures::join!(db.refresh_views(CollectionSelector::all()), async {
            gate.started.wait().await;
            db.resume_view_actions().await.unwrap();
            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].status, ActionStatus::IN_PROGRESS);
            gate.release.set();
        });
        refresh.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
    })
    .unwrap();
}

#[test]
fn a_registration_answer_cannot_identify_which_same_actor_attempt_created_an_object() {
    workers::block_on(async {
        let remote = RemoteAcp::new();
        let actor = alice();
        let objects = [acp::AcpObject::new("remote-policy", "users", "view")];

        let first = remote.register_objects(&actor, &objects).await;
        let second = remote.register_objects(&actor, &objects).await;

        assert!(matches!(first, Ok(())));
        assert!(matches!(second, Ok(())));
        assert_eq!(remote.registered_objects(), 1);
        assert_eq!(
            remote
                .get_doc_owner("remote-policy", "users", "view")
                .await
                .unwrap(),
            Some(actor)
        );
    })
    .unwrap();
}

#[test]
fn local_zanzibar_view_registration_shares_the_view_commit() {
    workers::block_on(async {
        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        let zanzibar = Arc::new(acp::PersistentZanzibarStore::from_store(store));
        let provider = Arc::new(acp::ZanzibarDocumentACP::new(zanzibar.clone()));
        db.set_dac_policies(Arc::new(db::DacPolicies::local(zanzibar)));
        db.set_document_acp(provider.clone());
        let context = as_alice();
        let policy = db
            .add_dac_policy_as(
                &context,
                "name: Views\nresources:\n  - name: users\n    relations:\n      - name: reader\n        types: [actor]\n    permissions:\n      - name: read\n        expr: reader\n      - name: update\n        expr: reader\n      - name: delete\n        expr: reader\n",
            )
            .await
            .unwrap();
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(db.clone());
        let sdl = format!(
            r#"type UserView @branchable @policy(id: "{policy}", resource: "users") {{ name: String }}"#
        );
        for commit in [false, true] {
            let id = registry.begin_as(&context, false).await.unwrap();
            let request = context.clone().with_txn(Some(id.as_str().parse().unwrap()));
            let views = registry
                .add_view(&request, "Users { name }", &sdl, None, Default::default())
                .await
                .unwrap();
            let object = &views[0].collection_id;
            assert_eq!(provider.get_doc_owner(&policy, "users", object).await.unwrap(), None);
            if commit {
                registry.commit_as(&context, &id).await.unwrap();
            } else {
                registry.discard_as(&context, &id).await.unwrap();
            }
            assert_eq!(db.get_collection("UserView").unwrap().is_some(), commit);
            assert_eq!(
                provider.get_doc_owner(&policy, "users", object).await.unwrap(),
                commit.then(alice),
            );
        }
    })
    .unwrap();
}

async fn standalone_cleanup_is_owed(store: &storage::RegolithStore) -> bool {
    standalone_cleanup(store).await.is_some()
}

async fn standalone_cleanup(store: &storage::RegolithStore) -> Option<serde_json::Value> {
    let txn = store.new_txn(true).await.unwrap();
    let mut iter = txn
        .iterator(IterOptions::new().with_prefix(b"s/view-outcome/cleanup/".to_vec()))
        .await
        .unwrap();
    let owed = iter.next().await.unwrap();
    iter.close().await.unwrap();
    txn.discard();
    owed.map(|entry| serde_json::from_slice(&entry.value).unwrap())
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_replaced_or_older_journal_cannot_forget_a_released_view_attempt() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let original = RemoteAcp::new();
        let origin = acp::ViewJournalId::from_bytes([3; 16]);
        original.view_journal.set(origin).unwrap();
        let (attempt, handoff) = {
            let store = Arc::new(storage::RegolithStore::open(directory.path()).unwrap());
            let node = super::external_registration::node(
                store.clone(),
                super::external_registration::gate(&original, store.clone()),
                true,
            )
            .await;
            let sdl = format!(
                "{ONE_MATERIALIZED_VIEW}\n{}",
                ONE_MATERIALIZED_VIEW.replace("UserView", "OtherView")
            );
            let error = add_view(&node.registry, &sdl).await.unwrap_err();
            assert!(error.to_string().contains("bound answer lost"), "{error}");
            assert_eq!(original.registered_objects(), 2);

            let cleanup = standalone_cleanup(&store).await.unwrap();
            let attempts = cleanup["AwaitingEvidence"]["attempts"].as_array().unwrap();
            assert_eq!(attempts.len(), 1, "never-released singles must retire");
            let attempt = serde_json::from_value(attempts[0]["id"].clone()).unwrap();
            let handoff = original.view_handoffs.get(&attempt).unwrap();
            let txn = store.new_txn(true).await.unwrap();
            let mut owners = txn
                .iterator(IterOptions::new().with_prefix(b"s/view-outcome/owner/".to_vec()))
                .await
                .unwrap();
            assert!(
                owners.next().await.unwrap().is_none(),
                "terminal action keys must be released"
            );
            owners.close().await.unwrap();
            txn.discard();
            drop(node);
            store.close().await.unwrap();
            (attempt, handoff)
        };
        let store = Arc::new(storage::RegolithStore::open(directory.path()).unwrap());
        for journal in [acp::ViewJournalId::from_bytes([4; 16]), origin] {
            let missing = RemoteAcp::new();
            missing.view_journal.set(journal).unwrap();
            let node = super::external_registration::node(
                store.clone(),
                super::external_registration::gate(&missing, store.clone()),
                false,
            )
            .await;
            assert!(matches!(
                missing.view_registration_outcome(attempt).await.unwrap(),
                acp::ViewRegistrationLookup::Unbound
            ));
            node.db.resume_view_actions().await.unwrap();
            let cleanup = standalone_cleanup(&store).await.unwrap();
            assert_eq!(
                cleanup["AwaitingEvidence"]["attempts"][0]["id"],
                serde_json::to_value(attempt).unwrap()
            );
        }
        let node = super::external_registration::node(
            store.clone(),
            super::external_registration::gate(&original, store.clone()),
            false,
        )
        .await;
        node.db.resume_view_actions().await.unwrap();
        let cleanup = standalone_cleanup(&store).await.unwrap();
        let receipts = cleanup["AwaitingAuthority"]["receipts"].as_array().unwrap();
        assert_eq!(receipts.len(), 2);
        for receipt in receipts {
            assert_eq!(receipt[1], serde_json::to_value(handoff.receipt).unwrap());
        }
        assert!(!original.view_handoffs.contains_key(&attempt));
        assert_eq!(
            original.registered_objects(),
            2,
            "receipt recovery is not archive authority"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn a_legacy_view_attempt_survives_a_miss_but_accepts_its_exact_handoff() {
    workers::block_on(async {
        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let provider = RemoteAcp::new();
        let node = super::external_registration::node(
            store.clone(),
            super::external_registration::gate(&provider, store.clone()),
            false,
        )
        .await;
        let id = acp::AppAttemptId::from_bytes([5; 16]);
        let object = serde_json::json!({
            "policy_id": "remote-policy", "resource": "users", "object_id": "legacy-view"
        });
        let legacy = serde_json::json!({
            "AwaitingEvidence": {
                "creator": alice().to_string(),
                "candidates": [&object],
                "owned": [],
                "attempts": [{"id": id, "objects": [&object], "handoff": null}],
            }
        });
        let txn = node.db.new_txn(false).await.unwrap();
        let key = [b"/view-outcome/cleanup/".as_slice(), &1_u64.to_be_bytes()].concat();
        txn.systemstore()
            .unwrap()
            .set(&key, &serde_json::to_vec(&legacy).unwrap())
            .await
            .unwrap();
        txn.commit().await.unwrap();

        node.db.resume_view_actions().await.unwrap();
        let cleanup = standalone_cleanup(&store).await.unwrap();
        assert_eq!(
            cleanup["AwaitingEvidence"]["attempts"][0]["id"],
            serde_json::to_value(id).unwrap()
        );
        let receipt = acp::VeraRegistrationReceipt {
            deployment: 7,
            submission: [17; 32],
            revision: 19,
            execution_block: Some([23; 32]),
            sequence: 3,
        };
        provider.view_handoffs.insert(
            id,
            acp::ViewRegistrationHandoff {
                id,
                receipt,
                created: true,
            },
        );
        node.db.resume_view_actions().await.unwrap();
        let cleanup = standalone_cleanup(&store).await.unwrap();
        assert_eq!(
            cleanup["AwaitingAuthority"]["receipts"][0][1],
            serde_json::to_value(receipt).unwrap()
        );
        assert!(!provider.view_handoffs.contains_key(&id));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn a_deleted_worker_handoff_is_retired_from_its_durable_db_receipt_after_reopen() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let provider = RemoteAcp::new();
        let journal = acp::ViewJournalId::from_bytes([8; 16]);
        provider.view_journal.set(journal).unwrap();
        let id = acp::AppAttemptId::from_bytes([9; 16]);
        let receipt = acp::VeraRegistrationReceipt {
            deployment: 7, submission: [17; 32], revision: 19,
            execution_block: Some([23; 32]), sequence: 3,
        };
        let handoff = acp::ViewRegistrationHandoff { id, receipt, created: true };
        {
            let store = Arc::new(storage::RegolithStore::open(directory.path()).unwrap());
            let node = super::external_registration::node(
                store.clone(), super::external_registration::gate(&provider, store.clone()), false,
            ).await;
            let object = serde_json::json!({
                "policy_id": "remote-policy", "resource": "users", "object_id": "released-view"
            });
            let cleanup = serde_json::json!({
                "AwaitingEvidence": {
                    "creator": alice().to_string(),
                    "candidates": [&object],
                    "owned": [],
                    "attempts": [{"id": id, "objects": [&object], "handoff": null, "dispatch": {"Released": journal}}],
                }
            });
            let txn = node.db.new_txn(false).await.unwrap();
            let key = [b"/view-outcome/cleanup/".as_slice(), &1_u64.to_be_bytes()].concat();
            txn.systemstore().unwrap().set(&key, &serde_json::to_vec(&cleanup).unwrap()).await.unwrap();
            txn.commit().await.unwrap();
            provider.view_handoffs.insert(id, handoff);
            provider.lose_view_ack.store(true, Ordering::SeqCst);

            let error = node.db.resume_view_actions().await.unwrap_err();
            assert!(error.to_string().contains("handoff acknowledgment lost"), "{error}");
            assert!(!provider.view_handoffs.contains_key(&id));
            let cleanup = standalone_cleanup(&store).await.unwrap();
            assert_eq!(
                cleanup["AwaitingEvidence"]["attempts"][0]["handoff"],
                serde_json::to_value(handoff).unwrap()
            );
            drop(node);
            store.close().await.unwrap();
        }
        let store = Arc::new(storage::RegolithStore::open(directory.path()).unwrap());
        {
            let replacement = RemoteAcp::new();
            replacement.view_journal.set(acp::ViewJournalId::from_bytes([10; 16])).unwrap();
            let node = super::external_registration::node(
                store.clone(), super::external_registration::gate(&replacement, store.clone()), false,
            ).await;
            node.db.resume_view_actions().await.unwrap();
            assert_eq!(replacement.view_ack_calls.load(Ordering::SeqCst), 0);
            let cleanup = standalone_cleanup(&store).await.unwrap();
            assert_eq!(cleanup["AwaitingEvidence"]["attempts"][0]["id"], serde_json::to_value(id).unwrap());
            assert_eq!(
                cleanup["AwaitingEvidence"]["attempts"][0]["handoff"],
                serde_json::to_value(handoff).unwrap()
            );
        }
        let node = super::external_registration::node(
            store.clone(), super::external_registration::gate(&provider, store.clone()), false,
        ).await;
        node.db.resume_view_actions().await.unwrap();
        let cleanup = standalone_cleanup(&store).await.unwrap();
        assert_eq!(cleanup["AwaitingAuthority"]["receipts"][0][1], serde_json::to_value(receipt).unwrap());
        assert!(!provider.view_handoffs.contains_key(&id));
        assert_eq!(provider.view_ack_calls.load(Ordering::SeqCst), 2);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn a_live_view_keeps_unattributed_cleanup_owed_without_a_refresh_action() {
    workers::block_on(async {
        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        remote.lose_list_answer.store(true, Ordering::SeqCst);
        remote.omit_lost_view_receipt.store(true, Ordering::SeqCst);
        let node = super::external_registration::node(
            store.clone(),
            super::external_registration::gate(&remote, store.clone()),
            true,
        )
        .await;
        let sdl = format!(
            "{LIVE_VIEW}\n{}",
            LIVE_VIEW.replace("UserView", "OtherView")
        );

        let error = add_view(&node.registry, &sdl).await.unwrap_err();

        assert!(error.to_string().contains("answer was lost"), "{error}");
        assert!(standalone_cleanup_is_owed(&store).await);
        assert!(node.db.get_collection("UserView").unwrap().is_none());
        assert!(node.db.list_actions().await.unwrap().is_empty());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn explicit_view_abort_keeps_cleanup_owed_if_the_provider_cannot_undo_it() {
    workers::block_on(async {
        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let receipt = acp::VeraRegistrationReceipt {
            deployment: 7,
            submission: [19; 32],
            revision: 21,
            execution_block: Some([29; 32]),
            sequence: 3,
        };
        remote.single_view_receipt.set(receipt).unwrap();
        let node = super::external_registration::node(
            store.clone(),
            super::external_registration::gate(&remote, store.clone()),
            true,
        )
        .await;
        let context = as_alice();
        let txn = node.registry.begin_as(&context, false).await.unwrap();
        let request = context
            .clone()
            .with_txn(Some(txn.as_str().parse().unwrap()));
        node.registry
            .add_view(
                &request,
                "Users { name }",
                LIVE_VIEW,
                None,
                Default::default(),
            )
            .await
            .unwrap();
        assert!(standalone_cleanup_is_owed(&store).await);

        remote.down.store(true, Ordering::SeqCst);
        node.registry.discard_as(&context, &txn).await.unwrap();
        let cleanup = standalone_cleanup(&store).await.unwrap();
        assert_eq!(
            cleanup["AwaitingAuthority"]["receipts"][0][1],
            serde_json::to_value(receipt).unwrap(),
        );
        assert!(node.db.get_collection("UserView").unwrap().is_none());
        assert!(node.db.list_actions().await.unwrap().is_empty());
    })
    .unwrap();
}
