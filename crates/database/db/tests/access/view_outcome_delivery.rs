//! Recovery advances past leased batches and does not resend live events.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use db::{Action, ActionStatus, CollectionSelector, DB};
use defra_core::RequestContext;
use events::{Bus, ChannelBus, DocumentChangeSubscription, EventName, Message, Subscription};
use serde_json::json;
use storage::RegolithStore;

use super::external_view_cleanup::{materialized_view, LostCommitAnswer};

#[test]
fn only_view_checkpoint_puts_preserve_the_armed_fault() {
    for key in [
        b"s/view-outcome/batch/1".as_slice(),
        b"s/view-outcome/cleanup/1",
    ] {
        assert!(LostCommitAnswer::is_checkpoint_write(key, Some(b"{}")));
        assert!(!LostCommitAnswer::is_checkpoint_write(key, None));
    }
    assert!(!LostCommitAnswer::is_checkpoint_write(
        b"s/view-outcome/owner/view-1",
        Some(b"1")
    ));
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn embedded_recovery_reaches_a_batch_behind_four_active_leases() {
    workers::block_on(async {
        let db = Arc::new(
            DB::open_from_arc(Arc::new(RegolithStore::in_memory().unwrap()))
                .await
                .unwrap(),
        );
        // The first turn after an open settles every batch an earlier process
        // left, however many. These batches come after it, so they are paged.
        db.resume_view_actions().await.unwrap();
        let mut leases = Vec::new();
        let txn = db.new_txn(false).await.unwrap();
        for id in 1..=5 {
            db.ensure_persisted_collection_short_id(
                &txn.systemstore().unwrap(),
                &format!("view-{id}"),
            )
            .await
            .unwrap();
        }
        txn.commit().await.unwrap();
        for id in 1..=5 {
            let lease = db
                .register_action(&format!("view-{id}"), Action::REFRESH_DATASTORE)
                .await
                .unwrap();
            if id < 5 {
                leases.push(lease);
            }
        }
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        for id in 1u64..=5 {
            let collection = format!("view-{id}");
            let key = [b"/view-outcome/batch/".as_slice(), &id.to_be_bytes()].concat();
            let batch = json!({"ids": [collection], "phase": "NoAttempt", "cleanup": "None"});
            system
                .set(&key, &serde_json::to_vec(&batch).unwrap())
                .await
                .unwrap();
            let owner = format!("/view-outcome/owner/{collection}");
            system
                .set(owner.as_bytes(), &id.to_be_bytes())
                .await
                .unwrap();
        }
        drop(system);
        txn.commit().await.unwrap();

        db.resume_view_actions().await.unwrap();
        assert!(db
            .list_actions()
            .await
            .unwrap()
            .iter()
            .all(|entry| entry.status == ActionStatus::IN_PROGRESS));
        db.resume_view_actions().await.unwrap();
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 5);
        assert!(actions
            .iter()
            .any(|entry| entry.collection_id == "view-5" && entry.status == ActionStatus::ERRORED));
        assert_eq!(
            actions
                .iter()
                .filter(|entry| entry.status == ActionStatus::IN_PROGRESS)
                .count(),
            leases.len()
        );
    })
    .unwrap();
}

struct FailAcknowledgment {
    bus: ChannelBus,
    store: Arc<LostCommitAnswer>,
    injected: AtomicBool,
}

impl Bus for FailAcknowledgment {
    fn publish(&self, message: Message) {
        if message
            .as_action_execution()
            .is_some_and(|event| event.status == ActionStatus::COMPLETED)
            && !self.injected.swap(true, Ordering::SeqCst)
        {
            self.store.arm();
        }
        self.bus.publish(message);
    }

    fn subscribe(&self, events: &[EventName]) -> Subscription {
        self.bus.subscribe(events)
    }

    fn subscribe_closing_on_overflow(&self, events: &[EventName]) -> Subscription {
        self.bus.subscribe_closing_on_overflow(events)
    }

    fn subscribe_document_changes(&self) -> DocumentChangeSubscription {
        self.bus.subscribe_document_changes()
    }

    fn subscribe_collection_changes(&self, ids: Vec<String>) -> DocumentChangeSubscription {
        self.bus.subscribe_collection_changes(ids)
    }

    fn unsubscribe(&self, id: u64) {
        self.bus.unsubscribe(id);
    }

    fn close(&self) {
        self.bus.close();
    }

    fn is_closed(&self) -> bool {
        self.bus.is_closed()
    }
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn an_acknowledgment_failure_does_not_publish_a_second_completion() {
    workers::block_on(check_lost_acknowledgment(false)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_landed_acknowledgment_with_a_lost_reply_does_not_repeat_completion() {
    workers::block_on(check_lost_acknowledgment(true)).unwrap();
}

async fn check_lost_acknowledgment(lands: bool) {
    let store = Arc::new(LostCommitAnswer::new(lands));
    let mut db = DB::open_from_arc(store.clone()).await.unwrap();
    let bus = Arc::new(FailAcknowledgment {
        bus: ChannelBus::new(),
        store,
        injected: AtomicBool::new(false),
    });
    db.set_event_bus(bus.clone());
    let db = Arc::new(db);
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
    assert!(
        !bus.injected.load(Ordering::SeqCst) && !bus.store.is_armed(),
        "view setup must not trigger the refresh acknowledgment fault"
    );
    let mut events = bus.subscribe(&[EventName::ActionExecution]);

    db.refresh_views(CollectionSelector::all()).await.unwrap();
    assert!(bus.injected.load(Ordering::SeqCst));
    assert!(
        !bus.store.is_armed(),
        "the acknowledgment did not consume the fault"
    );
    let id = db
        .get_collection("UserView")
        .unwrap()
        .unwrap()
        .schema()
        .collection_id
        .clone();
    let txn = db.new_txn(true).await.unwrap();
    let owner = txn
        .systemstore()
        .unwrap()
        .get(format!("/view-outcome/owner/{id}").as_bytes())
        .await
        .unwrap();
    txn.discard().unwrap();
    assert_eq!(owner.is_none(), lands);
    db.resume_view_actions().await.unwrap();
    assert!(db.list_actions().await.unwrap().is_empty());

    let mut statuses = Vec::new();
    while let Ok(event) = events.try_recv() {
        statuses.push(event.as_action_execution().unwrap().status);
    }
    assert_eq!(
        statuses,
        [ActionStatus::IN_PROGRESS, ActionStatus::COMPLETED]
    );
    db.refresh_views(CollectionSelector::all()).await.unwrap();
    let mut statuses = Vec::new();
    while let Ok(event) = events.try_recv() {
        statuses.push(event.as_action_execution().unwrap().status);
    }
    assert_eq!(
        statuses,
        [ActionStatus::IN_PROGRESS, ActionStatus::COMPLETED]
    );
}
