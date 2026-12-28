//! DAC policies as the caller `context` names. Policies are not
//! transactional, so a transaction the context carries does not apply.

use std::sync::Arc;

use defra_core::RequestContext;

use super::NodeCore;
use crate::ops::transaction_error;
use crate::Result;

impl NodeCore<'_> {
    /// Create a policy from the YAML `policy` as the identity acting in
    /// `context`, its owner, and return its ID.
    pub(crate) async fn create_dac_policy(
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

    /// [`Self::create_dac_policy`] with the local policy ID built from
    /// `counter`.
    ///
    /// Local ACP policy IDs are `sha256(policy fields || counter)` with a
    /// per-node counter, so two nodes that register the same policy after
    /// different histories derive different IDs. A collection bound to a
    /// policy embeds the ID in its SDL, and the SDL determines the collection
    /// ID, so every peer joining a policy-bound collection must reproduce the
    /// creator's policy ID. Passing the creator's counter (typically 1, its
    /// first policy) makes the ID reproducible, and storing an existing ID
    /// overwrites it, so registering again is idempotent.
    pub(crate) async fn create_dac_policy_with_counter(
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

    /// Take `record`, a policy revision its owner signed, and store it.
    pub(crate) async fn add_signed_dac_policy(
        &self,
        context: &RequestContext,
        record: &[u8],
    ) -> Result<acp::PolicyRevisionInfo> {
        let runner = Arc::clone(self.node.runner());
        let (context, record) = (context.clone(), record.to_vec());
        self.node
            .on_acp(move || async move {
                runner
                    .add_signed_dac_policy_as(&context, &record)
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

    /// Publish the YAML `policy` as a revision of `policy_id` following
    /// `follows`, or the current revision, signed by the policy's owner.
    pub(crate) async fn publish_dac_policy_revision(
        &self,
        context: &RequestContext,
        policy_id: &str,
        follows: Option<&str>,
        policy: &str,
    ) -> Result<acp::PolicyRevisionInfo> {
        let runner = Arc::clone(self.node.runner());
        let (context, policy_id, follows, policy) = (
            context.clone(),
            policy_id.to_owned(),
            follows.map(str::to_owned),
            policy.to_owned(),
        );
        self.node
            .on_acp(move || async move {
                runner
                    .publish_dac_policy_revision_as(
                        &context,
                        &policy_id,
                        follows.as_deref(),
                        &policy,
                    )
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

    /// Every operation of `policy_id`'s relationship log the node holds.
    pub(crate) async fn relationship_operations(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> Result<Vec<acp::RelationshipOperationInfo>> {
        let runner = Arc::clone(self.node.runner());
        let context = self.node.admitted_caller(context)?;
        let policy_id = policy_id.to_owned();
        self.node
            .on_acp(move || async move {
                runner
                    .relationship_operations_as(&context, &policy_id)
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

    /// Stamp `doc_id` of `collection` as the caller.
    pub(crate) async fn finalize_document(
        &self,
        context: &RequestContext,
        collection: &str,
        doc_id: &str,
    ) -> Result<String> {
        let runner = Arc::clone(self.node.runner());
        let (context, collection, doc_id) =
            (context.clone(), collection.to_owned(), doc_id.to_owned());
        self.node
            .on_acp(move || async move {
                runner
                    .finalize_document_as(&context, &collection, &doc_id)
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

    /// Bump `collection` to `revision` of its policy, or its current one.
    pub(crate) async fn bump_collection(
        &self,
        context: &RequestContext,
        collection: &str,
        revision: Option<&str>,
    ) -> Result<acp::CollectionBumpInfo> {
        let runner = Arc::clone(self.node.runner());
        let (context, collection, revision) = (
            context.clone(),
            collection.to_owned(),
            revision.map(str::to_owned),
        );
        self.node
            .on_acp(move || async move {
                runner
                    .bump_collection_as(&context, &collection, revision.as_deref())
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

    /// Every revision of `policy_id` the node holds.
    pub(crate) async fn dac_policy_revisions(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> Result<Vec<acp::PolicyRevisionInfo>> {
        let runner = Arc::clone(self.node.runner());
        let context = self.node.admitted_caller(context)?;
        let policy_id = policy_id.to_owned();
        self.node
            .on_acp(move || async move {
                runner
                    .dac_policy_revisions_as(&context, &policy_id)
                    .await
                    .map_err(transaction_error)
            })
            .await
    }

    /// Every DAC policy the node holds.
    pub(crate) async fn list_dac_policies(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<acp::DacPolicy>> {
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
    ) -> Result<Option<acp::DacPolicy>> {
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
