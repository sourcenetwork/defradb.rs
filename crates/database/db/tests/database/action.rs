use db::database::action::*;
use db::error::Error;
use defra_core::Action;
use defra_core::ActionStatus;
use events::Bus;
use events::ChannelBus;
use events::EventName;
use storage::corekv::Store;
use storage::RegolithStore;

#[test]
fn status_decoder_rejects_trailing_bytes() {
    assert_eq!(
        decode_status(&encode_status(ActionStatus::IN_PROGRESS)),
        Some(ActionStatus::IN_PROGRESS)
    );
    assert_eq!(decode_status(&[1, 0xff]), None);
}

#[test]
fn action_lifecycle_retains_only_incomplete_executions() {
    workers::block_on(async {
        let bus: std::sync::Arc<dyn Bus> = std::sync::Arc::new(ChannelBus::new());
        let mut db = db::DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        db.set_event_bus(std::sync::Arc::clone(&bus));
        let mut events = bus.subscribe(&[EventName::ActionExecution]);

        let lease = db
            .register_action("collection", Action::TRUNCATE)
            .await
            .unwrap();
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].status, ActionStatus::IN_PROGRESS);
        assert_eq!(
            events
                .try_recv()
                .unwrap()
                .as_action_execution()
                .unwrap()
                .status,
            ActionStatus::IN_PROGRESS
        );

        assert!(matches!(
            db.register_action("collection", Action::TRUNCATE).await,
            Err(Error::ActionInProgress { .. })
        ));
        assert!(events.try_recv().is_err());

        db.fail_action(lease, "failed").await.unwrap();
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions[0].status, ActionStatus::ERRORED);
        assert_eq!(actions[0].reason, "failed");
        let event = events.try_recv().unwrap();
        let execution = event.as_action_execution().unwrap();
        assert_eq!(execution.status, ActionStatus::ERRORED);
        assert_eq!(execution.reason, "failed");

        let lease = db
            .register_action("collection", Action::TRUNCATE)
            .await
            .unwrap();
        assert!(db.list_actions().await.unwrap()[0].reason.is_empty());
        assert_eq!(
            events
                .try_recv()
                .unwrap()
                .as_action_execution()
                .unwrap()
                .status,
            ActionStatus::IN_PROGRESS
        );

        db.complete_action(lease).await.unwrap();
        assert!(db.list_actions().await.unwrap().is_empty());
        assert_eq!(
            events
                .try_recv()
                .unwrap()
                .as_action_execution()
                .unwrap()
                .status,
            ActionStatus::COMPLETED
        );
    })
    .unwrap()
}

#[test]
fn abandoned_execution_can_overwrite_stale_persisted_status() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = db::DB::new(store.clone()).unwrap();

        let abandoned = db
            .register_action("collection", Action::TRUNCATE)
            .await
            .unwrap();
        drop(abandoned);

        let retry = db
            .register_action("collection", Action::TRUNCATE)
            .await
            .expect("dropping a lease must release its process-local claim");
        drop(retry);
        drop(db);

        let reopened = db::DB::new(store).unwrap();
        let recovered = reopened
            .register_action("collection", Action::TRUNCATE)
            .await
            .expect("a persisted in-progress status from an earlier process is not a lock");
        reopened.complete_action(recovered).await.unwrap();
    })
    .unwrap()
}

#[test]
fn finalization_failure_releases_process_local_claim() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = db::DB::new(store.clone()).unwrap();
        let lease = db
            .register_action("collection", Action::TRUNCATE)
            .await
            .unwrap();

        store.close().await.unwrap();
        assert!(db.complete_action(lease).await.is_err());
        assert!(db.has_no_active_actions());
    })
    .unwrap()
}

#[test]
fn a_public_refresh_registration_waits_for_an_owned_recovery_batch() {
    workers::block_on(async {
        let db = db::DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        {
            let system = txn.systemstore().unwrap();
            db.ensure_persisted_collection_short_id(&system, "view-1")
                .await
                .unwrap();
            system
                .set(b"/view-outcome/owner/view-1", &5u64.to_be_bytes())
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        let Err(error) = db
            .register_action("view-1", Action::REFRESH_DATASTORE)
            .await
        else {
            panic!("a public refresh registration must wait for the owned recovery batch");
        };
        assert!(matches!(error, Error::ActionInProgress { .. }), "{error:?}");
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
        let txn = db.new_txn(true).await.unwrap();
        assert!(txn
            .systemstore()
            .unwrap()
            .get(b"/view-outcome/owner/view-1")
            .await
            .unwrap()
            .is_some());
        txn.discard().unwrap();
    })
    .unwrap();
}

#[test]
fn registering_a_refresh_of_an_unknown_collection_keeps_refusing_a_missing_root() {
    workers::block_on(async {
        let db = db::DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let Err(error) = db
            .register_action("unknown-collection", Action::REFRESH_DATASTORE)
            .await
        else {
            panic!("a public refresh registration must refuse a collection with no persisted root");
        };
        assert!(
            error
                .to_string()
                .contains("missing persisted collection root_id"),
            "{error}"
        );
        assert!(db.list_actions().await.unwrap().is_empty());
        assert!(db.has_no_active_actions());
    })
    .unwrap();
}
