//! DAC policies as the caller `context` names. Policies are not
//! transactional, so a transaction the context carries does not apply.

use std::sync::Arc;

use defra_core::RequestContext;

use super::NodeCore;
use crate::ops::transaction_error;
use crate::Result;

impl NodeCore<'_> {

    /// Add the YAML `policy` as the identity acting in `context`, its
    /// creator, and return its ID.
    pub(crate) async fn add_dac_policy(
        &self,
        context: &RequestContext,
        policy: &str,
    ) -> Result<String> {
        let runner = Arc::clone(self.node.runner());
        let (context, policy) = (context.clone(), policy.to_owned());
        self.node
            .on_acp(move || async move {
                runner
                    .add_dac_policy_as(&context, &policy)
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

    /// [`Self::add_dac_policy`] with the local policy ID built from
    /// `counter`.
    ///
    /// Local ACP policy IDs are `sha256(policy fields || counter)` with a
    /// per-node counter, so two nodes that register the same policy after
    /// different histories derive different IDs. A collection bound to a
    /// policy embeds the ID in its SDL, and the SDL determines the collection
    /// ID, so every peer joining a policy-bound collection must reproduce the
    /// creator's policy ID. Passing the creator's counter (typically 1, its
    /// first policy) makes the ID reproducible, and storing an existing ID
    /// overwrites it, so registering again is idempotent. Local ACP only: a
    /// node on vera.rs names a policy by its nonce
    /// ([`Self::add_dac_policy`] with a nonce) and refuses a counter.
    pub(crate) async fn add_dac_policy_with_counter(
        &self,
        context: &RequestContext,
        policy: &str,
        counter: u64,
    ) -> Result<String> {
        let database = Arc::clone(self.node.database());
        let (context, policy) = (context.clone(), policy.to_owned());
        self.node
            .on_acp(move || async move {
                Ok(database
                    .add_dac_policy_with_counter_as(&context, &policy, counter)
                    .await?)
            })
            .await
    }

    /// Every DAC policy the node holds.
    pub(crate) async fn list_dac_policies(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<acp::Policy>> {
        let runner = Arc::clone(self.node.runner());
        let context = self.node.admitted_caller(context)?;
        self.node
            .on_acp(move || async move {
                runner
                    .list_dac_policies_as(&context)
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

    /// The DAC policy `policy_id`; `None` when no ACP has it.
    pub(crate) async fn get_dac_policy(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> Result<Option<acp::Policy>> {
        let runner = Arc::clone(self.node.runner());
        let (context, policy_id) = (self.node.admitted_caller(context)?, policy_id.to_owned());
        self.node
            .on_acp(move || async move {
                runner
                    .get_dac_policy_as(&context, &policy_id)
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

}
