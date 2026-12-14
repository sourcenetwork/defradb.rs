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
    /// Observe a relationship as the transaction `context` names sees it,
    /// its own writes included.
    pub(super) async fn observe_in_txn(
        &self,
        context: &RequestContext,
        observation: Observation,
    ) -> Result<bool> {
        let txn = context
            .txn()
            .ok_or_else(|| query::QueryError::execution("an explicit transaction is required"))?;
        let handle = TransactionHandle::new(txn.to_string());
        let provider = std::sync::Arc::clone(&self.provider);
        let job = txn_job(move |turn| {
            Box::pin(async move {
                let fetcher = turn.context()?.doc_fetcher();
                let binding =
                    Self::collection_policy_in_txn(fetcher.as_ref(), &observation.collection)
                        .await?;
                let acp = fetcher.transaction_acp(provider).await?.ok_or_else(|| {
                    query::QueryError::execution(
                        "transaction-bound document authorization is unavailable",
                    )
                })?;
                Ok(acp
                    .observe_actor_relationship(observation.borrowed(&binding.1))
                    .await?)
            })
        });
        self.registry.run_as(context, &handle, None, job).await?
    }
}
