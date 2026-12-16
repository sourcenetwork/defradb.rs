//! Evaluation-count and node-arm-first proofs for collection-scoped NAC checks.
//!
//! Proves that evaluating `collection:<id>#perm` via `NodeACP::check_collection_in_order`:
//! 1. Short-circuits on the node arm first: a node-wide grant holder performs
//!    zero store reads on the `collection` resource, matching the cost of
//!    `node#perm`.
//! 2. Evaluates Go-ordered pairs (`[get-collection, update-document]`) in one
//!    engine evaluation with one shared result cache, reading
//!    `collection:<id>#owner` once.
//! 3. Enforces the exact `NacCollectionScope.lean` permission table for
//!    `owner`, `reader`, node grants, and strangers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use acp::nac::{
    collection_scoped_permissions, NodeACP, NodePermission, COLLECTION_OWNER_RELATION,
    COLLECTION_READER_RELATION, COLLECTION_RESOURCE_NAME, NODE_POLICY_ID, NODE_RESOURCE_NAME,
};
use acp::{MemoryZanzibarStore, Policy, Relationship, Subject, ZanzibarStore};
use async_trait::async_trait;
use identity::Did;

const NODE_OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const ALICE: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
const BOB: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const CHARLIE: &str = "did:key:z6MkiTBz1ymuepAQ4HEHYSF1H8quG5GLVVQR3djdX3mDooWp";
const STRANGER: &str = "did:key:z6MkjchhfUsD6mmvni8mCdXHw216Xrm9bQe2mBH1P5RDjVJG";

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

/// A `ZanzibarStore` wrapper that counts store reads split by `node` vs
/// `collection` resource so tests can prove node-arm-first short-circuiting
/// and single-evaluation caching.
struct CountingStore {
    inner: MemoryZanzibarStore,
    node_reads: AtomicUsize,
    collection_reads: AtomicUsize,
}

impl CountingStore {
    fn new() -> Self {
        Self {
            inner: MemoryZanzibarStore::new(),
            node_reads: AtomicUsize::new(0),
            collection_reads: AtomicUsize::new(0),
        }
    }

    fn reset(&self) {
        self.node_reads.store(0, Ordering::SeqCst);
        self.collection_reads.store(0, Ordering::SeqCst);
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.node_reads.load(Ordering::SeqCst),
            self.collection_reads.load(Ordering::SeqCst),
        )
    }

    fn record(&self, resource: &str) {
        match resource {
            NODE_RESOURCE_NAME => {
                self.node_reads.fetch_add(1, Ordering::SeqCst);
            }
            COLLECTION_RESOURCE_NAME => {
                self.collection_reads.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }
    }
}

#[async_trait]
impl ZanzibarStore for CountingStore {
    async fn store_policy(&self, policy: &Policy) -> zanzibar::Result<()> {
        self.inner.store_policy(policy).await
    }

    async fn replace_policy(&self, policy: &Policy) -> zanzibar::Result<bool> {
        self.inner.replace_policy(policy).await
    }

    async fn get_policy(&self, policy_id: &str) -> zanzibar::Result<Option<Policy>> {
        self.inner.get_policy(policy_id).await
    }

    async fn delete_policy(&self, policy_id: &str) -> zanzibar::Result<bool> {
        self.inner.delete_policy(policy_id).await
    }

    async fn list_policies(&self) -> zanzibar::Result<Vec<Policy>> {
        self.inner.list_policies().await
    }

    async fn next_policy_counter(&self) -> zanzibar::Result<u64> {
        self.inner.next_policy_counter().await
    }

    async fn store_relationship(
        &self,
        policy_id: &str,
        relationship: &Relationship,
    ) -> zanzibar::Result<()> {
        self.inner.store_relationship(policy_id, relationship).await
    }

    async fn delete_relationship(
        &self,
        policy_id: &str,
        relationship: &Relationship,
    ) -> zanzibar::Result<bool> {
        self.inner
            .delete_relationship(policy_id, relationship)
            .await
    }

    async fn has_relationship(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Subject,
    ) -> zanzibar::Result<bool> {
        self.record(resource);
        self.inner
            .has_relationship(policy_id, resource, object_id, relation, subject)
            .await
    }

    async fn get_relation_targets(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> zanzibar::Result<Vec<zanzibar::ObjectRef>> {
        self.record(resource);
        self.inner
            .get_relation_targets(policy_id, resource, object_id, relation)
            .await
    }

    async fn get_relation_subjects(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> zanzibar::Result<Vec<Subject>> {
        self.record(resource);
        self.inner
            .get_relation_subjects(policy_id, resource, object_id, relation)
            .await
    }

    async fn delete_object_relationships(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> zanzibar::Result<()> {
        self.inner
            .delete_object_relationships(policy_id, resource, object_id)
            .await
    }

    async fn check_permission_direct(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Did,
    ) -> zanzibar::Result<bool> {
        self.record(resource);
        self.inner
            .check_permission_direct(policy_id, resource, object_id, relation, subject)
            .await
    }
}

#[test]
fn node_arm_short_circuits_with_zero_collection_reads() {
    workers::block_on(async {
        let store = Arc::new(CountingStore::new());
        let nac = NodeACP::new(store.clone());
        nac.enable(&did(NODE_OWNER)).await.unwrap();
        nac.add_permission_grant(&did(NODE_OWNER), &did(CHARLIE), NodePermission::CollectionGet)
            .await
            .unwrap();
        nac.add_permission_grant(
            &did(NODE_OWNER),
            &did(CHARLIE),
            NodePermission::DocumentUpdate,
        )
        .await
        .unwrap();

        let perms = [NodePermission::CollectionGet, NodePermission::DocumentUpdate];

        // Baseline: node#perm check for a node-grant holder.
        store.reset();
        let node_outcomes = nac.check_in_order(&did(CHARLIE), &perms).await;
        assert!(node_outcomes.iter().all(|o| matches!(o, Ok(true))));
        let (baseline_node_reads, baseline_col_reads) = store.counts();
        assert_eq!(baseline_col_reads, 0);

        // Scoped: collection:<id>#perm for the same node-grant holder must cost
        // the exact same number of node reads and ZERO collection reads.
        store.reset();
        let col_outcomes = nac
            .check_collection_in_order("col-a", &did(CHARLIE), &perms)
            .await;
        assert!(col_outcomes.iter().all(|o| matches!(o, Ok(true))));
        let (scoped_node_reads, scoped_col_reads) = store.counts();
        assert_eq!(
            scoped_col_reads, 0,
            "node-wide grant holder must short-circuit on the node arm without reading collection tuples"
        );
        assert_eq!(
            scoped_node_reads, baseline_node_reads,
            "node-wide grant holder must perform identical node reads to node#perm"
        );
    })
    .unwrap();
}

#[test]
fn collection_owner_shares_cache_across_go_order_pair() {
    workers::block_on(async {
        let store = Arc::new(CountingStore::new());
        let nac = NodeACP::new(store.clone());
        nac.enable(&did(NODE_OWNER)).await.unwrap();
        nac.record_collection_owner("col-a", &did(ALICE))
            .await
            .unwrap();

        let perms = [
            NodePermission::CollectionGet,
            NodePermission::DocumentUpdate,
        ];

        store.reset();
        let single = nac
            .check_collection_in_order("col-a", &did(ALICE), &[NodePermission::CollectionGet])
            .await;
        assert!(matches!(single.as_slice(), [Ok(true)]));
        let (_, col_reads_single) = store.counts();
        assert!(col_reads_single > 0);

        // Checking both [get-collection, update-document] in one evaluation
        // reuses the cached `collection:col-a#owner = true` result instead of
        // re-reading collection tuples for the second permission.
        store.reset();
        let pair = nac
            .check_collection_in_order("col-a", &did(ALICE), &perms)
            .await;
        assert!(matches!(pair.as_slice(), [Ok(true), Ok(true)]));
        let (_, col_reads_pair) = store.counts();
        assert_eq!(
            col_reads_pair, col_reads_single,
            "Go-order pair must reuse cached collection#owner across both permissions"
        );
    })
    .unwrap();
}

#[test]
fn collection_policy_table_matches_lean_model_for_owner_reader_and_stranger() {
    workers::block_on(async {
        let store = Arc::new(CountingStore::new());
        let nac = NodeACP::new(store.clone());
        nac.enable(&did(NODE_OWNER)).await.unwrap();
        nac.record_collection_owner("col-a", &did(ALICE))
            .await
            .unwrap();
        store
            .store_relationship(
                NODE_POLICY_ID,
                &Relationship::with_entity(
                    COLLECTION_RESOURCE_NAME,
                    "col-a",
                    COLLECTION_READER_RELATION,
                    did(BOB),
                ),
            )
            .await
            .unwrap();
        // Ensure owner tuple is stored as expected.
        assert!(store
            .has_relationship(
                NODE_POLICY_ID,
                COLLECTION_RESOURCE_NAME,
                "col-a",
                COLLECTION_OWNER_RELATION,
                &Subject::Entity(did(ALICE)),
            )
            .await
            .unwrap());

        for perm in collection_scoped_permissions() {
            // Owner holds every collection-scoped permission on col-a, none on col-b.
            let alice_a = nac
                .check_collection_in_order("col-a", &did(ALICE), &[perm])
                .await;
            assert!(
                matches!(alice_a.as_slice(), [Ok(true)]),
                "owner must hold {perm} on col-a"
            );
            let alice_b = nac
                .check_collection_in_order("col-b", &did(ALICE), &[perm])
                .await;
            assert!(
                matches!(alice_b.as_slice(), [Ok(false)]),
                "owner of col-a must not hold {perm} on col-b"
            );

            // Reader holds only get-collection and read-document on col-a.
            let is_read = matches!(
                perm,
                NodePermission::CollectionGet | NodePermission::DocumentRead
            );
            let bob_a = nac
                .check_collection_in_order("col-a", &did(BOB), &[perm])
                .await;
            assert!(
                matches!(bob_a.as_slice(), [Ok(v)] if *v == is_read),
                "reader on col-a expected {is_read} for {perm}, got {bob_a:?}"
            );

            // Stranger holds nothing on col-a.
            let stranger_a = nac
                .check_collection_in_order("col-a", &did(STRANGER), &[perm])
                .await;
            assert!(
                matches!(stranger_a.as_slice(), [Ok(false)]),
                "stranger must not hold {perm} on col-a"
            );
        }
    })
    .unwrap();
}
