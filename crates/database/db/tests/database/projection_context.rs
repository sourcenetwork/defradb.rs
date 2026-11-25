use std::sync::Arc;

use datastore::BasicTxn;
use db::document_projection::{
    has_document_projector, project_document, project_host_source_change,
};
use storage::namespace::Namespace;
use storage::RegolithStore;

#[test]
fn absent_context_keeps_bare_transactions_admissible() {
    edge::testing::edge()
        .block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let txn = BasicTxn::new(&store, 0, false).await.unwrap();
            {
                let view = txn.datastore();
                assert!(view.owner_context().is_none());
                assert!(!has_document_projector(&view));
                project_document(&view, "Document", "id").await.unwrap();
                project_host_source_change(&view).await.unwrap();
            }
            txn.discard().unwrap();
        })
        .unwrap();
}

#[test]
fn every_view_retains_and_refuses_the_same_foreign_context() {
    edge::testing::edge()
        .block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let mut txn = BasicTxn::new(&store, 0, false).await.unwrap();
            let owner = Arc::new(17_u32);
            txn.set_owner_context(owner.clone());
            {
                let view = txn.datastore();
                let weak = view.downgrade();
                let views = [
                    view.clone(),
                    view.sibling(Namespace::Systemstore),
                    weak.upgrade().unwrap(),
                    view,
                ];
                for view in views {
                    let context = view.owner_context().unwrap();
                    let value = (context as &dyn std::any::Any)
                        .downcast_ref::<u32>()
                        .unwrap();
                    assert!(std::ptr::eq(owner.as_ref(), value));
                    assert!(has_document_projector(&view));
                    assert!(matches!(
                        project_document(&view, "Document", "id").await,
                        Err(db::Error::ForeignProjectionOwner)
                    ));
                    assert!(matches!(
                        project_host_source_change(&view).await,
                        Err(db::Error::ForeignProjectionOwner)
                    ));
                }
            }
            txn.discard().unwrap();
        })
        .unwrap();
}

#[test]
fn owner_context_cannot_change_while_a_view_borrows_it() {
    edge::testing::edge()
        .block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let mut txn = BasicTxn::new(&store, 0, false).await.unwrap();
            txn.set_owner_context(Arc::new(1_u32));
            let view = txn.datastore();
            let replaced = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                txn.set_owner_context(Arc::new(2_u32));
            }));
            assert!(replaced.is_err());
            let context = view.owner_context().unwrap();
            assert_eq!(
                (context as &dyn std::any::Any).downcast_ref::<u32>(),
                Some(&1)
            );
            drop(view);
            txn.discard().unwrap();
        })
        .unwrap();
}
