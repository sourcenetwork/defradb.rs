//! Request ownership survives invalidation of an external provider answer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use db::{DbTransactionRegistry, DB};
use defra_core::RequestContext;
use storage::corekv::Key;
use storage::keys::systemstore::ViewAcpRegistrationKey;

use super::external_registration::{alice, RemoteAcp};
use super::external_view_cleanup::{add_view, view_ids, LostCommitAnswer, LIVE_VIEW};

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn an_owned_registration_survives_a_cleanup_wait_until_failure() {
    workers::block_on(async {
        let id = view_ids(LIVE_VIEW).await.remove(0);
        let store = Arc::new(LostCommitAnswer::new(false));
        let remote = RemoteAcp::new();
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
        let registry = DbTransactionRegistry::new(db.clone());
        let txn = db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        systemstore
            .set(&ViewAcpRegistrationKey::new(&id).bytes(), b"cleaning:7")
            .await
            .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();

        let injected = Arc::new(AtomicBool::new(false));
        let triggered = injected.clone();
        let provider = Arc::downgrade(&remote);
        let fault = store.clone();
        let object_id = id.clone();
        remote.on_owner_lookup(Arc::new(move || {
            let provider = provider.upgrade().unwrap();
            if provider.owner(&object_id) == Some(alice())
                && !triggered.swap(true, Ordering::SeqCst)
            {
                fault.arm();
            }
        }));

        let error = add_view(&registry, LIVE_VIEW).await.unwrap_err();
        assert!(
            injected.load(Ordering::SeqCst),
            "the post-wait recheck never ran"
        );
        assert!(error.to_string().contains("answer was lost"), "{error}");
        assert!(db.get_collection("UserView").unwrap().is_none());
        assert_eq!(
            remote.owner(&id),
            None,
            "the failed request forgot its registration"
        );
        assert_eq!(remote.registered_objects(), 0);
        assert!(db.list_actions().await.unwrap().is_empty());
    })
    .unwrap();
}
