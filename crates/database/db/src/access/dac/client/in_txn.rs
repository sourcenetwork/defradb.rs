//! A relationship change inside a transaction: the caller's explicit one, or
//! one begun and retried for an autocommit change. Every policy read and
//! relationship write runs in the transaction it authorizes. A change owed to
//! a provider that cannot join the transaction has its authority prepared
//! between turns, never inside one.

use std::sync::Arc;

use defra_core::RequestContext;
use query::txn::{txn_job, TransactionHandle, TransactionRegistry};
use storage::corekv::Store;

use super::logged::{heads_in, PreparedChange};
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
    /// The operation a change in an explicit transaction records, built
    /// between two of its turns: the heads are read in the transaction, so
    /// its own earlier operations are among them, and the operation is
    /// signed outside it.
    async fn prepare_in_txn(
        &self,
        transaction_context: &RequestContext,
        actor_context: &RequestContext,
        handle: &TransactionHandle,
        identity: &str,
        relationship: &DocRelationship<'_>,
        delete: bool,
    ) -> Result<PreparedChange> {
        if !self.logged() {
            return Ok(None);
        }
        let collection = relationship.collection.to_owned();
        let job = txn_job(move |turn| {
            Box::pin(async move {
                let context = turn.context()?;
                let fetcher = context.doc_fetcher();
                let (_, policy) =
                    Self::collection_policy_in_txn(fetcher.as_ref(), &collection).await?;
                let systemstore = fetcher.transaction_systemstore().await?.ok_or_else(|| {
                    query::QueryError::execution("the transaction's system store is unavailable")
                })?;
                let heads = heads_in(&systemstore, &policy.id).await?;
                Ok((policy.id, heads))
            })
        });
        let read: Result<(String, Vec<cid::Cid>)> = self
            .registry
            .run_as(transaction_context, handle, None, job)
            .await?;
        Ok(Some(read.map_err(|e| e.to_string()).and_then(
            |(policy_id, heads)| {
                self.prepare_change(
                    actor_context,
                    identity,
                    &policy_id,
                    relationship,
                    delete,
                    heads,
                )
            },
        )))
    }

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
        let prepared = self
            .prepare_autocommit(context, identity, &relationship, delete)
            .await;
        let write =
            Arc::new(self.write(identity, relationship, delete, NodeAdmin::Refused, prepared)?);
        let database = Arc::clone(self.registry.db());
        database
            .transact_with_context(move |ctx| {
                let write = Arc::clone(&write);
                Box::pin(async move { Ok(write.run(&ctx).await?.existed) })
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
        let prepared = self
            .prepare_in_txn(
                transaction_context,
                actor_context,
                &handle,
                identity,
                &relationship,
                delete,
            )
            .await?;
        let write = Arc::new(self.write(identity, relationship, delete, node_admin, prepared)?);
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
                let result = write.run(turn.context()?.as_ref()).await;
                turn.end_statement(result.is_ok())?;
                result
            })
        });
        self.registry
            .run_as(transaction_context, &handle, None, job)
            .await?
    }
}
