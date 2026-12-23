//! The subject-first index the admin revoke scans: only a collection's
//! `owner` tuple on the node's policy carries an entry, and deleting a policy
//! takes every entry under it with it.

use std::sync::Arc;

use acp::nac::NODE_POLICY_ID;
use acp::zanzibar::store::TransactionZanzibarStore;
use acp::{Relationship, Subject, ZanzibarStore};
use datastore::BasicTxn;
use identity::Did;
use storage::corekv::IterOptions;
use storage::RegolithStore;
use zanzibar::error::Error;

fn did() -> Did {
    Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap()
}

fn owner(collection: &str) -> Relationship {
    Relationship::new("collection", collection, "owner", Subject::Entity(did()))
}

fn reader(collection: &str) -> Relationship {
    Relationship::new("collection", collection, "reader", Subject::Entity(did()))
}

/// Every key the Acpstore holds under `prefix`, read in `txn`.
async fn keys(txn: &BasicTxn, prefix: &str) -> Vec<String> {
    let acpstore = txn.acpstore();
    let mut iter = acpstore
        .iterator(IterOptions::new().with_prefix(prefix.as_bytes().to_vec()))
        .await
        .unwrap();
    let mut found = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        found.push(String::from_utf8_lossy(&pair.key).into_owned());
    }
    found
}

#[test]
fn only_a_collection_owner_tuple_carries_a_subject_index_entry() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let txn = BasicTxn::new(store.as_ref(), 1, false).await.unwrap();
        let zanzibar = TransactionZanzibarStore::new(txn.acpstore());

        zanzibar
            .store_relationship(NODE_POLICY_ID, &owner("col-1"))
            .await
            .unwrap();
        zanzibar
            .store_relationship(NODE_POLICY_ID, &reader("col-1"))
            .await
            .unwrap();
        // A DAC document relationship in another policy, which the owner scan
        // never reads.
        let document = Relationship::new("document", "doc-1", "owner", Subject::Entity(did()));
        zanzibar
            .store_relationship("a-document-policy", &document)
            .await
            .unwrap();

        let indexed = keys(&txn, &format!("/zanzibar/{NODE_POLICY_ID}/subject-index/")).await;
        assert_eq!(indexed.len(), 1, "{indexed:?}");
        assert!(
            indexed[0].contains("/collection/owner/") && indexed[0].ends_with("/col-1"),
            "{indexed:?}"
        );
        assert!(
            keys(&txn, "/zanzibar/a-document-policy/subject-index/")
                .await
                .is_empty(),
            "a document tuple carries no entry"
        );
        drop(zanzibar);
        txn.commit().await.unwrap();
    })
    .unwrap();
}

#[test]
fn deleting_a_policy_takes_its_subject_index_entries_with_it() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let txn = BasicTxn::new(store.as_ref(), 1, false).await.unwrap();
        let zanzibar = TransactionZanzibarStore::new(txn.acpstore());

        // A policy body so `delete_policy` finds one to delete.
        let policy = acp::Policy::new(NODE_POLICY_ID, "Node");
        zanzibar.store_policy(&policy).await.unwrap();
        zanzibar
            .store_relationship(NODE_POLICY_ID, &owner("col-1"))
            .await
            .unwrap();
        let indexed = keys(&txn, &format!("/zanzibar/{NODE_POLICY_ID}/subject-index/")).await;
        assert_eq!(indexed.len(), 1, "the entry was written");

        assert!(zanzibar.delete_policy(NODE_POLICY_ID).await.unwrap());
        drop(zanzibar);
        txn.commit().await.unwrap();

        let txn = BasicTxn::new(store.as_ref(), 2, false).await.unwrap();
        assert!(
            keys(&txn, &format!("/zanzibar/{NODE_POLICY_ID}/subject-index/"))
                .await
                .is_empty(),
            "the policy's index entries went with it"
        );
        assert!(
            keys(&txn, &format!("/zanzibar/{NODE_POLICY_ID}/rel/"))
                .await
                .is_empty(),
            "and its tuples"
        );
        txn.commit().await.unwrap();
    })
    .unwrap();
}

#[test]
fn clearing_an_admins_ownership_reads_only_the_index_the_write_maintains() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let txn = BasicTxn::new(store.as_ref(), 1, false).await.unwrap();
        let zanzibar = TransactionZanzibarStore::new(txn.acpstore());
        zanzibar
            .store_relationship(NODE_POLICY_ID, &owner("col-1"))
            .await
            .unwrap();
        zanzibar
            .store_relationship(NODE_POLICY_ID, &owner("col-2"))
            .await
            .unwrap();
        drop(zanzibar);
        txn.commit().await.unwrap();

        // A transaction-bound store validates the deciding scan; the revoke
        // reads exactly the two owner tuples through their entries.
        let txn = BasicTxn::new(store.as_ref(), 2, false).await.unwrap();
        let zanzibar = TransactionZanzibarStore::new(txn.acpstore());
        let mut owned = zanzibar
            .objects_with_relation_subject(
                NODE_POLICY_ID,
                "collection",
                "owner",
                &Subject::Entity(did()),
            )
            .await
            .unwrap();
        owned.sort();
        assert_eq!(owned, ["col-1", "col-2"]);
        drop(zanzibar);
        txn.commit().await.unwrap();
    })
    .unwrap();
}

/// The index serves a collection's `owner` and nothing else. A `reader`
/// tuple is stored without an entry, so a lookup of it would find an empty
/// range and answer "none"; the store refuses the shape instead, so a caller
/// cannot mistake it for a real empty set.
#[test]
fn an_unindexed_lookup_shape_is_refused() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let txn = BasicTxn::new(store.as_ref(), 1, false).await.unwrap();
        let zanzibar = TransactionZanzibarStore::new(txn.acpstore());
        let reader = Relationship::new(
            acp::nac::COLLECTION_RESOURCE_NAME,
            "col-1",
            "reader",
            Subject::Entity(did()),
        );
        zanzibar
            .store_relationship(NODE_POLICY_ID, &reader)
            .await
            .unwrap();
        let refused = zanzibar
            .objects_with_relation_subject(
                NODE_POLICY_ID,
                acp::nac::COLLECTION_RESOURCE_NAME,
                "reader",
                &Subject::Entity(did()),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(refused, Error::UnsupportedRelationshipQuery(_)),
            "a shape without an index entry is refused, not answered empty: {refused}"
        );
        drop(zanzibar);
        txn.discard().unwrap();
    })
    .unwrap();
}
