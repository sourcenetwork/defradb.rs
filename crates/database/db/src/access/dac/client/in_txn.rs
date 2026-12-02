//! A relationship change inside a transaction: the caller's explicit one, or
//! one begun and retried for an autocommit change. Every policy read and
//! relationship write runs in the transaction it authorizes.

use std::sync::Arc;

use defra_core::RequestContext;
use query::txn::{txn_job, TransactionHandle, TransactionRegistry};
use storage::corekv::Store;

use super::{DocRelationship, DocumentRelationships, RelationshipChange, Result};

/// Whether a native node administrator may change a relationship it does not
/// manage. Go's public routes refuse one; only a trusted embedder's route
/// admits it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NodeAdmin {
    Refused,
    Admitted,
}

impl<S> DocumentRelationships<S>
where
    S: Store + 'static,
{
    /// An autocommit change in an engine-retried transaction.
    pub(super) async fn autocommit(
        &self,
        context: &RequestContext,
        identity: &str,
        relationship: DocRelationship<'_>,
        delete: bool,
    ) -> Result<bool> {
        if !context.authorization_valid_now()
            || match identity.is_empty() {
                true => context.identity().is_some(),
                false => context.identity() != Some(identity),
            }
        {
            return Err(query::QueryError::permission_denied(
                "request identity or authorization is invalid",
            )
            .into());
        }
        let write =
            Arc::new(self.write(context, identity, relationship, delete, NodeAdmin::Refused)?);
        let database = Arc::clone(self.registry.db());
        database
            .transact_with_context(move |ctx| {
                let write = Arc::clone(&write);
                Box::pin(async move { Ok(write.run(&ctx, None).await?.reported(delete)) })
            })
            .await
    }

    pub(super) async fn in_txn(
        &self,
        transaction_context: &RequestContext,
        actor_context: &RequestContext,
        identity: &str,
        relationship: DocRelationship<'_>,
        delete: bool,
        node_admin: NodeAdmin,
    ) -> Result<RelationshipChange> {
        if !transaction_context.authorization_valid_now()
            || !actor_context.authorization_valid_now()
            || match identity.is_empty() {
                true => actor_context.identity().is_some(),
                false => actor_context.identity() != Some(identity),
            }
            || actor_context
                .txn()
                .is_some_and(|id| Some(id) != transaction_context.txn())
        {
            return Err(query::QueryError::permission_denied(
                "request identity or authorization is invalid",
            )
            .into());
        }
        let txn = transaction_context
            .txn()
            .ok_or_else(|| query::QueryError::execution("an explicit transaction is required"))?;
        let handle = TransactionHandle::new(txn.to_string());
        let write =
            Arc::new(self.write(actor_context, identity, relationship, delete, node_admin)?);
        let authorization = actor_context.clone();
        let transaction_authorization = transaction_context.clone();

        let job = txn_job(move |turn| {
            Box::pin(async move {
                if !authorization.authorization_valid_now()
                    || !transaction_authorization.authorization_valid_now()
                {
                    return Err(query::QueryError::permission_denied(
                        "request authorization expired before the transaction turn",
                    )
                    .into());
                }
                if turn.is_readonly() {
                    return Err(query::QueryError::execution(
                        "relationship writes require a writable transaction",
                    )
                    .into());
                }
                turn.begin_statement()?;
                let result = write.run(turn.context()?.as_ref(), Some(txn.route)).await;
                turn.end_statement(result.is_ok())?;
                result
            })
        });
        self.registry
            .run_as(transaction_context, &handle, None, job)
            .await?
    }
}

#[cfg(test)]
#[path = "../../../../tests/access/autocommit_relationship.rs"]
mod tests;
