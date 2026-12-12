//! Early storage failures still settle the action they already published.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use db::{CollectionSelector, DbTransactionRegistry, DB};
use defra_core::{ActionStatus, RequestContext};
use storage::corekv::{IterOptions, Store};

use super::external_registration::RemoteAcp;
use super::external_view_cleanup::{
    add_view, materialized_view, LostCommitAnswer, ONE_MATERIALIZED_VIEW,
};

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_failed_initial_refresh_checkpoint_settles_the_action() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new(true));
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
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
        // The first write registers the action; the second checkpoints its attempt.
        store.fail_checkpoint_after(2);
        let error = db
            .refresh_views(CollectionSelector::all())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("view checkpoint write failed"),
            "{error}"
        );
        assert_eq!(store.checkpoint_failures(), 1);
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].status, ActionStatus::ERRORED, "{actions:?}");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.indeterminate")]
fn a_failed_registration_plan_cancellation_settles_the_action() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new(true));
        let remote = RemoteAcp::new();
        remote
            .view_journal
            .set(acp::ViewJournalId::from_bytes([8; 16]))
            .unwrap();
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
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
        let fail_store = Arc::downgrade(&store);
        remote.on_registration(Arc::new(move || {
            fail_store.upgrade().unwrap().fail_next_transaction();
        }));
        let registry = DbTransactionRegistry::new(db.clone());
        let error = add_view(&registry, ONE_MATERIALIZED_VIEW)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("view registration cancellation failed"),
            "{error}"
        );
        let actions = db.list_actions().await.unwrap();
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].status, ActionStatus::ERRORED, "{actions:?}");
        assert!(db.get_collection("UserView").unwrap().is_none());
        let txn = store.new_txn(true).await.unwrap();
        let mut parked = txn
            .iterator(IterOptions::new().with_prefix(b"s/view-outcome/cleanup/".to_vec()))
            .await
            .unwrap();
        let entry = parked
            .next()
            .await
            .unwrap()
            .expect("released registration stays owed");
        let cleanup: serde_json::Value = serde_json::from_slice(&entry.value).unwrap();
        assert_eq!(
            cleanup["AwaitingEvidence"]["attempts"][0]["dispatch"],
            serde_json::json!({"Released": acp::ViewJournalId::from_bytes([8; 16])}),
            "{cleanup}",
        );
        parked.close().await.unwrap();
        txn.discard();
        assert_eq!(remote.view_ack_calls.load(Ordering::SeqCst), 0);
        db.resume_view_actions().await.unwrap();
        assert_eq!(remote.view_ack_calls.load(Ordering::SeqCst), 1);
    })
    .unwrap();
}
