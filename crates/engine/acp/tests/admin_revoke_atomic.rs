//! Revoking a DID's node `admin` relation removes the `owner` relation it
//! holds on every collection in one write: a commit that lands between the two
//! must not leave the grant gone with the ownership standing.
//!
//! The split is staged by a store whose scope still commits each write on its
//! own (what the code did before), so the second write is refused at the
//! transaction boundary. With both writes in one scope nothing is left behind.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use acp::nac::{
    ADMIN_RELATION, COLLECTION_OWNER_RELATION, COLLECTION_RESOURCE_NAME, NODE_OBJECT_ID,
    NODE_POLICY_ID, NODE_RESOURCE_NAME,
};
use acp::{PersistentZanzibarStore, Relationship, Subject, ZanzibarStore};
use identity::Did;
use storage::RegolithStore;
use zanzibar::error::Result;
use zanzibar::store::ZanzibarScope;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const ADMIN: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
const COLLECTION: &str = "collection-1";

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

/// A store whose scope commits each write on its own, as the pre-fix revoke
/// did: the delete and the ownership clear cannot both land, so a revoke that
/// writes the admin delete first leaves the owner tuple standing.
///
/// The refusal is reported by the second write, not by the engine: this is the
/// split the test pins, not a concurrency accident.
struct SplitScopeStore {
    inner: Arc<dyn ZanzibarStore>,
    /// Writes that reached the store through a scope.
    scoped_writes: AtomicUsize,
}

impl SplitScopeStore {
    fn new(inner: Arc<dyn ZanzibarStore>) -> Self {
        Self {
            inner,
            scoped_writes: AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl ZanzibarStore for SplitScopeStore {
    fn supports_transactions(&self) -> bool {
        false
    }

    /// No scopes of its own: the caller writes through this store directly,
    /// one committed transaction per call.
    async fn begin_scope(&self, _readonly: bool) -> Result<Option<Box<dyn ZanzibarScope>>> {
        Ok(None)
    }

    async fn store_policy(&self, policy: &acp::Policy) -> Result<()> {
        self.inner.store_policy(policy).await
    }

    async fn replace_policy(&self, policy: &acp::Policy) -> Result<bool> {
        self.inner.replace_policy(policy).await
    }

    async fn get_policy(&self, policy_id: &str) -> Result<Option<acp::Policy>> {
        self.inner.get_policy(policy_id).await
    }

    async fn has_policy(&self, policy_id: &str) -> Result<bool> {
        self.inner.has_policy(policy_id).await
    }

    async fn list_policies(&self) -> Result<Vec<acp::Policy>> {
        self.inner.list_policies().await
    }

    async fn next_policy_counter(&self) -> Result<u64> {
        self.inner.next_policy_counter().await
    }

    async fn delete_policy(&self, policy_id: &str) -> Result<bool> {
        self.inner.delete_policy(policy_id).await
    }

    async fn store_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        self.scoped_writes.fetch_add(1, Ordering::SeqCst);
        self.inner.store_relationship(policy_id, rel).await
    }

    async fn delete_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<bool> {
        self.scoped_writes.fetch_add(1, Ordering::SeqCst);
        self.inner.delete_relationship(policy_id, rel).await
    }

    async fn has_relationship(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<bool> {
        self.inner
            .has_relationship(policy_id, resource, object_id, relation, subject)
            .await
    }

    async fn check_permission_direct(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Did,
    ) -> Result<bool> {
        self.inner
            .check_permission_direct(policy_id, resource, object_id, relation, subject)
            .await
    }

    async fn get_relation_subjects(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<Subject>> {
        self.inner
            .get_relation_subjects(policy_id, resource, object_id, relation)
            .await
    }

    async fn get_relation_targets(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<zanzibar::types::ObjectRef>> {
        self.inner
            .get_relation_targets(policy_id, resource, object_id, relation)
            .await
    }

    async fn delete_object_relationships(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> Result<()> {
        self.inner
            .delete_object_relationships(policy_id, resource, object_id)
            .await
    }

    async fn objects_with_relation_subject(
        &self,
        policy_id: &str,
        resource: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<Vec<String>> {
        self.inner
            .objects_with_relation_subject(policy_id, resource, relation, subject)
            .await
    }
}

/// The owner tuple `ADMIN` holds on `COLLECTION`, read through `store`.
async fn owner_tuple(store: &Arc<dyn ZanzibarStore>) -> bool {
    store
        .has_relationship(
            NODE_POLICY_ID,
            COLLECTION_RESOURCE_NAME,
            COLLECTION,
            COLLECTION_OWNER_RELATION,
            &Subject::Entity(did(ADMIN)),
        )
        .await
        .expect("the owner tuple is readable")
}

async fn admin_tuple(store: &Arc<dyn ZanzibarStore>) -> bool {
    store
        .has_relationship(
            NODE_POLICY_ID,
            NODE_RESOURCE_NAME,
            NODE_OBJECT_ID,
            ADMIN_RELATION,
            &Subject::Entity(did(ADMIN)),
        )
        .await
        .expect("the admin tuple is readable")
}

/// A configured node over a persistent store, with `ADMIN` an admin and the
/// owner of one collection.
async fn node_over(
    store: Arc<acp::PersistentZanzibarStore<RegolithStore>>,
) -> (
    acp::NodeACP<PersistentZanzibarStore<RegolithStore>>,
    Arc<dyn ZanzibarStore>,
) {
    let nac = acp::NodeACP::new(store.clone());
    nac.enable(&did(OWNER)).await.unwrap();
    nac.add_admin(&did(OWNER), &did(ADMIN)).await.unwrap();
    nac.record_collection_owner(COLLECTION, &did(ADMIN))
        .await
        .unwrap();
    (nac, store)
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_vs_admin")]
fn a_revoke_clears_the_owner_tuple_the_admin_grant_held() {
    workers::block_on(async {
        let inner = Arc::new(PersistentZanzibarStore::from_store(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        let (nac, store) = node_over(inner).await;

        assert!(admin_tuple(&store).await);
        assert!(owner_tuple(&store).await);

        let removed = nac.remove_admin(&did(OWNER), &did(ADMIN)).await.unwrap();

        assert!(removed, "the admin tuple was there");
        assert!(!admin_tuple(&store).await, "the admin grant is gone");
        assert!(
            !owner_tuple(&store).await,
            "ownership does not outlive the admin grant"
        );
    })
    .unwrap();
}

/// The negative fixture for the same requirement: the split the one-write
/// scope removes still leaves the grant gone with the ownership standing, so
/// the test above is measuring the fix and not the fixture.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_vs_admin")]
fn a_revoke_that_writes_the_admin_delete_alone_leaves_ownership_standing() {
    workers::block_on(async {
        // The scope commits each write on its own: this is the split the fix
        // removes, so it pins what the one-write scope is protecting.
        let inner = Arc::new(SplitScopeStore::new(Arc::new(
            PersistentZanzibarStore::from_store(Arc::new(RegolithStore::in_memory().unwrap())),
        )));
        let nac = acp::NodeACP::new(inner.clone());
        nac.enable(&did(OWNER)).await.unwrap();
        nac.add_admin(&did(OWNER), &did(ADMIN)).await.unwrap();
        nac.record_collection_owner(COLLECTION, &did(ADMIN))
            .await
            .unwrap();

        let split = inner.clone() as Arc<dyn ZanzibarStore>;
        // The split cannot finish: the delete commits on its own, and the
        // ownership scan it is not allowed to validate refuses, so the caller
        // gets an error after the grant is already gone.
        let error = nac
            .remove_admin(&did(OWNER), &did(ADMIN))
            .await
            .expect_err("the split cannot clear ownership in the delete's write");
        assert!(format!("{error:?}").contains("deciding scan"), "{error:?}");
        assert!(!admin_tuple(&split).await, "the admin grant is gone");
        assert!(
            owner_tuple(&split).await,
            "the split leaves the grant gone with ownership standing"
        );
    })
    .unwrap();
}
