//! Request ownership survives invalidation of an external provider answer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acp::DocumentACP;
use db::{DbTransactionRegistry, DB};
use defra_core::RequestContext;
use storage::corekv::Key;
use storage::keys::systemstore::ViewAcpRegistrationKey;
use storage::RegolithStore;

use super::external_registration::{alice, gate, node, RemoteAcp};
use super::external_view_cleanup::{add_view, view_ids, LostCommitAnswer, LIVE_VIEW};

async fn write_claim(db: &DB, id: &str, value: &[u8]) {
    let txn = db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    systemstore
        .set(&ViewAcpRegistrationKey::new(id).bytes(), value)
        .await
        .unwrap();
    drop(systemstore);
    txn.commit().await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.twin")]
fn a_provider_answer_from_before_cleanup_is_checked_again_before_commit() {
    workers::block_on(async {
        let id = view_ids(LIVE_VIEW).await.remove(0);
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let node = node(store.clone(), gate(&remote, store), true).await;
        remote
            .register_doc_object(&alice(), "remote-policy", "users", &id, &[])
            .await
            .unwrap();

        let cleaned = Arc::new(AtomicBool::new(false));
        let once = cleaned.clone();
        let provider = Arc::downgrade(&remote);
        let database = Arc::downgrade(&node.db);
        let object_id = id.clone();
        remote.on_owner_lookup(Arc::new(move || {
            if once.swap(true, Ordering::SeqCst) {
                return;
            }
            let provider = provider.upgrade().unwrap();
            let database = database.upgrade().unwrap();
            let object_id = object_id.clone();
            std::thread::spawn(move || {
                workers::block_on(async move {
                    assert!(database.get_collection("UserView").unwrap().is_none());
                    write_claim(&database, &object_id, b"cleaning:17").await;
                    provider
                        .unregister_doc_object("remote-policy", "users", &object_id)
                        .await
                        .unwrap();
                    write_claim(&database, &object_id, b"cleaned:17").await;
                })
            })
            .join()
            .unwrap()
            .unwrap();
        }));

        add_view(&node.registry, LIVE_VIEW).await.unwrap();
        assert!(
            cleaned.load(Ordering::SeqCst),
            "cleanup never ran between lookup and reply"
        );
        assert!(node.db.get_collection("UserView").unwrap().is_some());
        assert_eq!(
            remote.owner(&id),
            Some(alice()),
            "the committed view used a stale provider answer"
        );
        assert_eq!(
            remote.registrations.load(Ordering::SeqCst),
            2,
            "the removed object was not registered again"
        );
    })
    .unwrap();
}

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
        let injected = Arc::new(AtomicBool::new(false));
        let triggered = injected.clone();
        let database = Arc::downgrade(&db);
        let fault = store.clone();
        let object_id = id.clone();
        remote.on_registration(Arc::new(move || {
            if !triggered.swap(true, Ordering::SeqCst) {
                let database = database.upgrade().unwrap();
                let object_id = object_id.clone();
                std::thread::spawn(move || {
                    workers::block_on(write_claim(&database, &object_id, b"cleaning:7")).unwrap();
                })
                .join()
                .unwrap();
                fault.fail_next_cleaned_marker();
            }
        }));

        let error = add_view(&registry, LIVE_VIEW).await.unwrap_err();
        assert!(
            injected.load(Ordering::SeqCst),
            "the request never owned its registration before cleanup started"
        );
        assert!(
            error
                .to_string()
                .contains("view cleanup tombstone write failed"),
            "{error}"
        );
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
