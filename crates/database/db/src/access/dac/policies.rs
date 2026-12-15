//! Where a node's DAC policies live.

use std::sync::Arc;

use acp::{Policy, StorePolicyOptions, ZanzibarStore};
use async_trait::async_trait;

use super::error::DacPolicyError;

/// A node's DAC policies, kept in its local Zanzibar store.
#[derive(Clone)]
pub struct DacPolicies {
    store: Arc<dyn ZanzibarStore>,
}

impl DacPolicies {
    /// Policies kept in the local ACP's `store`.
    pub fn local(store: Arc<dyn ZanzibarStore>) -> Self {
        Self { store }
    }

    /// Go's name for the ACP, as its errors carry it.
    pub(super) fn kind(&self) -> &'static str {
        "Local DAC"
    }

    pub(super) fn store(&self) -> &Arc<dyn ZanzibarStore> {
        &self.store
    }

    /// Whether the store is the node's own, written in its transactions.
    pub(crate) fn joins_transactions(&self) -> bool {
        self.store.supports_transactions()
    }

    /// Store `policy` outside any transaction, checked as a document policy
    /// must be: for a store that cannot join one.
    pub(crate) async fn keep(&self, policy: &Policy) -> Result<(), String> {
        self.store
            .store_policy_with_options(policy, &engine_options())
            .await
            .map_err(|e| e.to_string())
    }

    /// Replace the body of `policy` outside any transaction.
    pub(crate) async fn replace(&self, policy: &Policy) -> Result<(), String> {
        self.store
            .replace_policy(policy)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// The policy `policy_id`; `Ok(None)` when the node holds none.
    pub async fn get(&self, policy_id: &str) -> crate::Result<Option<Policy>> {
        self.store
            .get_policy(policy_id)
            .await
            .map_err(|source| DacPolicyError::Lookup {
                source: acp::Error::Scope(source).into(),
                policy_id: policy_id.to_owned(),
            })
            .map_err(Into::into)
    }

    /// Every policy the node holds locally.
    pub async fn list(&self) -> crate::Result<Vec<Policy>> {
        Ok(self
            .store
            .list_policies()
            .await
            .map_err(|e| DacPolicyError::List(e.to_string()))?)
    }
}

/// The checks a document policy is stored with.
pub(crate) fn engine_options() -> StorePolicyOptions {
    StorePolicyOptions::new()
        .with_validation()
        .with_dpi_enforcement()
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl acp::PolicyLookup for DacPolicies {
    async fn get_policy(&self, policy_id: &str) -> acp::Result<Option<Policy>> {
        self.get(policy_id)
            .await
            .map_err(|error| acp::Error::PolicyLookup(error.to_string()))
    }
}
