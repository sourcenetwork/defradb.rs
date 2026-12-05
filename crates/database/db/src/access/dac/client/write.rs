//! One relationship change's policy checks and write, over a transaction
//! context supplied by an explicit turn or an engine-retried attempt.

use std::sync::Arc;

use defra_core::RequestContext;
use query::txn::TransactionContext;
use storage::corekv::{OnCommit, Store};

use super::in_txn::NodeAdmin;
use super::settle::{publish_document_update, settle_owed_changes};
use super::{ChangeKind, DocRelationship, DocumentRelationships, RelationshipChange, Result};

pub(super) struct RelationshipWrite<S>
where
    S: Store + 'static,
{
    relationships: DocumentRelationships<S>,
    actor_context: RequestContext,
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
        actor_context: &RequestContext,
        identity: &str,
        relationship: DocRelationship<'_>,
        delete: bool,
        node_admin: NodeAdmin,
    ) -> Result<RelationshipWrite<S>> {
        Ok(RelationshipWrite {
            relationships: self.clone(),
            actor_context: actor_context.clone(),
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
    pub(super) async fn run(
        &self,
        ctx: &dyn TransactionContext,
        staged_by: Option<u64>,
    ) -> Result<RelationshipChange> {
        let Self {
            relationships,
            actor_context,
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
        let provider = acp::bound_to_request(&relationships.provider, actor_context);
        let unbound = Arc::clone(&relationships.provider);
        let database = Arc::clone(relationships.registry.db());
        let Some(acp) = fetcher.transaction_acp(provider.clone()).await? else {
            let staged_by = staged_by.ok_or_else(|| {
                query::QueryError::execution(
                    "transaction-bound document authorization is unavailable",
                )
            })?;
            let outbox = fetcher.transaction_outbox(provider).await?.ok_or_else(|| {
                query::QueryError::execution(
                    "transaction-bound document authorization is unavailable",
                )
            })?;
            let first = outbox.staged() == 0;
            let staged = outbox
                .stage(acp::StageRelationship {
                    txn: Some(staged_by),
                    actor: &actor,
                    subject: resolved.target,
                    policy_id: &resolved.policy_id,
                    resource: &resolved.resource_name,
                    object: doc_id,
                    relation,
                    managing_relations: &resolved.managing_relations,
                    op: if *delete {
                        acp::OwedOp::Delete
                    } else {
                        acp::OwedOp::Add
                    },
                })
                .await
                .map_err(|error| wrap(error.into()))?;
            drop(outbox);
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
