//! Upgrading a stored NAC policy from an older build: the body is rewritten in
//! place at startup, every relationship tuple survives, and a
//! `create-collection` grant works after it. Idempotent, and a node whose NAC
//! was never configured stores no policy to rewrite.
//!
//! Requirement: `defra.acp.nac_collection_scope.policy_upgrade`.

use std::sync::Arc;

use acp::nac::{create_node_policy, NODE_OBJECT_ID, NODE_POLICY_ID, NODE_RESOURCE_NAME};
use acp::{NodeACP, NodePermission, PersistentZanzibarStore, Policy, Relation, Resource};
use identity::Did;
use storage::RegolithStore;
use zanzibar::{Relationship, ZanzibarStore};

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

/// The body the build before the `collection` resource stored, as its
/// `create_node_policy` built it: the node resource alone, every permission
/// but `create-collection` with `this + owner + admin`, and an `admin` that
/// manages that same permission list. This build's body differs from it only
/// by `create-collection` and the `collection` resource.
fn the_old_policy() -> Policy {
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

fn persistent_store() -> Arc<PersistentZanzibarStore> {
    Arc::new(PersistentZanzibarStore::from_store(Arc::new(
        RegolithStore::in_memory().unwrap(),
    )))
}

/// Seed a store as an older node left it: the old body, its owner, and a
/// `patch-collection` grant.
async fn seeded(store: &PersistentZanzibarStore, owner: &Did, granted: &Did) {
    store.store_policy(&the_old_policy()).await.unwrap();
    for (relation, subject) in [
        ("owner", owner.clone()),
        (NodePermission::CollectionPatch.as_str(), granted.clone()),
    ] {
        store
            .store_relationship(
                NODE_POLICY_ID,
                &Relationship::with_entity(NODE_RESOURCE_NAME, NODE_OBJECT_ID, relation, subject),
            )
            .await
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn an_old_policy_is_rewritten_in_place_and_its_grants_survive() {
    workers::block_on(async {
        let store = persistent_store();
        let owner = did("did:key:owner");
        let granted = did("did:key:granted");
        seeded(store.as_ref(), &owner, &granted).await;

        let nac = NodeACP::new(store.clone());
        nac.load().await.unwrap();
        assert_eq!(nac.status().await, acp::nac::NacStatus::Enabled);
        assert!(
            nac.check_permission(&granted, NodePermission::CollectionPatch)
                .await
                .unwrap(),
            "a grant from before the upgrade still holds"
        );

        assert!(
            nac.upgrade_policy().await.unwrap(),
            "an old body is rewritten"
        );
        assert_eq!(
            store.get_policy(NODE_POLICY_ID).await.unwrap().unwrap(),
            create_node_policy(),
            "the stored body is the current one"
        );

        // Every grant survives, and the newly available relation is grantable.
        assert!(nac
            .check_permission(&granted, NodePermission::CollectionPatch)
            .await
            .unwrap());
        assert!(nac
            .check_permission(&owner, NodePermission::CollectionPatch)
            .await
            .unwrap());
        assert!(
            !nac.check_permission(&granted, NodePermission::CollectionCreate)
                .await
                .unwrap(),
            "a permission that did not exist before is not held"
        );
        nac.add_permission_grant(&owner, &granted, NodePermission::CollectionCreate)
            .await
            .unwrap();
        assert!(nac
            .check_permission(&granted, NodePermission::CollectionCreate)
            .await
            .unwrap());

        // A second upgrade writes nothing and keeps every grant.
        let again = NodeACP::new(store.clone());
        again.load().await.unwrap();
        assert!(
            !again.upgrade_policy().await.unwrap(),
            "the current body is left alone"
        );
        assert!(again
            .check_permission(&granted, NodePermission::CollectionCreate)
            .await
            .unwrap());
        assert!(again
            .check_permission(&granted, NodePermission::CollectionPatch)
            .await
            .unwrap());
    })
    .unwrap();
}

/// A body a build stored before the permissions `added`: this build's, with the
/// `collection` resource, less those. It loads, its grants decide as before,
/// and the upgrade rewrites it to this build's body.
fn a_body_without_loads_and_is_upgraded(added: &[NodePermission]) {
    workers::block_on(async {
        let names: Vec<&str> = added.iter().map(NodePermission::as_str).collect();
        let mut before = create_node_policy();
        for resource in &mut before.resources {
            if resource.name != NODE_RESOURCE_NAME {
                continue;
            }
            resource
                .relations
                .retain(|relation| !names.contains(&relation.name.as_str()));
            for relation in &mut resource.relations {
                relation
                    .manages
                    .retain(|managed| !names.contains(&managed.as_str()));
            }
        }
        assert_ne!(before, create_node_policy());

        let store = persistent_store();
        let owner = did("did:key:owner");
        let granted = did("did:key:granted");
        store.store_policy(&before).await.unwrap();
        for (relation, subject) in [
            ("owner", owner.clone()),
            (NodePermission::CollectionPatch.as_str(), granted.clone()),
        ] {
            store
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
                .unwrap();
        }

        let nac = NodeACP::new(store.clone());
        nac.load().await.unwrap();
        assert_eq!(nac.status().await, acp::nac::NacStatus::Enabled);
        assert!(nac
            .check_permission(&granted, NodePermission::CollectionPatch)
            .await
            .unwrap());
        for &permission in added {
            assert!(
                nac.check_permission(&owner, permission).await.unwrap(),
                "the owner holds the new permission {}",
                permission.as_str()
            );
        }

        assert!(nac.upgrade_policy().await.unwrap(), "the body is rewritten");
        assert_eq!(
            store.get_policy(NODE_POLICY_ID).await.unwrap().unwrap(),
            create_node_policy()
        );
        assert!(nac
            .check_permission(&granted, NodePermission::CollectionPatch)
            .await
            .unwrap());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_body_from_before_backup_export_loads_and_is_upgraded() {
    a_body_without_loads_and_is_upgraded(&[
        NodePermission::BackupExport,
        NodePermission::BackupImport,
        NodePermission::BackupStore,
        NodePermission::ViewList,
    ]);
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_body_from_before_list_view_loads_and_is_upgraded() {
    a_body_without_loads_and_is_upgraded(&[NodePermission::ViewList]);
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn a_node_with_nac_never_configured_stores_no_policy_to_upgrade() {
    workers::block_on(async {
        let store = persistent_store();
        let nac = NodeACP::new(store.clone());
        assert!(!nac.upgrade_policy().await.unwrap());
        assert!(
            store.get_policy(NODE_POLICY_ID).await.unwrap().is_none(),
            "an absent body is not replaced with one"
        );
    })
    .unwrap();
}

/// The upgrade leaves a temporarily disabled NAC disabled and keeps the owner
/// it stored: a fresh `NodeACP` loading the upgraded store reads both back.
/// A restart that names another owner is the `defra-node` disk test's case.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn an_upgrade_keeps_a_disabled_status_and_the_stored_owner() {
    workers::block_on(async {
        let store = persistent_store();
        let owner = did("did:key:owner");
        let other = did("did:key:other");
        seeded(store.as_ref(), &owner, &other).await;
        store
            .store_relationship(
                NODE_POLICY_ID,
                &Relationship::with_entity(
                    NODE_RESOURCE_NAME,
                    NODE_OBJECT_ID,
                    "_disabled",
                    owner.clone(),
                ),
            )
            .await
            .unwrap();

        let nac = NodeACP::new(store.clone());
        nac.load().await.unwrap();
        assert_eq!(nac.status().await, acp::nac::NacStatus::DisabledTemporarily);
        assert_eq!(nac.owner().await, Some(owner.clone()));

        assert!(nac.upgrade_policy().await.unwrap());
        // Read back from the store, not the atoms the load above set.
        let reloaded = NodeACP::new(store.clone());
        reloaded.load().await.unwrap();
        assert_eq!(
            reloaded.status().await,
            acp::nac::NacStatus::DisabledTemporarily,
            "the upgrade leaves the stored status alone"
        );
        assert_eq!(
            reloaded.owner().await,
            Some(owner),
            "the upgrade leaves the stored owner alone"
        );
    })
    .unwrap();
}

/// `replace_policy` on the persistent store: an old body is replaced, the
/// relationship tuples are untouched, an equal body writes nothing and an
/// absent key writes nothing.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.policy_upgrade")]
fn replace_policy_replaces_only_a_different_stored_body() {
    workers::block_on(async {
        use zanzibar::Subject;

        let store = persistent_store();
        let policy = Policy::new("a-policy", "one")
            .with_resource(Resource::new("node").with_relation(Relation::direct("owner")));
        let changed = Policy::new("a-policy", "two")
            .with_resource(Resource::new("node").with_relation(Relation::direct("owner")));
        let owner = did("did:key:owner");

        // An absent key is not created.
        assert!(!store.replace_policy(&policy).await.unwrap());
        assert!(store.get_policy("a-policy").await.unwrap().is_none());

        store.store_policy(&policy).await.unwrap();
        store
            .store_relationship(
                "a-policy",
                &Relationship::with_entity("node", "singleton", "owner", owner.clone()),
            )
            .await
            .unwrap();

        // An equal body writes nothing.
        assert!(!store.replace_policy(&policy).await.unwrap());

        // A different body is replaced, and the tuple survives.
        assert!(store.replace_policy(&changed).await.unwrap());
        assert_eq!(
            store.get_policy("a-policy").await.unwrap().unwrap(),
            changed
        );
        assert_eq!(
            store
                .get_relation_subjects("a-policy", "node", "singleton", "owner")
                .await
                .unwrap(),
            vec![Subject::Entity(owner)]
        );
    })
    .unwrap();
}
