//! A relationship change inside a transaction: the caller's explicit one, or
//! one begun and retried for an autocommit change. Every policy read and
//! relationship write runs in the transaction it authorizes. A change owed to
//! a provider that cannot join the transaction has its authority prepared
//! between turns, never inside one.

use std::sync::Arc;

use defra_core::RequestContext;
use query::prepared::PreparedInputMemo;
use query::txn::{txn_job, TransactionContext, TransactionHandle, TransactionRegistry};

use super::write::RelationshipAuthorityRequest;
use super::{
    ChangeKind, DocAcpError, DocRelationship, DocumentRelationships, RelationshipChange, Result,
};

/// Whether a native node administrator may change a relationship it does not
/// manage. Go's public routes refuse one; only a trusted embedder's route
/// admits it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NodeAdmin {
    Refused,
    Admitted,
}

impl DocumentRelationships {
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
        // One bound provider decides this change and stages the authority
        // prepared for it, so a remote one takes only its own answer.
        let provider = acp::bound_to_request(&self.provider, context);
        let write =
            Arc::new(self.write(provider, identity, relationship, delete, NodeAdmin::Refused)?);
        let database = Arc::clone(self.registry.db());
        let context = context.clone();
        database
            .transact_with_context(move |ctx| {
                let write = Arc::clone(&write);
                let context = context.clone();
                Box::pin(async move {
                    ctx.doc_fetcher().require_node_acp(&context).await?;
                    Ok(write.run(&ctx, None, None).await?.reported(delete))
                })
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
        // The turn acts as the actor, so it is refused as the actor's own is.
        let transaction_context = &match actor_context.node_acp_required() {
            true => transaction_context.clone().with_node_acp_required(),
            false => transaction_context.clone(),
        };
        // One bound provider decides this change and stages the authority
        // prepared for it between turns, so a remote one takes only its own
        // answer.
        let provider = acp::bound_to_request(&self.provider, actor_context);
        let write = Arc::new(self.write(
            Arc::clone(&provider),
            identity,
            relationship,
            delete,
            node_admin,
        )?);
        let authorization = actor_context.clone();
        let transaction_authorization = transaction_context.clone();
        let lookup_timeout = self.relationship_lookup_timeout;

        let make_job = |inputs: Option<PreparedInputMemo>| {
            let write = Arc::clone(&write);
            let authorization = authorization.clone();
            let transaction_authorization = transaction_authorization.clone();
            txn_job(move |turn| {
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
                    let result = write
                        .run(turn.context()?.as_ref(), Some(txn.route), inputs.as_ref())
                        .await;
                    turn.end_statement(result.is_ok())?;
                    result
                })
            })
        };

        // The memo belongs to one invocation: it carries the authority
        // prepared between turns into the turn that stages the change, so a
        // transaction that reruns its statement reuses that answer.
        let mut inputs = None;
        loop {
            let job = make_job(inputs.clone());
            let input = match self
                .registry
                .run_as(transaction_context, &handle, None, job)
                .await?
            {
                Err(DocAcpError::Transaction(query::TransactionError::NeedsInput(input))) => input,
                done => return done,
            };
            let request: RelationshipAuthorityRequest =
                serde_json::from_slice(input.exact_request()).map_err(|error| {
                    query::QueryError::execution(format!(
                        "could not read relationship authority: {error}"
                    ))
                })?;
            let stage = request.stage(txn.route);
            let lookup = workers::timeout(
                lookup_timeout,
                acp::outbox::prepare_relationship_required(provider.clone(), &stage),
            )
            .await;
            match lookup {
                Ok(Ok(authority)) => {
                    // The memo holds prepared authorities that wasm32 does
                    // not require to be `Send`; that target runs one thread.
                    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
                    inputs
                        .get_or_insert_with(PreparedInputMemo::default)
                        .insert_relationship_authority(input, Arc::new(authority));
                }
                Ok(Err(error @ acp::Error::ProviderUnavailable(_))) => return Err(error.into()),
                // The provider decided the change: its refusal names the
                // change, as a refusal inside the turn does.
                Ok(Err(error)) => {
                    let wrap = ChangeKind::of(delete).wrap();
                    return Err(wrap(error.into()));
                }
                Err(workers::Error::TimedOut) => {
                    return Err(acp::Error::ProviderUnavailable(
                        "ACP relationship provider lookup timed out".into(),
                    )
                    .into());
                }
                Err(error) => return Err(acp::Error::ProviderUnavailable(error.to_string()).into()),
            }
        }
    }
}
