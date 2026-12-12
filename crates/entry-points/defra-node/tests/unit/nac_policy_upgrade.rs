//! A node whose store holds a NAC policy body from an older build upgrades it
//! at start, on a real disk store, while keeping everything a restart must
//! keep: a temporarily disabled NAC stays disabled, the stored owner stays the
//! owner, every grant survives, and a second start writes nothing.
//!
//! Requirement: `defra.acp.nac_collection_scope.policy_upgrade`.

use std::sync::Arc;

use acp::nac::{
    create_node_policy, NacStatus, NodePermission, ADMIN_RELATION, NODE_OBJECT_ID, NODE_POLICY_ID,
    NODE_RESOURCE_NAME, OWNER_RELATION,
};
use acp::{PersistentZanzibarStore, Policy, Relationship, Subject, ZanzibarStore};
use db::{NacConfig, NacManager};
use identity::Did;
use regolith::sync::SegQueue;
use storage::corekv::Store as _;
use storage::RegolithStore;
use zanzibar::store::{ScopeAttempt, ScopeOutcome, ZanzibarScope};
use zanzibar::types::ObjectRef;

use super::Node;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const NAMED_AT_RESTART: &str = "did:key:z6Mkj3PUd1E4mZ4UCwqWb1nyNMn4WAQaRP7b4b5Q8QRfS7cJ";
const GRANTED: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
const ADMIN: &str = "did:key:z6MkiTBz1ymuepAQ4HEHYSF1H8quG5GLVVQR3djdX3mDooWp";

fn did(value: &str) -> Did {
    Did::new(value).expect("a well-formed DID")
}

/// The body the build before the `collection` resource wrote, as its
/// `create_node_policy` built it: the `node` resource without the
/// `create-collection` permission, neither as a relation nor in
/// `admin.manages`, and no `collection` resource at all.
fn an_older_body() -> Policy {
    let added = NodePermission::CollectionCreate.as_str();
    let mut policy = create_node_policy();
    policy
        .resources
        .retain(|resource| resource.name == NODE_RESOURCE_NAME);
    for resource in &mut policy.resources {
        resource.relations.retain(|relation| relation.name != added);
        for relation in &mut resource.relations {
            relation.manages.retain(|managed| managed != added);
        }
    }
    policy
}

/// Open the node's on-disk store directly, as a different build wrote it
/// after the node shut down.
fn open_store(path: &std::path::Path) -> Arc<RegolithStore> {
    Arc::new(RegolithStore::open(path).expect("the node's store opens"))
}

fn node_acp_over(store: &Arc<RegolithStore>) -> PersistentZanzibarStore<RegolithStore> {
    PersistentZanzibarStore::from_store(Arc::clone(store))
}

/// An existing node on a disk store upgrades its body at start: the restart
/// names another owner, the stored owner stays, a temporarily disabled NAC
/// stays disabled, the old `admin` tuple and grant survive and
/// `create-collection` becomes grantable.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_disk_node_upgrades_an_older_body_and_keeps_status_owner_and_grants() {
    workers::block_on(async {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path();

        // A store as an older build left it: the old body, its owner, the
        // `_disabled` status marker, an `admin` tuple and a `patch-collection`
        // grant.
        {
            let store = open_store(path);
            let zanzibar = node_acp_over(&store);
            zanzibar
                .store_policy(&an_older_body())
                .await
                .expect("the old body lands");
            for (relation, subject) in [
                (OWNER_RELATION, did(OWNER)),
                ("_disabled", did(OWNER)),
                (ADMIN_RELATION, did(ADMIN)),
                (NodePermission::CollectionPatch.as_str(), did(GRANTED)),
            ] {
                zanzibar
                    .store_relationship(
                        NODE_POLICY_ID,
                        &Relationship::with_entity(
                            NODE_RESOURCE_NAME,
                            NODE_OBJECT_ID,
                            relation,
                            subject,
                        ),
                    )
                    .await
                    .expect("the old tuple lands");
            }
            store.close().await.expect("the store closes");
        }

        // The restart names another owner; the stored one must stay.
        let restarted = Node::builder()
            .data_path(path)
            .with_node_acp_owner(NAMED_AT_RESTART)
            .build()
            .await
            .expect("the node restarts on the upgraded store");
        assert_eq!(
            restarted.nac_manager().status().await,
            NacStatus::DisabledTemporarily,
            "a temporarily disabled NAC starts disabled"
        );
        assert_eq!(
            restarted.nac_manager().owner().await,
            Some(did(OWNER)),
            "the name at restart does not take over the stored owner"
        );

        // An authorized re-enable turns it back on, as Go requires. The grant
        // the older body's store held is still there afterwards.
        restarted
            .with_identity(did(OWNER))
            .re_enable_nac()
            .await
            .expect("the owner re-enables NAC");
        let held = restarted
            .with_identity(did(OWNER))
            .explain_nac_subject(GRANTED)
            .await
            .expect("the owner asks what the grantee holds");
        assert!(
            held.iter()
                .any(|entry| entry.permission == NodePermission::CollectionPatch),
            "the old grant survives the upgrade: {held:?}"
        );
        assert!(
            !held
                .iter()
                .any(|entry| entry.permission == NodePermission::CollectionCreate),
            "create-collection did not exist before, so it is not held yet: {held:?}"
        );
        assert!(
            restarted
                .nac_manager()
                .check_permission(&did(ADMIN), NodePermission::CollectionPatch)
                .await
                .expect("the check runs"),
            "the old admin tuple survives the upgrade"
        );

        // `create-collection` is grantable on the upgraded node, without
        // another restart.
        restarted
            .with_identity(did(OWNER))
            .add_nac_actor_relationship(NodePermission::CollectionCreate.as_str(), GRANTED)
            .await
            .expect("the owner grants the new permission");
        restarted.shutdown().await.expect("the node shuts down");
        drop(restarted);

        // The first start persisted the upgrade: the stored body is the
        // current one, not only the one published for decisions.
        {
            let store = open_store(path);
            assert_eq!(
                node_acp_over(&store)
                    .get_policy(NODE_POLICY_ID)
                    .await
                    .expect("the body reads"),
                Some(create_node_policy()),
                "the first start writes the current body to the store"
            );
            store.close().await.expect("the store closes");
        }

        // A further start on the upgraded store keeps the re-enabled status,
        // the stored owner and every grant: the second start's upgrade replaced
        // no body.
        let again = Node::builder()
            .data_path(path)
            .with_node_acp_owner(NAMED_AT_RESTART)
            .build()
            .await
            .expect("the node starts again");
        assert_eq!(again.nac_manager().status().await, NacStatus::Enabled);
        assert_eq!(again.nac_manager().owner().await, Some(did(OWNER)));
        assert!(
            again
                .nac_manager()
                .check_permission(&did(GRANTED), NodePermission::CollectionPatch)
                .await
                .expect("the check runs"),
            "the old grant is still there"
        );
        assert!(
            again
                .nac_manager()
                .check_permission(&did(ADMIN), NodePermission::CollectionCreate)
                .await
                .expect("the check runs"),
            "the admin tuple is still there and reaches the new permission"
        );
        assert!(
            again
                .nac_manager()
                .check_permission(&did(GRANTED), NodePermission::CollectionCreate)
                .await
                .expect("the check runs"),
            "the new grant is still there"
        );
        again.shutdown().await.expect("the node shuts down");
    })
    .unwrap();
}

/// A store that records whether each policy-body replacement wrote, on every
/// store an attempt runs over. With a rival, a concurrent start upgrades the
/// body after the first try has written it and before that try commits, so
/// the first try's commit is lost.
struct RecordingTransact {
    inner: Arc<dyn ZanzibarStore>,
    wrote: Arc<SegQueue<bool>>,
    rival: Option<Arc<dyn ZanzibarStore>>,
}

/// Every replacement recorded since the last read, in order.
fn drained(wrote: &SegQueue<bool>) -> Vec<bool> {
    std::iter::from_fn(|| wrote.pop()).collect()
}

#[async_trait::async_trait]
impl ZanzibarStore for RecordingTransact {
    fn supports_transactions(&self) -> bool {
        self.inner.supports_transactions()
    }

    async fn begin_scope(
        &self,
        readonly: bool,
    ) -> zanzibar::error::Result<Option<Box<dyn ZanzibarScope>>> {
        self.inner.begin_scope(readonly).await
    }

    async fn transact(
        &self,
        max_attempts: u32,
        mut attempt: ScopeAttempt,
    ) -> zanzibar::error::Result<Option<ScopeOutcome>> {
        let wrote = Arc::clone(&self.wrote);
        let mut rival = self.rival.clone();
        let recording: ScopeAttempt = Box::new(move |store| {
            let recorded = Arc::new(RecordingPolicy {
                inner: store,
                wrote: Arc::clone(&wrote),
            });
            let tried = attempt(recorded);
            // Only the first try meets the rival.
            let rival = rival.take();
            Box::pin(async move {
                let outcome = tried.await;
                if let Some(rival) = rival {
                    assert!(
                        rival
                            .replace_policy(&create_node_policy())
                            .await
                            .expect("the rival start writes"),
                        "the rival start upgrades the committed old body"
                    );
                }
                outcome
            })
        });
        self.inner.transact(max_attempts, recording).await
    }

    async fn store_policy(&self, policy: &Policy) -> zanzibar::error::Result<()> {
        self.inner.store_policy(policy).await
    }

    async fn replace_policy(&self, policy: &Policy) -> zanzibar::error::Result<bool> {
        let wrote = self.inner.replace_policy(policy).await?;
        self.wrote.push(wrote);
        Ok(wrote)
    }

    async fn get_policy(&self, policy_id: &str) -> zanzibar::error::Result<Option<Policy>> {
        self.inner.get_policy(policy_id).await
    }

    async fn has_policy(&self, policy_id: &str) -> zanzibar::error::Result<bool> {
        self.inner.has_policy(policy_id).await
    }

    async fn list_policies(&self) -> zanzibar::error::Result<Vec<Policy>> {
        self.inner.list_policies().await
    }

    async fn next_policy_counter(&self) -> zanzibar::error::Result<u64> {
        self.inner.next_policy_counter().await
    }

    async fn delete_policy(&self, policy_id: &str) -> zanzibar::error::Result<bool> {
        self.inner.delete_policy(policy_id).await
    }

    async fn store_relationship(
        &self,
        policy_id: &str,
        relationship: &Relationship,
    ) -> zanzibar::error::Result<()> {
        self.inner.store_relationship(policy_id, relationship).await
    }

    async fn delete_relationship(
        &self,
        policy_id: &str,
        relationship: &Relationship,
    ) -> zanzibar::error::Result<bool> {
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
    ) -> zanzibar::error::Result<bool> {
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
    ) -> zanzibar::error::Result<bool> {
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
    ) -> zanzibar::error::Result<Vec<Subject>> {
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
    ) -> zanzibar::error::Result<Vec<ObjectRef>> {
        self.inner
            .get_relation_targets(policy_id, resource, object_id, relation)
            .await
    }

    async fn delete_object_relationships(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> zanzibar::error::Result<()> {
        self.inner
            .delete_object_relationships(policy_id, resource, object_id)
            .await
    }
    async fn objects_with_relation_subject(
        &self,
        policy_id: &str,
        resource: &str,
        relation: &str,
        subject: &zanzibar::types::Subject,
    ) -> zanzibar::error::Result<Vec<String>> {
        self.inner
            .objects_with_relation_subject(policy_id, resource, relation, subject)
            .await
    }
}

/// The attempt's own store, recording each body replacement and forwarding it.
struct RecordingPolicy {
    inner: Arc<dyn ZanzibarStore>,
    wrote: Arc<SegQueue<bool>>,
}

#[async_trait::async_trait]
impl ZanzibarStore for RecordingPolicy {
    fn supports_transactions(&self) -> bool {
        self.inner.supports_transactions()
    }

    async fn store_policy(&self, policy: &Policy) -> zanzibar::error::Result<()> {
        self.inner.store_policy(policy).await
    }

    async fn replace_policy(&self, policy: &Policy) -> zanzibar::error::Result<bool> {
        let wrote = self.inner.replace_policy(policy).await?;
        self.wrote.push(wrote);
        Ok(wrote)
    }

    async fn get_policy(&self, policy_id: &str) -> zanzibar::error::Result<Option<Policy>> {
        self.inner.get_policy(policy_id).await
    }

    async fn has_policy(&self, policy_id: &str) -> zanzibar::error::Result<bool> {
        self.inner.has_policy(policy_id).await
    }

    async fn list_policies(&self) -> zanzibar::error::Result<Vec<Policy>> {
        self.inner.list_policies().await
    }

    async fn next_policy_counter(&self) -> zanzibar::error::Result<u64> {
        self.inner.next_policy_counter().await
    }

    async fn delete_policy(&self, policy_id: &str) -> zanzibar::error::Result<bool> {
        self.inner.delete_policy(policy_id).await
    }

    async fn store_relationship(
        &self,
        policy_id: &str,
        relationship: &Relationship,
    ) -> zanzibar::error::Result<()> {
        self.inner.store_relationship(policy_id, relationship).await
    }

    async fn delete_relationship(
        &self,
        policy_id: &str,
        relationship: &Relationship,
    ) -> zanzibar::error::Result<bool> {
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
    ) -> zanzibar::error::Result<bool> {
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
    ) -> zanzibar::error::Result<bool> {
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
    ) -> zanzibar::error::Result<Vec<Subject>> {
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
    ) -> zanzibar::error::Result<Vec<ObjectRef>> {
        self.inner
            .get_relation_targets(policy_id, resource, object_id, relation)
            .await
    }

    async fn delete_object_relationships(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> zanzibar::error::Result<()> {
        self.inner
            .delete_object_relationships(policy_id, resource, object_id)
            .await
    }
    async fn objects_with_relation_subject(
        &self,
        policy_id: &str,
        resource: &str,
        relation: &str,
        subject: &zanzibar::types::Subject,
    ) -> zanzibar::error::Result<Vec<String>> {
        self.inner
            .objects_with_relation_subject(policy_id, resource, relation, subject)
            .await
    }
}

/// A second start writes no policy body: the first start's upgrade writes
/// once, and the next start's replacement answers "nothing written".
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_second_start_writes_no_policy_body() {
    workers::block_on(async {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = open_store(directory.path());
        let zanzibar = node_acp_over(&store);
        let wrote = Arc::new(SegQueue::new());

        // A store as an older build left it.
        zanzibar
            .store_policy(&an_older_body())
            .await
            .expect("the old body lands");
        zanzibar
            .store_relationship(
                NODE_POLICY_ID,
                &Relationship::with_entity(
                    NODE_RESOURCE_NAME,
                    NODE_OBJECT_ID,
                    OWNER_RELATION,
                    did(OWNER),
                ),
            )
            .await
            .expect("the owner tuple lands");

        let recording = Arc::new(RecordingTransact {
            inner: Arc::new(zanzibar),
            wrote: Arc::clone(&wrote),
            rival: None,
        });
        let manager = NacManager::new(recording, NacConfig::new().with_enabled());

        manager
            .initialize(Some(&did(OWNER)))
            .await
            .expect("the first start upgrades the body");
        assert_eq!(
            drained(&wrote),
            vec![true],
            "the first start replaces the old body once"
        );

        manager
            .initialize(Some(&did(OWNER)))
            .await
            .expect("the second start starts");
        assert_eq!(
            drained(&wrote),
            vec![false],
            "the second start replaces nothing"
        );
        assert_eq!(manager.status().await, NacStatus::Enabled);

        store.close().await.expect("the store closes");
    })
    .unwrap();
}

/// A change made to one relation of a policy body.
type RelationEdit<'edit> = dyn Fn(&mut zanzibar::Relation) + 'edit;

/// A node refuses to start on a stored body no build wrote, and leaves it as
/// it was instead of replacing it: an older-looking body whose `admin` reads a
/// relation it does not have, restricts the subjects of `owner`, or manages a
/// permission twice, and a current-looking one whose `collection` resource
/// gives readers `patch-collection` or carries a `create` rule.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_disk_node_refuses_a_body_no_build_wrote_and_keeps_it() {
    let node_relation_edited = |body: Policy, name: &str, edit: &RelationEdit<'_>| {
        let mut policy = body;
        for resource in &mut policy.resources {
            if resource.name != NODE_RESOURCE_NAME {
                continue;
            }
            for relation in &mut resource.relations {
                if relation.name == name {
                    edit(relation);
                }
            }
        }
        policy
    };
    let dangling_admin = node_relation_edited(an_older_body(), ADMIN_RELATION, &|relation| {
        relation.expression = zanzibar::RelationExpression::union(vec![
            zanzibar::RelationExpression::this(),
            zanzibar::RelationExpression::computed_userset("missing"),
        ]);
    });
    let restricted_owner = node_relation_edited(an_older_body(), OWNER_RELATION, &|relation| {
        relation.subject_restriction = Some(zanzibar::SubjectRestriction::Entity);
    });
    let repeated_managed = node_relation_edited(an_older_body(), ADMIN_RELATION, &|relation| {
        relation
            .manages
            .push(NodePermission::CollectionPatch.as_str().into());
    });
    let over_granting_collection = {
        let mut policy = create_node_policy();
        for resource in &mut policy.resources {
            if resource.name != "collection" {
                continue;
            }
            for relation in &mut resource.relations {
                if relation.name == NodePermission::CollectionPatch.as_str() {
                    let zanzibar::RelationExpression::Union(arms) = &mut relation.expression else {
                        panic!("patch-collection is a union");
                    };
                    arms.push(zanzibar::RelationExpression::computed_userset("reader"));
                }
            }
        }
        policy
    };
    let gated_collection = {
        let mut policy = create_node_policy();
        for resource in &mut policy.resources {
            if resource.name == "collection" {
                resource.collection_create = Some(OWNER_RELATION.into());
            }
        }
        policy
    };
    for (case, body, reason) in [
        (
            "dangling admin",
            dangling_admin,
            "'admin' on 'node' an expression",
        ),
        (
            "restricted node owner",
            restricted_owner,
            "restricts the subjects of 'owner' on 'node'",
        ),
        (
            "repeated managed permission",
            repeated_managed,
            "gives 'admin' on 'node' the managed relations",
        ),
        (
            "over-granting collection",
            over_granting_collection,
            "collection permission 'patch-collection' must be the union",
        ),
        (
            "collection create rule",
            gated_collection,
            "not the body this build or an older one with it writes",
        ),
    ] {
        assert_start_refuses_and_keeps(case, body, reason);
    }
}

/// A node refuses to start on a stored body whose `collection.reader` manages
/// `owner`, and leaves it as it was: this build writes every collection
/// relation with no managed relations, so the body is not one it wrote.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_disk_node_refuses_a_managing_collection_relation_and_keeps_it() {
    let mut body = create_node_policy();
    for resource in &mut body.resources {
        if resource.name != "collection" {
            continue;
        }
        for relation in &mut resource.relations {
            if relation.name == "reader" {
                relation.manages = vec![OWNER_RELATION.into()];
            }
        }
    }
    assert_start_refuses_and_keeps(
        "managing reader",
        body,
        "collection relation 'reader' must manage no relation",
    );
}

/// A node refuses to start on a stored body whose `collection` resource
/// declares `writer` or `manager`, which this build dropped, and leaves it as
/// it was.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_disk_node_refuses_a_dropped_collection_relation_and_keeps_it() {
    for dropped in ["writer", "manager"] {
        let mut body = create_node_policy();
        for resource in &mut body.resources {
            if resource.name == "collection" {
                resource.relations.push(zanzibar::Relation::direct(dropped));
            }
        }
        assert_start_refuses_and_keeps(
            dropped,
            body,
            &format!(
                "collection resource declares '{dropped}', which is not a collection relation"
            ),
        );
    }
}

/// A node refuses to start on a stored body that repeats a name or restricts a
/// collection relation's subjects, and leaves it as it was: every lookup reads
/// the first of a repeated name, and this build writes each resource and
/// relation once and no subject restriction on a collection relation.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_disk_node_refuses_a_repeated_or_restricted_entry_and_keeps_it() {
    let repeated_relation = |resource_name: &str, relation_name: &str| {
        let mut policy = create_node_policy();
        for resource in &mut policy.resources {
            if resource.name == resource_name {
                let relation = resource
                    .get_relation(relation_name)
                    .expect("the relation is declared")
                    .clone();
                resource.relations.push(relation);
            }
        }
        policy
    };
    let repeated_resource = |resource_name: &str| {
        let mut policy = create_node_policy();
        let resource = policy
            .get_resource(resource_name)
            .expect("the resource is declared")
            .clone();
        policy.resources.push(resource);
        policy
    };
    let restricted = |relation_name: &str| {
        let mut policy = create_node_policy();
        for resource in &mut policy.resources {
            if resource.name != "collection" {
                continue;
            }
            for relation in &mut resource.relations {
                if relation.name == relation_name {
                    relation.subject_restriction = Some(zanzibar::SubjectRestriction::Entity);
                }
            }
        }
        policy
    };
    for (case, body, reason) in [
        (
            "repeated collection reader",
            repeated_relation("collection", "reader"),
            "collection resource declares 'reader' more than once",
        ),
        (
            "repeated node owner",
            repeated_relation(NODE_RESOURCE_NAME, OWNER_RELATION),
            "declares 'owner' on 'node' more than once",
        ),
        (
            "repeated node resource",
            repeated_resource(NODE_RESOURCE_NAME),
            "declares the resource 'node' more than once",
        ),
        (
            "repeated collection resource",
            repeated_resource("collection"),
            "declares the resource 'collection' more than once",
        ),
        (
            "restricted collection reader",
            restricted("reader"),
            "collection relation 'reader' must restrict no subject",
        ),
        (
            "restricted patch-collection",
            restricted(NodePermission::CollectionPatch.as_str()),
            "collection relation 'patch-collection' must restrict no subject",
        ),
    ] {
        assert_start_refuses_and_keeps(case, body, reason);
    }
}

/// `error` and every error it wraps, joined.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut chain = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}

/// Seed a disk store with `body` and its owner tuple, start a `Node` on it,
/// and assert the start fails initializing NAC for `reason`, the stored
/// policy's refusal, and the stored body is unchanged.
fn assert_start_refuses_and_keeps(case: &str, body: Policy, reason: &str) {
    workers::block_on(async {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path();
        {
            let store = open_store(path);
            let zanzibar = node_acp_over(&store);
            zanzibar.store_policy(&body).await.expect("the body lands");
            zanzibar
                .store_relationship(
                    NODE_POLICY_ID,
                    &Relationship::with_entity(
                        NODE_RESOURCE_NAME,
                        NODE_OBJECT_ID,
                        OWNER_RELATION,
                        did(OWNER),
                    ),
                )
                .await
                .expect("the owner tuple lands");
            store.close().await.expect("the store closes");
        }

        let started = Node::builder()
            .data_path(path)
            .with_node_acp_owner(OWNER)
            .build()
            .await;
        match &started {
            Err(error @ crate::Error::NacInit(_)) => {
                let chain = error_chain(error);
                assert!(
                    chain.contains("stored NAC policy") && chain.contains(reason),
                    "{case}: the start fails on the stored policy ({reason}): {chain}"
                );
            }
            Err(other) => panic!(
                "{case}: the start fails before NAC reads its policy: {}",
                error_chain(other)
            ),
            Ok(_) => panic!("{case}: the node must not start"),
        }
        drop(started);

        let store = open_store(path);
        let kept = node_acp_over(&store)
            .get_policy(NODE_POLICY_ID)
            .await
            .expect("the body reads");
        assert_eq!(kept, Some(body), "{case}: the body is not replaced");
        store.close().await.expect("the store closes");
    })
    .unwrap();
}

/// Seed `zanzibar` as an older build left it: the old body, its owner and a
/// `patch-collection` grant.
async fn seed_an_older_node(zanzibar: &PersistentZanzibarStore<RegolithStore>) {
    zanzibar
        .store_policy(&an_older_body())
        .await
        .expect("the old body lands");
    for (relation, subject) in [
        (OWNER_RELATION, did(OWNER)),
        (NodePermission::CollectionPatch.as_str(), did(GRANTED)),
    ] {
        zanzibar
            .store_relationship(
                NODE_POLICY_ID,
                &Relationship::with_entity(NODE_RESOURCE_NAME, NODE_OBJECT_ID, relation, subject),
            )
            .await
            .expect("the old tuple lands");
    }
}

/// A start whose policy-body commit is lost runs the whole start again rather
/// than failing: a concurrent start upgrades the body after this start's first
/// try has written it and before that try commits, the commit conflicts, and
/// the retry reads the body the other start wrote, writes nothing, and
/// commits. The node starts enabled on the current body with its owner and
/// grant kept.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_start_that_loses_its_policy_commit_runs_again() {
    workers::block_on(async {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = open_store(directory.path());
        let zanzibar = Arc::new(node_acp_over(&store));
        let wrote = Arc::new(SegQueue::new());
        seed_an_older_node(&zanzibar).await;

        let losing = Arc::new(RecordingTransact {
            inner: Arc::clone(&zanzibar) as Arc<dyn ZanzibarStore>,
            wrote: Arc::clone(&wrote),
            rival: Some(Arc::new(node_acp_over(&store))),
        });
        let manager = NacManager::new(losing, NacConfig::new().with_enabled());

        manager
            .initialize(Some(&did(OWNER)))
            .await
            .expect("the start runs again after its lost commit and starts");
        assert_eq!(
            drained(&wrote),
            vec![true, false],
            "the first try writes the body and loses its commit; the retry finds \
             the other start's body current and writes nothing"
        );
        assert_eq!(
            zanzibar
                .get_policy(NODE_POLICY_ID)
                .await
                .expect("the body reads"),
            Some(create_node_policy()),
            "the stored body is the current one"
        );
        assert_eq!(manager.status().await, NacStatus::Enabled);
        assert_eq!(manager.owner().await, Some(did(OWNER)));
        assert!(
            manager
                .check_permission(&did(GRANTED), NodePermission::CollectionPatch)
                .await
                .expect("the check runs"),
            "the old grant survives the retried start"
        );

        store.close().await.expect("the store closes");
    })
    .unwrap();
}

/// With `max_txn_retries` at 0 the start runs once, as every NAC write does
/// under that budget: a start that loses its policy-body commit fails with
/// the conflict instead of running again, and the rival's body stands. The
/// next start finds that body current, writes nothing, and starts with the
/// owner and grant kept.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_start_with_no_retry_budget_fails_on_a_lost_policy_commit_and_the_next_starts() {
    workers::block_on(async {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = open_store(directory.path());
        let zanzibar = Arc::new(node_acp_over(&store));
        let wrote = Arc::new(SegQueue::new());
        seed_an_older_node(&zanzibar).await;
        let no_retries = || NacConfig::new().with_enabled().with_max_txn_retries(0);

        let losing = Arc::new(RecordingTransact {
            inner: Arc::clone(&zanzibar) as Arc<dyn ZanzibarStore>,
            wrote: Arc::clone(&wrote),
            rival: Some(Arc::new(node_acp_over(&store))),
        });
        let error = NacManager::new(losing, no_retries())
            .initialize(Some(&did(OWNER)))
            .await
            .expect_err("a lost commit with no re-run left fails the start");
        assert!(
            matches!(error, db::Error::Nac(db::nac::Error::Conflict(_))),
            "the start fails with the conflict: {error}"
        );
        assert_eq!(
            drained(&wrote),
            vec![true],
            "the one try writes the body and loses its commit"
        );
        assert_eq!(
            zanzibar
                .get_policy(NODE_POLICY_ID)
                .await
                .expect("the body reads"),
            Some(create_node_policy()),
            "the rival's current body stands"
        );

        let restart = Arc::new(RecordingTransact {
            inner: Arc::clone(&zanzibar) as Arc<dyn ZanzibarStore>,
            wrote: Arc::clone(&wrote),
            rival: None,
        });
        let manager = NacManager::new(restart, no_retries());
        manager
            .initialize(Some(&did(OWNER)))
            .await
            .expect("the next start finds the body current and starts");
        assert_eq!(
            drained(&wrote),
            vec![false],
            "the next start writes nothing"
        );
        assert_eq!(manager.status().await, NacStatus::Enabled);
        assert_eq!(manager.owner().await, Some(did(OWNER)));
        assert!(
            manager
                .check_permission(&did(GRANTED), NodePermission::CollectionPatch)
                .await
                .expect("the check runs"),
            "the old grant survives"
        );

        store.close().await.expect("the store closes");
    })
    .unwrap();
}
