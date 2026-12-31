//! Node access control operations, Go's `GetNACStatus`, `DisableNAC`,
//! `ReEnableNAC` and the NAC actor relationships: one entry point per
//! operation, which every edge calls. Each checks the caller's node
//! permission as Go's `checkNodeAccess` does.

mod error;

use std::sync::Arc;

use acp::nac::{NacStatus, NodePermission};
use defra_core::RequestContext;
use identity::Did;

use crate::access::nac::acting_did;
use crate::database::DB;
use crate::error::Error;
use crate::nac::{
    NacCaller, NacChange, NacCollectionLookup, NacCollectionRelation,
    NacCollectionRelationshipRequest, NacRelation, NacRelationshipRequest, NacTarget,
};

pub use error::NodeAcpError;

/// The name Go's node policy gives the relation that manages every other.
const ADMIN_RELATION: &str = "admin";

impl DB {
    /// The node's NAC status, for a caller with `NacStatus`. Go's
    /// `GetNACStatus`, which answers when NAC was never set up too.
    pub async fn nac_status_as(&self, context: &RequestContext) -> crate::Result<NacStatus> {
        self.check_node_access_as(context, NodePermission::NacStatus)
            .await?;
        Ok(match self.nac_manager() {
            Some(nac) => nac.status().await,
            None => NacStatus::NotConfigured,
        })
    }

    /// Turn NAC off, keeping its relationships for a re-enable. Go's
    /// `DisableNAC`: refused when NAC is not set up or already off, then
    /// checked against `NacDisable`, all in the write that turns it off.
    pub async fn disable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        let nac = self.nac_for(context)?;
        Ok(nac
            .disable_as(&self.nac_caller(context))
            .await
            .map_err(NodeAcpError::from)?)
    }

    /// Turn a disabled NAC back on with its relationships. Go's
    /// `ReEnableNAC`: refused when NAC is not set up; checked against
    /// `NacReEnable` in the stored relationships even while NAC is off; then
    /// refused when NAC is already on, all in the write that turns it on.
    pub async fn re_enable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        let nac = self.nac_for(context)?;
        Ok(nac
            .re_enable_as(&self.nac_caller(context))
            .await
            .map_err(NodeAcpError::from)?)
    }

    /// Give `target_actor` (a DID, or `*` for everyone) `relation` on the
    /// node, the caller asking. Go's `AddNACActorRelationship`; whether the
    /// relationship existed already.
    pub async fn add_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        Ok(self
            .change_nac_relationship(context, NacChange::Add, relation, target_actor)
            .await?)
    }

    /// Take `relation` on the node from `target_actor`, the caller asking.
    /// Go's `DeleteNACActorRelationship`; whether the relationship was
    /// there. A target that is not a DID holds no relationship, so Go's ACP
    /// engine finds none for it rather than refusing it; an empty target is
    /// refused, as Go refuses it.
    pub async fn delete_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        Ok(self
            .change_nac_relationship(context, NacChange::Remove, relation, target_actor)
            .await?)
    }

    /// Grant `relation` (`reader` only) on `collection` to `target_actor` (a
    /// named DID), asked by the caller `context` names. Decided and written in
    /// one engine-retried transaction with the collection lookup and authority
    /// check; returns whether the relationship existed already.
    pub async fn add_nac_collection_relationship_as(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        Ok(self
            .change_nac_collection_relationship(
                context,
                NacChange::Add,
                collection,
                relation,
                target_actor,
            )
            .await?)
    }

    /// Revoke `relation` (`reader` only) on `collection` from `target_actor`
    /// (a named DID), asked by the caller `context` names. Decided and written
    /// in one engine-retried transaction with the collection lookup and
    /// authority check; returns whether the relationship was found and removed.
    pub async fn delete_nac_collection_relationship_as(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        Ok(self
            .change_nac_collection_relationship(
                context,
                NacChange::Remove,
                collection,
                relation,
                target_actor,
            )
            .await?)
    }

    /// Every way `subject` (a DID) holds each node permission, for a caller
    /// who is `subject`, an admin, or holds `NacStatus`. The caller needs an
    /// identity; a refusal is Go's `not authorized` for `NacStatus`.
    pub async fn explain_nac_subject_as(
        &self,
        context: &RequestContext,
        subject: &str,
    ) -> crate::Result<Vec<acp::nac::PermissionProvenance>> {
        let nac = self.nac_for(context)?;
        self.require_node_acp(context).await?;
        if nac.status().await == NacStatus::NotConfigured {
            return Err(NodeAcpError::NotConfigured.into());
        }
        let requestor = acting_did(context).ok_or(NodeAcpError::RequiresIdentity)?;
        let subject = Did::new(subject).map_err(|_| NodeAcpError::InvalidActor)?;
        if subject.is_wildcard() {
            return Err(NodeAcpError::InvalidActor.into());
        }
        nac.explain_subject(&self.nac_caller(context), &requestor, &subject)
            .await
            .map_err(|error| match error {
                crate::Error::Nac(crate::nac::Error::PermissionDenied) => Error::NotAuthorized {
                    permission: NodePermission::NacStatus.as_str().to_owned(),
                },
                other => NodeAcpError::from(other).into(),
            })
    }

    /// The manager serving `context`, or why it cannot: a request that
    /// requires node access control is told that rather than that it was never
    /// set up.
    fn nac_for(
        &self,
        context: &RequestContext,
    ) -> crate::Result<std::sync::Arc<dyn crate::NacManagerApi>> {
        match self.nac_manager() {
            Some(nac) => Ok(nac),
            None => {
                self.allowed_while_off(context)?;
                Err(NodeAcpError::NotConfigured.into())
            }
        }
    }

    /// Who asks in `context`, with the node's own identity beside it.
    fn nac_caller(&self, context: &RequestContext) -> NacCaller {
        NacCaller {
            identity: acting_did(context),
            node: self.node_did(),
            refused_while_off: self.refused_while_off(context),
        }
    }

    /// Make `change` of `relation` for `target_actor`. The relation and the
    /// target are only parsed here; every check, in Go's order, runs in the
    /// write that makes the change.
    async fn change_nac_relationship(
        &self,
        context: &RequestContext,
        change: NacChange,
        relation: &str,
        target_actor: &str,
    ) -> Result<bool, NodeAcpError> {
        let nac = self.nac_for(context)?;
        let request = NacRelationshipRequest {
            change,
            relation: match relation {
                ADMIN_RELATION => Some(NacRelation::Admin),
                other => NodePermission::parse(other).map(NacRelation::Permission),
            },
            target: NacTarget::parse(target_actor),
        };
        let permission = match change {
            NacChange::Add => NodePermission::NacRelationAdd,
            NacChange::Remove => NodePermission::NacRelationDelete,
        };
        nac.change_relationship_as(&self.nac_caller(context), &request)
            .await
            .map_err(|error| refused(error, permission))
    }

    /// Resolve `collection`, verify caller authority and input validity in
    /// `NacManager::decide_relationship`'s order, and write the collection
    /// `reader` tuple in one engine-retried database transaction.
    async fn change_nac_collection_relationship(
        self: &Arc<Self>,
        context: &RequestContext,
        change: NacChange,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> Result<bool, NodeAcpError> {
        let db = Arc::clone(self);
        let context = context.clone();
        let collection = collection.to_owned();
        let relation = relation.to_owned();
        let target_actor = target_actor.to_owned();
        self.transact_db_or_end::<bool, NodeAcpError, _>(move |txn| {
            let (db, context, collection, relation, target_actor) = (
                Arc::clone(&db),
                context.clone(),
                collection.clone(),
                relation.clone(),
                target_actor.clone(),
            );
            Box::pin(async move {
                db.change_nac_collection_relationship_with_txn(
                    txn,
                    &context,
                    change,
                    &collection,
                    &relation,
                    &target_actor,
                )
                .await
            })
        })
        .await
    }

    /// Resolve `collection`, verify caller authority and input validity in
    /// `NacManager::decide_relationship`'s order, and write the collection
    /// `reader` tuple inside `txn` (either an engine-retried autocommit
    /// attempt or a caller's explicit transaction).
    pub(crate) async fn change_nac_collection_relationship_with_txn(
        &self,
        txn: &crate::txn::DbTxn,
        context: &RequestContext,
        change: NacChange,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> Result<bool, NodeAcpError> {
        let nac = self.nac_for(context)?;
        let caller = self.nac_caller(context);
        let request = NacCollectionRelationshipRequest {
            change,
            collection: collection.to_owned(),
            relation: NacCollectionRelation::parse(relation),
            target: NacTarget::parse(target_actor),
        };
        let permission = match change {
            NacChange::Add => NodePermission::NacRelationAdd,
            NacChange::Remove => NodePermission::NacRelationDelete,
        };
        // A definition that fails to decode still leaves the collection ID in
        // its name and version indexes, which is what its owner relation is
        // stored on, so the owner can be recognised without the definition.
        // Only a caller with an identity can be its owner (or a node admin,
        // whose authority is checked before the collection), and an anonymous
        // caller is refused before the ID is read, so it never pays for the
        // index scan that finds it.
        let collection_lookup = if request.collection.is_empty() {
            NacCollectionLookup::Missing
        } else {
            match txn.get_collection(&request.collection).await {
                Ok(Some(collection)) => {
                    NacCollectionLookup::Found(collection.collection_id().to_owned())
                }
                Ok(None) => NacCollectionLookup::Missing,
                Err(error) => NacCollectionLookup::Unreadable {
                    error,
                    object_id: match caller.identity {
                        Some(_) => txn.collection_id_from_indexes(&request.collection).await,
                        None => Ok(None),
                    },
                },
            }
        };
        let acpstore = txn.acpstore().map_err(NodeAcpError::from)?;
        let (existed_or_found, object_id) = match nac
            .change_collection_relationship_in_txn(acpstore, &caller, &request, collection_lookup)
            .await
            .map_err(|error| refused(error, permission))?
        {
            Some(result) => result,
            None => {
                let status = nac.status().await;
                if status != NacStatus::Enabled {
                    self.allowed_while_off(context)?;
                }
                return Err(match status {
                    NacStatus::NotConfigured => NodeAcpError::NotConfigured,
                    NacStatus::DisabledTemporarily => NodeAcpError::AcpNotAvailable,
                    _ => NodeAcpError::Nac(crate::nac::Error::UnboundTransaction {
                        operation: "changes a collection relationship",
                    }),
                });
            }
        };

        // Emit audit events only when the enclosing transaction commits so
        // retried, aborted, or discarded attempts never log phantom grants or
        // revokes.
        let requestor = acting_did(context);
        let target_actor = target_actor.to_owned();
        match change {
            NacChange::Add if !existed_or_found => {
                txn.on_commit(storage::corekv::OnCommit::Ordered(Box::new(move || {
                    tracing::info!(
                        target: "nac::audit",
                        event = "collection_reader_granted",
                        requestor = ?requestor,
                        collection = %object_id,
                        target = %target_actor,
                        "Collection reader relationship granted"
                    );
                })))
                .map_err(NodeAcpError::from)?;
            }
            NacChange::Remove if existed_or_found => {
                txn.on_commit(storage::corekv::OnCommit::Ordered(Box::new(move || {
                    tracing::info!(
                        target: "nac::audit",
                        event = "collection_reader_revoked",
                        requestor = ?requestor,
                        collection = %object_id,
                        target = %target_actor,
                        "Collection reader relationship revoked"
                    );
                })))
                .map_err(NodeAcpError::from)?;
            }
            _ => {}
        }

        Ok(existed_or_found)
    }
}

/// A NAC manager failure, as Go's `not authorized to perform operation`
/// when the manager refused the caller (it manages no such relation).
fn refused(error: crate::Error, permission: NodePermission) -> NodeAcpError {
    match error {
        crate::Error::Nac(crate::nac::Error::NotOwner { .. }) => Error::NotAuthorized {
            permission: permission.as_str().to_owned(),
        }
        .into(),
        other => other.into(),
    }
}
