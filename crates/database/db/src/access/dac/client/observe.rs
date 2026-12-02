//! Observing one exact relationship inside a transaction.

use defra_core::RequestContext;
use identity::Did;
use query::txn::{txn_job, TransactionHandle, TransactionRegistry};
use storage::corekv::Store;

use super::{DocumentRelationships, Result};

/// One exact relationship observation, owned so it can cross into a
/// transaction turn.
pub(super) struct Observation {
    pub(super) requester: Did,
    pub(super) target: Did,
    pub(super) collection: String,
    pub(super) document: String,
    pub(super) relation: String,
}

impl Observation {
    fn borrowed<'a>(
        &'a self,
        binding: &'a schema::PolicyDescription,
    ) -> acp::ActorRelationshipObservation<'a> {
        acp::ActorRelationshipObservation {
            requester: &self.requester,
            target: &self.target,
            policy: &binding.id,
            resource: &binding.resource_name,
            document: &self.document,
            relation: &self.relation,
        }
    }
}

impl<S> DocumentRelationships<S>
where
    S: Store + 'static,
{
    /// Observe a relationship as the transaction `context` names sees it. A
    /// document ACP that joins the transaction reads its writes. An external
    /// provider answers outside the transaction turn. The answer stands only
    /// while the binding is unchanged and the tuple has no unsettled change.
    pub(super) async fn observe_in_txn(
        &self,
        context: &RequestContext,
        observation: Observation,
    ) -> Result<bool> {
        let txn = context
            .txn()
            .ok_or_else(|| query::QueryError::execution("an explicit transaction is required"))?;
        let handle = TransactionHandle::new(txn.to_string());
        let provider = acp::bound_to_request(&self.provider, context);
        let remote = if provider.supports_transactions() {
            None
        } else {
            let collection = observation.collection.clone();
            let lookup = txn_job(move |turn| {
                Box::pin(async move {
                    let fetcher = turn.context()?.doc_fetcher();
                    Self::collection_policy_in_txn(fetcher.as_ref(), &collection).await
                })
            });
            let binding = self
                .registry
                .run_as(context, &handle, None, lookup)
                .await??;
            let present = provider
                .observe_actor_relationship(observation.borrowed(&binding.1))
                .await?;
            Some((binding, present))
        };
        let job = txn_job(move |turn| {
            Box::pin(async move {
                let fetcher = turn.context()?.doc_fetcher();
                let binding =
                    Self::collection_policy_in_txn(fetcher.as_ref(), &observation.collection)
                        .await?;
                let Some((observed_binding, present)) = remote else {
                    let acp = fetcher.transaction_acp(provider).await?.ok_or_else(|| {
                        query::QueryError::execution(
                            "transaction-bound document authorization is unavailable",
                        )
                    })?;
                    return Ok(acp
                        .observe_actor_relationship(observation.borrowed(&binding.1))
                        .await?);
                };
                if observed_binding != binding {
                    return Err(query::QueryError::execution(
                        "the transaction's collection policy changed during observation",
                    )
                    .into());
                }
                let outbox = fetcher.transaction_outbox(provider).await?.ok_or_else(|| {
                    query::QueryError::execution(
                        "transaction-bound document authorization is unavailable",
                    )
                })?;
                let unsettled = outbox
                    .relationship_unsettled(
                        &binding.1.id,
                        &binding.1.resource_name,
                        &observation.document,
                        &observation.relation,
                        &observation.target,
                    )
                    .await?;
                drop(outbox);
                if unsettled {
                    return Err(acp::Error::ProviderUnavailable(
                        "relationship change is unsettled".into(),
                    )
                    .into());
                }
                Ok(present)
            })
        });
        self.registry.run_as(context, &handle, None, job).await?
    }
}
