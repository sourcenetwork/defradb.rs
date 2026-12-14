//! One relationship change's policy checks and write, over a transaction
//! context supplied by an explicit turn or an engine-retried attempt.

use std::sync::Arc;

use query::txn::TransactionContext;
use storage::corekv::{OnCommit, Store};

use super::in_txn::NodeAdmin;
use super::settle::publish_document_update;
use super::{ChangeKind, DocRelationship, DocumentRelationships, RelationshipChange, Result};

pub(super) struct RelationshipWrite<S>
where
    S: Store + 'static,
{
    relationships: DocumentRelationships<S>,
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
        identity: &str,
        relationship: DocRelationship<'_>,
        delete: bool,
        node_admin: NodeAdmin,
    ) -> Result<RelationshipWrite<S>> {
        Ok(RelationshipWrite {
            relationships: self.clone(),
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
    pub(super) async fn run(&self, ctx: &dyn TransactionContext) -> Result<RelationshipChange> {
        let Self {
            relationships,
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
        let database = Arc::clone(relationships.registry.db());
        let acp = fetcher
            .transaction_acp(Arc::clone(&relationships.provider))
            .await?
            .ok_or_else(|| {
                query::QueryError::execution(
                    "transaction-bound document authorization is unavailable",
                )
            })?;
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
