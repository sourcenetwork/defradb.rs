//! A read decides document ACP by the policy that governs its collection at
//! the read's own snapshot.
//!
//! A request may name a collection version, and a `@policy` binding made
//! after that version was created leaves its record policy-less. Resolving
//! the governing policy through the active version is not enough on its own:
//! it must be the active version the read's transaction sees, or a read whose
//! snapshot predates a binding decides by a policy that had not been written
//! yet (house rules, "Read-only queries decide ACP at the same snapshot as
//! their rows").

use std::sync::Arc;

use query::fetcher::CollectionProvider;
use storage::RegolithStore;

use super::TxnCollectionProvider;
use crate::database::DB;
use crate::txn::{reclaim, LentTxn};

const SDL: &str = r#"type Users @governed(root: "pinned-users-root") { name: String }"#;

fn acting() -> defra_core::RequestContext {
    defra_core::RequestContext::default().with_identity(Some(
        "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK".to_owned(),
    ))
}

/// A `Users` that starts policy-less, with a document access provider able to
/// join a binding's transaction.
async fn db() -> (
    Arc<DB<RegolithStore>>,
    Arc<acp::PersistentZanzibarStore<RegolithStore>>,
) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    let acp_store = Arc::new(acp::PersistentZanzibarStore::from_store(store));
    db.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(acp_store.clone())));
    db.add_collection(&acting(), SDL).await.unwrap();
    assert!(
        db.query_schema("Users").unwrap().policy.is_none(),
        "the collection starts policy-less"
    );
    (db, acp_store)
}

/// A read whose snapshot predates the binding answers no policy; a read
/// opened after it answers the policy the binding wrote.
#[test]
fn a_snapshot_before_the_binding_does_not_decide_by_it() {
    workers::block_on(async {
        let (db, _acp) = db().await;
        let old = db.query_schema("Users").unwrap();

        // Opened before the binding commits: its snapshot never sees it.
        let before: LentTxn<RegolithStore> = Arc::new(db.new_txn(true).await.unwrap());
        let before_provider = TxnCollectionProvider::new(db.clone(), &before);

        db.patch_collection(
            &acting(),
            r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
            None,
        )
        .await
        .unwrap();

        let bound = db.query_schema("Users").unwrap();
        assert!(
            bound.policy.is_some(),
            "the binding put a policy on the new active version"
        );
        assert_ne!(bound.version_id, old.version_id);

        let pinned = before_provider
            .get_collection_by_version_id(&old.version_id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            before_provider
                .effective_policy_for_version(&pinned)
                .await
                .unwrap()
                .is_none(),
            "the older snapshot must not decide by a policy it never saw"
        );

        // A transaction opened after the binding does decide by it.
        let after: LentTxn<RegolithStore> = Arc::new(db.new_txn(true).await.unwrap());
        let after_provider = TxnCollectionProvider::new(db.clone(), &after);
        let pinned = after_provider
            .get_collection_by_version_id(&old.version_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            after_provider
                .effective_policy_for_version(&pinned)
                .await
                .unwrap(),
            bound.policy.clone(),
            "a read after the binding decides by the policy it wrote"
        );

        drop(before_provider);
        reclaim(before).unwrap().discard().unwrap();
        drop(after_provider);
        reclaim(after).unwrap().discard().unwrap();
    })
    .unwrap();
}
