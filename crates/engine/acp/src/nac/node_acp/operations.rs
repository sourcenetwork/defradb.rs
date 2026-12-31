//! NAC permission checking and relationship management operations.

use identity::Did;

use super::{NacStatus, NodeACP, NODE_OBJECT_ID};
use crate::error::{Error, Result};
use crate::nac::delegation::{DelegationFacts, NacRelation};
use crate::nac::permission::NodePermission;
use crate::nac::policy::{
    ADMIN_RELATION, COLLECTION_OWNER_RELATION, COLLECTION_READER_RELATION,
    COLLECTION_RESOURCE_NAME, NODE_POLICY_ID, NODE_RESOURCE_NAME,
};
use zanzibar::{Relationship, Subject, ZanzibarStore};

/// Tries the ownership-clearing revoke gets, the first included: the engine's
/// default retry budget, so a lost commit is re-run like any other write.
fn revoke_attempts() -> u32 {
    storage::corekv::engine_retry_options(storage::corekv::DEFAULT_MAX_TXN_RETRIES).max_attempts
}

/// The outcomes of checking `permissions` while NAC is not enabled.
fn all_granted(permissions: &[NodePermission]) -> Vec<Result<bool>> {
    permissions.iter().map(|_| Ok(true)).collect()
}

/// Who a node relationship change names.
#[derive(Debug, Clone, Copy)]
pub(super) enum ChangeSubject<'a> {
    /// One DID, or everyone when it is the wildcard.
    Actor(&'a Did),
    /// The members of a named source.
    Source,
}

impl NodeACP {
    /// The one authority gate for every node relationship change: direct
    /// admin and permission grants and source edges, added or deleted.
    /// Admins pass as before; anyone else passes only under the
    /// held-bounded delegate rule ([`DelegationFacts::admits`]).
    pub(super) async fn authorize_change(
        &self,
        requestor: &Did,
        relation: NacRelation,
        subject: ChangeSubject<'_>,
        delete: bool,
        operation: &str,
    ) -> Result<()> {
        if self.is_admin(requestor).await? {
            return Ok(());
        }
        let facts = match relation {
            NacRelation::Admin => DelegationFacts {
                requestor_admin: false,
                relation,
                holds_operation: false,
                holds_permission: false,
                wildcard_subject: false,
                privileged_subject: false,
                delete,
            },
            NacRelation::Permission(permission) => {
                let operation_permission = if delete {
                    NodePermission::NacRelationDelete
                } else {
                    NodePermission::NacRelationAdd
                };
                let (wildcard_subject, privileged_subject) = match subject {
                    ChangeSubject::Actor(did) if did.is_wildcard() => (true, true),
                    ChangeSubject::Actor(did) => (false, self.is_admin(did).await?),
                    ChangeSubject::Source => (false, false),
                };
                DelegationFacts {
                    requestor_admin: false,
                    relation,
                    holds_operation: self
                        .check_permission(requestor, operation_permission)
                        .await?,
                    holds_permission: self.check_permission(requestor, permission).await?,
                    wildcard_subject,
                    privileged_subject,
                    delete,
                }
            }
        };
        if facts.admits() {
            tracing::info!(
                target: "nac::audit",
                event = "delegated_change",
                requestor = %requestor,
                relation = %relation.as_str(),
                delete,
                "NAC relationship change admitted for a delegate"
            );
            return Ok(());
        }
        Err(Error::NotOwner {
            operation: operation.into(),
        })
    }

    /// Check if an identity has a specific node permission.
    ///
    /// Returns `true` if:
    /// - NAC is not enabled (all operations allowed)
    /// - The identity has the required permission (via owner or admin)
    pub async fn check_permission(
        &self,
        identity: &Did,
        permission: NodePermission,
    ) -> Result<bool> {
        if *self.status.load() != NacStatus::Enabled {
            return Ok(true);
        }
        let granted = self
            .engine
            .snapshot()
            .check(
                NODE_POLICY_ID,
                NODE_RESOURCE_NAME,
                NODE_OBJECT_ID,
                permission.as_str(),
                identity,
            )
            .await?;
        audit(identity, permission, granted);
        Ok(granted)
    }

    /// Check `permissions` in order on the node object, in one call with one
    /// result cache and a work budget per permission, up to and including the
    /// first the identity does not hold or whose check fails: one outcome per
    /// permission checked. NAC that is not enabled grants them all.
    pub async fn check_in_order(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> Vec<Result<bool>> {
        self.check_in_order_while_enabled(identity, permissions)
            .await
            .unwrap_or_else(|| all_granted(permissions))
    }

    /// [`Self::check_in_order`] while NAC is enabled, `None` while it is not.
    /// One read of the status answers both, so a status change during the call
    /// never reads as a grant.
    pub async fn check_in_order_while_enabled(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> Option<Vec<Result<bool>>> {
        self.check_resource_in_order(NODE_RESOURCE_NAME, NODE_OBJECT_ID, identity, permissions)
            .await
    }

    /// Check collection-scoped `permissions` in order on `collection:<collection_id>`,
    /// in one evaluation with one result cache and a work budget per permission.
    ///
    /// Each permission on the `collection` resource puts the fixed-target arrow
    /// to `node#perm` first (`create_collection_resource`), so an identity
    /// holding a node-wide grant short-circuits without reading any collection
    /// relationship; otherwise the collection's own `owner` (and `reader` for
    /// reads) decides. NAC that is not enabled grants them all.
    pub async fn check_collection_in_order(
        &self,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> Vec<Result<bool>> {
        self.check_collection_in_order_while_enabled(collection_id, identity, permissions)
            .await
            .unwrap_or_else(|| all_granted(permissions))
    }

    /// [`Self::check_collection_in_order`] while NAC is enabled, `None` while
    /// it is not, both from one read of the status.
    pub async fn check_collection_in_order_while_enabled(
        &self,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> Option<Vec<Result<bool>>> {
        self.check_resource_in_order(
            COLLECTION_RESOURCE_NAME,
            collection_id,
            identity,
            permissions,
        )
        .await
    }

    /// `None` when NAC is not enabled.
    async fn check_resource_in_order(
        &self,
        resource: &str,
        object_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> Option<Vec<Result<bool>>> {
        if *self.status.load() != NacStatus::Enabled {
            return None;
        }
        let outcomes = self
            .engine
            .snapshot()
            .check_in_order(
                NODE_POLICY_ID,
                resource,
                object_id,
                permissions.iter().map(NodePermission::as_str),
                identity,
            )
            .await;
        Some(
            permissions
                .iter()
                .zip(outcomes)
                .map(|(&permission, outcome)| {
                    if let Ok(granted) = outcome {
                        audit(identity, permission, granted);
                    }
                    outcome.map_err(Into::into)
                })
                .collect(),
        )
    }

    /// Whether `identity` holds any one of `permissions` on the node, in one
    /// evaluation with one result cache and a fresh work budget per
    /// permission, stopping at the first it holds. NAC that is not enabled
    /// grants them all, so `true` answers an empty list too.
    pub async fn check_any(&self, identity: &Did, permissions: &[NodePermission]) -> Result<bool> {
        if *self.status.load() != NacStatus::Enabled {
            return Ok(true);
        }
        let granted = self
            .engine
            .snapshot()
            .check_any(
                NODE_POLICY_ID,
                NODE_RESOURCE_NAME,
                NODE_OBJECT_ID,
                permissions.iter().map(NodePermission::as_str),
                identity,
            )
            .await?;
        if granted {
            // The engine does not say which permission matched, and auditing
            // every one would record a grant the caller does not hold: one
            // event names the set the check accepted.
            tracing::info!(
                target: "nac::audit",
                event = "permission_granted",
                identity = %identity,
                permissions = ?permissions,
                "NAC holds one of the requested permissions"
            );
        } else {
            tracing::info!(
                target: "nac::audit",
                event = "permission_denied",
                identity = %identity,
                permissions = ?permissions,
                "NAC holds none of the requested permissions"
            );
        }
        Ok(granted)
    }

    /// Whether `identity` holds `permission` in the stored relationships,
    /// whatever the current status: the owner holds every permission. Go
    /// checks re-enabling this way while NAC is disabled.
    pub async fn check_permission_persisted(
        &self,
        identity: &Did,
        permission: NodePermission,
    ) -> Result<bool> {
        self.holds_persisted(identity, permission.as_str()).await
    }

    /// Whether `identity` is the owner or holds `relation` in the stored
    /// relationships, whatever the current status.
    async fn holds_persisted(&self, identity: &Did, relation: &str) -> Result<bool> {
        if self.is_owner(identity).await {
            return Ok(true);
        }
        let engine = self.engine.snapshot();
        Ok(engine
            .check(
                NODE_POLICY_ID,
                NODE_RESOURCE_NAME,
                NODE_OBJECT_ID,
                relation,
                identity,
            )
            .await?)
    }

    /// Check if an identity is the owner.
    pub async fn is_owner(&self, identity: &Did) -> bool {
        match self.owner.load() {
            Some(owner) => *owner == *identity,
            None => false,
        }
    }

    /// Check if an identity is an admin (owner or has admin relation).
    pub async fn is_admin(&self, identity: &Did) -> Result<bool> {
        let status = *self.status.load();
        if status != NacStatus::Enabled {
            return Ok(true); // Everyone is admin when NAC is disabled
        }

        self.is_admin_persisted(identity).await
    }

    /// Check if an identity is an admin based on stored relationships.
    ///
    /// Unlike `is_admin()`, this checks the actual stored relationships
    /// regardless of the current NAC status. Used for operations like
    /// `re_enable` where we need to verify admin access even when NAC
    /// is temporarily disabled.
    pub async fn is_admin_persisted(&self, identity: &Did) -> Result<bool> {
        self.holds_persisted(identity, ADMIN_RELATION).await
    }

    /// Add an admin relationship.
    ///
    /// Only the owner or existing admins can add new admins; a delegate never can.
    /// Write operations are blocked when NAC is disabled to prevent privilege escalation.
    pub async fn add_admin(&self, requestor: &Did, target: &Did) -> Result<bool> {
        // Block write operations when disabled to prevent privilege escalation
        let status = *self.status.load();
        if status == NacStatus::DisabledTemporarily {
            return Err(Error::InvalidPolicy(
                "cannot modify relationships while NAC is disabled - re-enable NAC first".into(),
            ));
        }

        self.authorize_change(
            requestor,
            NacRelation::Admin,
            ChangeSubject::Actor(target),
            false,
            "add admin",
        )
        .await?;

        // Convert target DID to appropriate Subject (wildcard "*" -> Subject::Wildcard)
        let target_subject = if target.is_wildcard() {
            Subject::Wildcard
        } else {
            Subject::Entity(target.clone())
        };

        // Check if already admin
        let is_already_admin = self.is_admin(target).await?;
        if is_already_admin && !self.is_owner(target).await {
            // Target is already a direct admin
            let has_direct = self
                .store
                .has_relationship(
                    NODE_POLICY_ID,
                    NODE_RESOURCE_NAME,
                    NODE_OBJECT_ID,
                    ADMIN_RELATION,
                    &target_subject,
                )
                .await?;
            if has_direct {
                return Ok(false); // Already exists
            }
        }

        // Store admin relationship
        let admin_rel = Relationship::new(
            NODE_RESOURCE_NAME,
            NODE_OBJECT_ID,
            ADMIN_RELATION,
            target_subject,
        );
        self.store
            .store_relationship(NODE_POLICY_ID, &admin_rel)
            .await?;

        tracing::info!(
            target: "nac::audit",
            event = "admin_added",
            requestor = %requestor,
            target = %target,
            "NAC admin relationship added"
        );

        Ok(true)
    }

    /// Remove an admin relationship.
    ///
    /// Only the owner or existing admins can remove admins.
    /// The owner cannot be removed.
    /// Write operations are blocked when NAC is disabled to prevent privilege escalation.
    ///
    /// The `admin` delete and the removal of the `owner` relations it implies
    /// are one write: both land together or neither does. On a store that owns
    /// its scopes the try runs there and re-runs on what committed when its
    /// commit loses, so a collection added or deleted between the scan and the
    /// commit is re-read rather than missed; a store already bound to a
    /// caller's transaction writes through it, where the caller's own
    /// transaction is the unit.
    pub async fn remove_admin(&self, requestor: &Did, target: &Did) -> Result<bool> {
        // Block write operations when disabled to prevent privilege escalation
        if *self.status.load() == NacStatus::DisabledTemporarily {
            return Err(Error::InvalidPolicy(
                "cannot modify relationships while NAC is disabled - re-enable NAC first".into(),
            ));
        }

        let asked = (requestor.clone(), target.clone());
        let attempt = move |store: std::sync::Arc<dyn ZanzibarStore>| {
            let (requestor, target) = asked.clone();
            async move {
                // Decide inside the scope that writes: the authority read and
                // the delete commit together, so a change that commits first
                // is re-decided instead of missed. The scope's node access
                // control loads its own policy snapshot from the store, as
                // every other retried write does.
                let scoped = NodeACP::new(store);
                scoped.load().await?;
                if scoped.status().await == NacStatus::DisabledTemporarily {
                    return Err(Error::InvalidPolicy(
                        "cannot modify relationships while NAC is disabled - re-enable NAC first"
                            .into(),
                    ));
                }
                if scoped.is_owner(&target).await {
                    return Err(Error::InvalidRelation(
                        "cannot remove owner's admin access".into(),
                    ));
                }
                scoped
                    .authorize_change(
                        &requestor,
                        NacRelation::Admin,
                        ChangeSubject::Actor(&target),
                        true,
                        "remove admin",
                    )
                    .await?;
                scoped.remove_admin_in_write(&target).await
            }
        };

        let outcome = self
            .transact::<bool, Error, _, _>(revoke_attempts(), attempt)
            .await?;
        let deleted = match outcome {
            Some(Ok(deleted)) => deleted,
            Some(Err(refusal)) => return Err(refusal),
            // No scopes of its own: the store is a caller's transaction, which
            // is already the write unit, so write and decide there.
            None => self.remove_admin_direct(requestor, target).await?,
        };

        if deleted {
            tracing::info!(
                target: "nac::audit",
                event = "admin_removed",
                requestor = %requestor,
                target = %target,
                "NAC admin relationship removed"
            );
        }
        Ok(deleted)
    }

    /// The checks and the write, on the store this node access control is
    /// bound to: the fallback for a store that is already a caller's
    /// transaction. Ownership does not outlive the node `admin` relation, so
    /// the same write removes the `owner` relation this DID holds on every
    /// collection, leaving its other collection relations.
    async fn remove_admin_direct(&self, requestor: &Did, target: &Did) -> Result<bool> {
        if self.is_owner(target).await {
            return Err(Error::InvalidRelation(
                "cannot remove owner's admin access".into(),
            ));
        }
        self.authorize_change(
            requestor,
            NacRelation::Admin,
            ChangeSubject::Actor(target),
            true,
            "remove admin",
        )
        .await?;
        self.remove_admin_in_write(target).await
    }

    /// Deletes the target's node `admin` tuple and, when that tuple was there,
    /// the `owner` tuple it holds on every collection — in the store this node
    /// access control is bound to, so on a scope they are one write.
    async fn remove_admin_in_write(&self, target: &Did) -> Result<bool> {
        // Convert target DID to appropriate Subject (wildcard "*" -> Subject::Wildcard)
        let target_subject = if target.is_wildcard() {
            Subject::Wildcard
        } else {
            Subject::Entity(target.clone())
        };

        // Delete admin relationship
        let admin_rel = Relationship::new(
            NODE_RESOURCE_NAME,
            NODE_OBJECT_ID,
            ADMIN_RELATION,
            target_subject,
        );
        let deleted = self
            .store
            .delete_relationship(NODE_POLICY_ID, &admin_rel)
            .await?;

        if deleted {
            self.clear_collection_ownership(target).await?;
        }
        Ok(deleted)
    }

    /// Add a direct permission grant to an identity.
    ///
    /// This is for granting individual permissions rather than full admin access.
    /// An admin grants any permission; a delegate only under
    /// [`DelegationFacts::admits`].
    /// Write operations are blocked when NAC is disabled to prevent privilege escalation.
    pub async fn add_permission_grant(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> Result<bool> {
        // Block write operations when disabled to prevent privilege escalation
        let status = *self.status.load();
        if status == NacStatus::DisabledTemporarily {
            return Err(Error::InvalidPolicy(
                "cannot modify relationships while NAC is disabled - re-enable NAC first".into(),
            ));
        }

        self.authorize_change(
            requestor,
            NacRelation::Permission(permission),
            ChangeSubject::Actor(target),
            false,
            "grant permission",
        )
        .await?;

        // Convert target DID to appropriate Subject (wildcard "*" -> Subject::Wildcard)
        let target_subject = if target.is_wildcard() {
            Subject::Wildcard
        } else {
            Subject::Entity(target.clone())
        };

        // Store direct relation for the permission
        let rel = Relationship::new(
            NODE_RESOURCE_NAME,
            NODE_OBJECT_ID,
            permission.as_str(),
            target_subject.clone(),
        );

        // Check if already exists
        let exists = self
            .store
            .has_relationship(
                NODE_POLICY_ID,
                NODE_RESOURCE_NAME,
                NODE_OBJECT_ID,
                permission.as_str(),
                &target_subject,
            )
            .await?;

        if exists {
            return Ok(false);
        }

        self.store.store_relationship(NODE_POLICY_ID, &rel).await?;

        tracing::info!(
            target: "nac::audit",
            event = "permission_granted",
            requestor = %requestor,
            target = %target,
            permission = %permission,
            "NAC permission granted"
        );

        Ok(true)
    }

    /// Remove a direct permission grant from an identity.
    ///
    /// An admin revokes any grant; a delegate only under
    /// [`DelegationFacts::admits`]. Grants carry no provenance, so a delegate
    /// holding the permission may revoke another grantor's grant of it.
    ///
    /// Write operations are blocked when NAC is disabled to prevent privilege escalation.
    pub async fn remove_permission_grant(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> Result<bool> {
        // Block write operations when disabled to prevent privilege escalation
        let status = *self.status.load();
        if status == NacStatus::DisabledTemporarily {
            return Err(Error::InvalidPolicy(
                "cannot modify relationships while NAC is disabled - re-enable NAC first".into(),
            ));
        }

        self.authorize_change(
            requestor,
            NacRelation::Permission(permission),
            ChangeSubject::Actor(target),
            true,
            "revoke permission",
        )
        .await?;

        let target_subject = if target.is_wildcard() {
            Subject::Wildcard
        } else {
            Subject::Entity(target.clone())
        };
        let rel = Relationship::new(
            NODE_RESOURCE_NAME,
            NODE_OBJECT_ID,
            permission.as_str(),
            target_subject,
        );
        let deleted = self.store.delete_relationship(NODE_POLICY_ID, &rel).await?;

        if deleted {
            tracing::info!(
                target: "nac::audit",
                event = "permission_revoked",
                requestor = %requestor,
                target = %target,
                permission = %permission,
                "NAC permission revoked"
            );
        }

        Ok(deleted)
    }
}

/// Record a node permission decision in the NAC audit log.
fn audit(identity: &Did, permission: NodePermission, granted: bool) {
    if granted {
        tracing::debug!(
            target: "nac::audit",
            event = "permission_granted",
            identity = %identity,
            permission = %permission,
            "NAC permission granted"
        );
    } else {
        tracing::info!(
            target: "nac::audit",
            event = "permission_denied",
            identity = %identity,
            permission = %permission,
            "NAC permission denied"
        );
    }
}

/// A collection's own access-control object: its `owner` tuple written when
/// the collection is added, every relation removed when the collection is
/// deleted, and the ownership a revoked node admin loses.
///
/// Model: `proofs/tla/CollectionOwnership.tla` (`INV_OwnerMatchesCreator`,
/// `INV_AdminRevokeClearsOwner`).
impl NodeACP {
    /// Record `owner` as the collection `object_id`'s `owner`, in the store
    /// this node access control is bound to. The collection's object is its
    /// stable collection ID.
    pub async fn record_collection_owner(&self, object_id: &str, owner: &Did) -> Result<()> {
        let rel = Relationship::with_entity(
            COLLECTION_RESOURCE_NAME,
            object_id,
            COLLECTION_OWNER_RELATION,
            owner.clone(),
        );
        self.store.store_relationship(NODE_POLICY_ID, &rel).await?;
        tracing::info!(
            target: "nac::audit",
            event = "collection_owner_recorded",
            collection = %object_id,
            owner = %owner,
            "Collection ownership recorded"
        );
        Ok(())
    }

    /// Remove every relationship on the collection `object_id` (`owner` and
    /// `reader`), in the store this node access
    /// control is bound to.
    pub async fn clear_collection_relations(&self, object_id: &str) -> Result<()> {
        self.store
            .delete_object_relationships(NODE_POLICY_ID, COLLECTION_RESOURCE_NAME, object_id)
            .await?;
        tracing::info!(
            target: "nac::audit",
            event = "collection_relations_cleared",
            collection = %object_id,
            "Collection relations removed with the collection"
        );
        Ok(())
    }

    /// Remove every `owner` relationship `subject` holds on any collection,
    /// leaving its `reader` relationships in place.
    /// The scan decides the set it removes, so a store that serves concurrent
    /// writers validates it: a collection whose owner tuple lands in the scan
    /// after this snapshot aborts the revoke.
    pub async fn clear_collection_ownership(&self, subject: &Did) -> Result<usize> {
        let owned = self
            .store
            .objects_with_relation_subject(
                NODE_POLICY_ID,
                COLLECTION_RESOURCE_NAME,
                COLLECTION_OWNER_RELATION,
                &Subject::Entity(subject.clone()),
            )
            .await?;
        for object_id in &owned {
            let rel = Relationship::with_entity(
                COLLECTION_RESOURCE_NAME,
                object_id.clone(),
                COLLECTION_OWNER_RELATION,
                subject.clone(),
            );
            self.store.delete_relationship(NODE_POLICY_ID, &rel).await?;
        }
        if !owned.is_empty() {
            tracing::info!(
                target: "nac::audit",
                event = "collection_ownership_cleared",
                subject = %subject,
                collections = owned.len(),
                "Collection ownership removed with the node admin relation"
            );
        }
        Ok(owned.len())
    }

    /// Whether `identity` holds the `owner` relation on collection `object_id`.
    /// The wildcard never owns a collection.
    pub async fn is_collection_owner(&self, object_id: &str, identity: &Did) -> Result<bool> {
        if identity.is_wildcard() {
            return Ok(false);
        }
        Ok(self
            .store
            .has_relationship(
                NODE_POLICY_ID,
                COLLECTION_RESOURCE_NAME,
                object_id,
                COLLECTION_OWNER_RELATION,
                &Subject::Entity(identity.clone()),
            )
            .await?)
    }

    /// Write a collection `reader` tuple on the store this `NodeACP` is bound
    /// to, assuming the caller has already authorized the change in the same
    /// transaction. Returns `true` when newly added and `false` when it
    /// already existed.
    pub async fn store_collection_reader_in_write(
        &self,
        object_id: &str,
        target: &Did,
    ) -> Result<bool> {
        let subject = Subject::Entity(target.clone());
        let exists = self
            .store
            .has_relationship(
                NODE_POLICY_ID,
                COLLECTION_RESOURCE_NAME,
                object_id,
                COLLECTION_READER_RELATION,
                &subject,
            )
            .await?;
        if exists {
            return Ok(false);
        }

        let rel = Relationship::new(
            COLLECTION_RESOURCE_NAME,
            object_id,
            COLLECTION_READER_RELATION,
            subject,
        );
        self.store.store_relationship(NODE_POLICY_ID, &rel).await?;
        Ok(true)
    }

    /// Delete a collection `reader` tuple on the store this `NodeACP` is bound
    /// to, assuming the caller has already authorized the change in the same
    /// transaction. Returns `true` when the relationship was present and
    /// removed.
    pub async fn delete_collection_reader_in_write(
        &self,
        object_id: &str,
        target: &Did,
    ) -> Result<bool> {
        let rel = Relationship::with_entity(
            COLLECTION_RESOURCE_NAME,
            object_id,
            COLLECTION_READER_RELATION,
            target.clone(),
        );
        Ok(self.store.delete_relationship(NODE_POLICY_ID, &rel).await?)
    }
}
