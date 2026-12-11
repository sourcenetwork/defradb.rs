//! An unreadable action record cannot turn uncertainty into a false failure.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use db::{CollectionSelector, DbTransactionRegistry, DB};
use defra_core::{ActionStatus, RequestContext};
use events::{Bus, ChannelBus, EventName};

use super::common::status_read_failure::StatusReadFailure;
use super::external_registration::RemoteAcp;
use super::external_view_cleanup::{
    add_view, materialized_view, LostCommitAnswer, ONE_MATERIALIZED_VIEW,
};

async fn add_view_outcome(lands: bool, fail_status_read: bool) {
    let inner = Arc::new(LostCommitAnswer::new(lands));
    let store = Arc::new(if fail_status_read {
        StatusReadFailure::new(inner.clone())
    } else {
        StatusReadFailure::without_read_failure(inner.clone())
    });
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
    remote.on_registration(Arc::new(move || {
        if !armed.swap(true, Ordering::SeqCst) {
            inner.arm();
        }
    }));
    let mut events = bus.subscribe(&[EventName::ActionExecution]);

    let error = add_view(&registry, ONE_MATERIALIZED_VIEW)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("answer was lost"), "{error}");
    assert_eq!(store.injected(), usize::from(fail_status_read));
    assert_eq!(db.get_collection("UserView").unwrap().is_some(), lands);
    assert_eq!(remote.registered_objects(), usize::from(lands));
    let mut statuses = Vec::new();
    while let Ok(event) = events.try_recv() {
        statuses.push(event.as_action_execution().unwrap().status);
    }
    assert_eq!(statuses, expected_statuses(lands));
    let actions = db.list_actions().await.unwrap();
    if lands {
        assert!(
            actions.is_empty(),
            "a landed AddView was failed: {actions:?}"
        );
    } else {
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].status, ActionStatus::ERRORED, "{actions:?}");
    }
}

async fn refresh_outcome(lands: bool, fail_status_read: bool) {
    let inner = Arc::new(LostCommitAnswer::new(lands));
    let store = Arc::new(if fail_status_read {
        StatusReadFailure::new(inner.clone())
    } else {
        StatusReadFailure::without_read_failure(inner.clone())
    });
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
    let error = db
        .refresh_views(CollectionSelector::all())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("answer was lost"), "{error}");
    assert_eq!(store.injected(), usize::from(fail_status_read));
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
    workers::block_on(add_view_outcome(true, true)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_unlanded_add_view_settles_when_its_action_read_fails() {
    workers::block_on(add_view_outcome(false, true)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_refresh_is_not_failed_when_its_action_read_fails() {
    workers::block_on(refresh_outcome(true, true)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_unlanded_refresh_settles_when_its_action_read_fails() {
    workers::block_on(refresh_outcome(false, true)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_add_view_reports_completion_without_commit_callbacks() {
    workers::block_on(add_view_outcome(true, false)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_refresh_reports_completion_without_commit_callbacks() {
    workers::block_on(refresh_outcome(true, false)).unwrap();
}
