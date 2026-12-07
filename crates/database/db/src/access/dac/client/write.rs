//! One relationship change's policy checks and write, over a transaction
//! context supplied by an explicit turn or an engine-retried attempt. A change
//! owed to a provider that cannot join the transaction stages the authority
//! prepared for it between turns (`RelationshipAuthorityRequest`), never one
//! the turn itself fetches.

use std::sync::Arc;

use identity::Did;
use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use query::txn::TransactionContext;
use storage::corekv::{OnCommit, Store};

use super::in_txn::NodeAdmin;
use super::settle::{publish_document_update, settle_owed_changes};
use super::{ChangeKind, DocRelationship, DocumentRelationships, RelationshipChange, Result};

/// The authority a transaction owes a provider for one relationship change,
/// prepared outside the transaction that stages it.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct RelationshipAuthorityRequest {
    actor: Did,
    subject: acp::Subject,
    policy_id: String,
    resource: String,
    object: String,
    relation: String,
    managers: Vec<String>,
    op: acp::OwedOp,
}

impl RelationshipAuthorityRequest {
    pub(super) fn stage(&self, txn: u64) -> acp::StageRelationship<'_> {
        acp::StageRelationship {
            txn: Some(txn),
            actor: &self.actor,
            subject: self.subject.clone(),
            policy_id: &self.policy_id,
            resource: &self.resource,
            object: &self.object,
            relation: &self.relation,
            managing_relations: &self.managers,
            op: self.op,
        }
    }

    pub(super) fn prepared_input(&self) -> Result<PreparedInputRequest> {
        let bytes = serde_json::to_vec(self).map_err(|error| {
            query::QueryError::execution(format!(
                "could not prepare relationship authority: {error}"
            ))
        })?;
        Ok(PreparedInputRequest::new(
            PreparedInputKind::RelationshipAcp,
            bytes,
        ))
    }
}

pub(super) struct RelationshipWrite<S>
where
    S: Store + 'static,
{
    relationships: DocumentRelationships<S>,
    /// The provider this change decides through. One bound instance serves
    /// both the authority prepared between turns and the outbox the turn
    /// stages into: staging takes only an authority of its own provider.
    provider: Arc<dyn acp::DocumentACP>,
    identity: String,
    collection: String,
    doc_id: String,
    relation: String,
    target: String,
    delete: bool,
    node_admin: NodeAdmin,
}

impl<S> DocumentRelationships<S>
where
    S: Store + 'static,
{
    pub(super) fn write(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
        identity: &str,
        relationship: DocRelationship<'_>,
        delete: bool,
        node_admin: NodeAdmin,
    ) -> Result<RelationshipWrite<S>> {
        Ok(RelationshipWrite {
            relationships: self.clone(),
            provider,
            identity: identity.to_owned(),
            collection: relationship.collection.to_owned(),
            doc_id: relationship.doc_id.to_owned(),
            relation: relationship.relation.to_owned(),
            target: relationship.target.to_owned(),
            delete,
            node_admin,
        })
    }
}

impl<S> RelationshipWrite<S>
where
    S: Store + 'static,
{
    /// `staged_by` is the transaction's route, for a change it stages; `inputs`
    /// carries the authority prepared for that change between turns.
    pub(super) async fn run(
        &self,
        ctx: &dyn TransactionContext,
        staged_by: Option<u64>,
        inputs: Option<&PreparedInputMemo>,
    ) -> Result<RelationshipChange> {
        let Self {
            relationships,
            provider,
            identity,
            collection,
            doc_id,
            relation,
            target,
            delete,
            node_admin,
        } = self;
        let change = ChangeKind::of(*delete);
        let fetcher = ctx.doc_fetcher();
        let (actor, resolved) = relationships
            .requestor_in_txn(
                fetcher.as_ref(),
                change,
                identity,
                collection,
                [doc_id, relation, target],
            )
            .await?;
        let wrap = change.wrap();
        let unbound = Arc::clone(&relationships.provider);
        let database = Arc::clone(relationships.registry.db());
        let Some(acp) = fetcher.transaction_acp(Arc::clone(provider)).await? else {
            // A provider that cannot join the transaction is owed the change
            // by it. Its authority was prepared outside this turn; the change
            // is recorded from that answer, or the turn reruns with it.
            let staged_by = staged_by.ok_or_else(|| {
                query::QueryError::execution(
                    "transaction-bound document authorization is unavailable",
                )
            })?;
            let outbox = fetcher
                .transaction_outbox(Arc::clone(provider))
                .await?
                .ok_or_else(|| {
                    query::QueryError::execution(
                        "transaction-bound document authorization is unavailable",
                    )
                })?;
            let first = outbox.staged() == 0;
            let request = RelationshipAuthorityRequest {
                actor: actor.clone(),
                subject: resolved.target.clone(),
                policy_id: resolved.policy_id.clone(),
                resource: resolved.resource_name.clone(),
                object: doc_id.clone(),
                relation: relation.clone(),
                managers: resolved.managing_relations.clone(),
                op: if *delete {
                    acp::OwedOp::Delete
                } else {
                    acp::OwedOp::Add
                },
            };
            let stage = request.stage(staged_by);
            let staged = match outbox
                .stage_if_registration_owed(&stage)
                .await
                .map_err(|error| wrap(error.into()))?
            {
                Some(staged) => staged,
                None => {
                    let input = request.prepared_input()?;
                    let authority = inputs
                        .and_then(|memo| memo.relationship_authority(&input))
                        .ok_or(query::TransactionError::NeedsInput(input))?;
                    outbox
                        .stage_prepared(stage, &authority)
                        .await
                        .map_err(|error| wrap(error.into()))?
                }
            };
            drop(outbox);
            // One pass after the commit serves every change the transaction
            // staged. A statement that is undone takes its hook and its count
            // with it.
            if first {
                ctx.on_commit(OnCommit::Async(Box::new(move || {
                    Box::pin(settle_owed_changes(unbound, staged_by))
                })))?;
            }
            return Ok(RelationshipChange::Staged {
                seq: staged.seq,
                authority_checked: staged.authority_checked,
            });
        };
        let ordinary = if *delete {
            acp.delete_relationship(
                &actor,
                resolved.target.clone(),
                &resolved.policy_id,
                &resolved.resource_name,
                doc_id,
                relation,
                &resolved.managing_relations,
            )
            .await
        } else {
            acp.add_relationship(
                &actor,
                resolved.target.clone(),
                &resolved.policy_id,
                &resolved.resource_name,
                doc_id,
                relation,
                &resolved.managing_relations,
            )
            .await
        };
        let changed = match ordinary {
            Ok(changed) => changed,
            Err(original @ (acp::Error::NotOwner { .. } | acp::Error::NotManager { .. }))
                if *node_admin == NodeAdmin::Admitted =>
            {
                match fetcher
                    .change_node_admin_relationship(
                        acp.clone(),
                        &actor,
                        resolved.target,
                        &resolved.policy_id,
                        &resolved.resource_name,
                        doc_id,
                        relation,
                        *delete,
                    )
                    .await
                {
                    Ok(changed) => changed,
                    Err(query::QueryError::Acp(error)) => match *error {
                        acp::Error::PermissionDenied(_)
                        | acp::Error::UnsupportedAdministrativeRelationship => {
                            return Err(wrap(original.into()));
                        }
                        error => return Err(wrap(error.into())),
                    },
                    Err(error) => return Err(wrap(error.into())),
                }
            }
            Err(error) => return Err(wrap(error.into())),
        };
        if changed && !*delete {
            let collection_id = resolved.collection_id;
            let doc = doc_id.clone();
            ctx.on_commit(OnCommit::Async(Box::new(move || {
                Box::pin(
                    async move { publish_document_update(&database, &collection_id, &doc).await },
                )
            })))?;
        }
        Ok(RelationshipChange::Applied {
            existed: if *delete { changed } else { !changed },
        })
    }
}
