//! A caller-owned snapshot cannot be refreshed by waiting for ACP cleanup.

use std::sync::Arc;

use query::txn::TransactionRegistry;
use storage::corekv::Key;
use storage::keys::systemstore::ViewAcpRegistrationKey;
use storage::RegolithStore;

use super::external_registration::{gate, node, RemoteAcp};
use super::external_view_cleanup::{as_alice, view_ids, LIVE_VIEW};

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.explicit_snapshot")]
fn an_explicit_add_view_returns_when_its_snapshot_holds_a_cleanup_claim() {
    workers::block_on(async {
        let ids = view_ids(LIVE_VIEW).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let node = node(store.clone(), gate(&remote, store), true).await;
        let txn = node.db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        systemstore
            .set(&ViewAcpRegistrationKey::new(&ids[0]).bytes(), b"cleaning:7")
            .await
            .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();

        let context = as_alice();
        let handle = node.registry.begin_as(&context, false).await.unwrap();
        let request = context
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        let result = workers::timeout(
            std::time::Duration::from_secs(5),
            node.registry.add_view(
                &request,
                "Users { name }",
                LIVE_VIEW,
                None,
                Default::default(),
            ),
        )
        .await
        .expect("AddView kept retrying the same explicit snapshot");
        let error = result.unwrap_err();
        assert!(
            matches!(&error, db::Error::View(source)
                if matches!(source.as_ref(), db::ViewError::Create(db::Error::ViewCollectionAcpCleanup(_)))),
            "{error}"
        );
        assert!(
            error.to_string().contains("retry the transaction"),
            "{error}"
        );
        assert_eq!(remote.registered_objects(), 0);
        assert_eq!(
            remote.registrations.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a doomed explicit statement must not register with the provider"
        );
        assert!(node.db.get_collection("UserView").unwrap().is_none());
        node.registry.commit_as(&context, &handle).await.unwrap();
        assert!(node.db.get_collection("UserView").unwrap().is_none());
        assert!(node.db.list_actions().await.unwrap().is_empty());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn discarding_an_explicit_add_view_undoes_its_registration() {
    workers::block_on(explicit_outcome(false)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.partial")]
fn committing_an_explicit_add_view_keeps_its_registration() {
    workers::block_on(explicit_outcome(true)).unwrap();
}

async fn explicit_outcome(commit: bool) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let remote = RemoteAcp::new();
    let node = node(store.clone(), gate(&remote, store), true).await;
    let context = as_alice();
    let handle = node.registry.begin_as(&context, false).await.unwrap();
    let request = context
        .clone()
        .with_txn(Some(handle.as_str().parse().unwrap()));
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
    assert_eq!(remote.registered_objects(), 1);
    if commit {
        node.registry.commit_as(&context, &handle).await.unwrap();
    } else {
        node.registry.discard_as(&context, &handle).await.unwrap();
    }
    let retained = commit;
    workers::timeout(std::time::Duration::from_secs(2), async {
        while remote.registered_objects() != usize::from(retained) {
            workers::delay(std::time::Duration::from_millis(10))
                .unwrap()
                .await
                .unwrap();
        }
    })
    .await
    .expect("transaction cleanup left the wrong external ACP registration");
    assert_eq!(
        node.db.get_collection("UserView").unwrap().is_some(),
        retained
    );
}
