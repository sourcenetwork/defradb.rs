//! A cleanup whose tombstone commit fails releases its claim with its durable
//! `cleaning:` marker still live; the AddView waiting on that claim settles the
//! marker itself and its autocommit retry goes through.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acp::DocumentACP;
use db::{DbTransactionRegistry, DB};
use defra_core::RequestContext;
use regolith::sync::Event;
use storage::corekv::Key;
use storage::keys::systemstore::ViewAcpRegistrationKey;

use super::external_registration::{alice, RemoteAcp};
use super::external_view_cleanup::{add_view, LostCommitAnswer, LIVE_VIEW};

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.twin")]
fn a_waiter_settles_the_marker_a_failed_cleanup_left_and_retries() {
    run_waiter(false);
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.storage_failure")]
fn an_unwritable_cleanup_tombstone_returns_its_error_without_spinning() {
    run_waiter(true);
}

fn run_waiter(permanent_failure: bool) {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer::new(false));
        let remote = RemoteAcp::new();
        let acp: Arc<dyn DocumentACP> =
            Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store.clone()));
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(acp);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let arm = Arc::clone(&store);
        let first_registration = Arc::new(AtomicBool::new(true));
        remote.on_registration(Arc::new(move || {
            if first_registration.swap(false, Ordering::SeqCst) {
                arm.arm();
            }
        }));

        // Release cleanup after the twin parks, without requiring provider
        // work that a live cleanup claim must prevent.
        let cleanup_started = Arc::new(Event::new());
        let started = Arc::clone(&cleanup_started);
        let twin_parked = Arc::new(Event::new());
        let parked = Arc::clone(&twin_parked);
        let failing = Arc::clone(&store);
        remote.on_unregistration(Arc::new(move || {
            failing.fail_next_cleaned_marker();
            if permanent_failure {
                failing.cleaned_marker().fail_all();
            }
            started.set();
            let parked = Arc::clone(&parked);
            Box::pin(async move { parked.wait().await })
        }));
        let twin = DbTransactionRegistry::new(Arc::clone(&db));
        let twin_add_view = async {
            cleanup_started.wait().await;
            let mut attempt = Box::pin(add_view(&twin, LIVE_VIEW));
            assert!(futures::poll!(attempt.as_mut()).is_pending());
            twin_parked.set();
            attempt.await
        };

        let (first, twin_result) =
            futures::future::join(add_view(&registry, LIVE_VIEW), twin_add_view).await;

        let error = first.unwrap_err();
        assert!(error.to_string().contains("answer was lost"), "{error}");
        if permanent_failure {
            let error = twin_result.expect_err("an unwritable tombstone must fail AddView");
            assert!(
                error
                    .to_string()
                    .contains("view cleanup tombstone write failed"),
                "{error}"
            );
            assert_eq!(store.cleaned_marker_failures(), 2);
            assert_eq!(store.cleaned_marker().writes(), 0);
            return;
        }
        twin_result.expect("the waiting AddView's autocommit retry failed");
        assert_eq!(
            store.cleaned_marker_failures(),
            1,
            "the cleanup's tombstone commit never failed"
        );
        assert_eq!(
            store.cleaned_marker().writes(),
            1,
            "the waiter never settled the stale cleanup marker"
        );
        assert_eq!(
            remote.registrations.load(Ordering::SeqCst),
            2,
            "cleanup and its twin must each register exactly once"
        );
        let view = db
            .get_collection("UserView")
            .unwrap()
            .expect("the waiter's view");
        let id = view.schema().collection_id.clone();
        assert_eq!(remote.owner(&id), Some(alice()));
        let txn = db.new_txn(true).await.unwrap();
        let marker = txn
            .systemstore()
            .unwrap()
            .get(&ViewAcpRegistrationKey::new(&id).bytes())
            .await
            .unwrap();
        assert!(
            !marker
                .as_deref()
                .unwrap_or_default()
                .starts_with(b"cleaning:"),
            "a cleaning marker stayed live: {marker:?}"
        );
    })
    .unwrap();
}
