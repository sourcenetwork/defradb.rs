//! Where a node's DAC policies live: each policy's record, its genesis text,
//! kept beside the views of the policies' relationship logs.

use std::sync::Arc;

use acp::zanzibar::store::TransactionZanzibarStore;
use acp::{DacPolicy, ZanzibarStore};

use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;

use super::error::DacPolicyError;

/// A node's DAC policies, kept in its own store.
#[derive(Clone)]
pub struct DacPolicies {
    store: Arc<dyn ZanzibarStore>,
    /// Policies read so far. A policy ID names one genesis, so an entry
    /// never changes.
    read: Arc<HopscotchMap<String, Arc<DacPolicy>, RandomState>>,
}

fn unread(policy_id: &str, reason: impl std::fmt::Display) -> DacPolicyError {
    DacPolicyError::Lookup {
        source: acp::Error::Storage(reason.to_string()).into(),
        policy_id: policy_id.to_owned(),
    }
}

impl DacPolicies {
    /// Policies kept in the node's `store`.
    pub fn local(store: Arc<dyn ZanzibarStore>) -> Self {
        Self {
            store,
            read: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
        }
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

    /// The policy `policy_id` with genesis `text`, as read once.
    pub(crate) fn record(
        &self,
        policy_id: &str,
        text: &str,
    ) -> Result<Arc<DacPolicy>, DacPolicyError> {
        if let Some(read) = self.read.get(policy_id) {
            return Ok(read);
        }
        let policy = DacPolicy::from_text(policy_id, text).map_err(|e| unread(policy_id, e))?;
        Ok(self
            .read
            .get_or_insert(policy_id.to_owned(), Arc::new(policy)))
    }

    /// The policy `policy_id` as the transaction of `view` sees it;
    /// `Ok(None)` when the node holds none.
    pub(crate) async fn get_in(
        &self,
        view: &TransactionZanzibarStore,
        policy_id: &str,
    ) -> Result<Option<Arc<DacPolicy>>, DacPolicyError> {
        if let Some(read) = self.read.get(policy_id) {
            return Ok(Some(read));
        }
        let Some(text) = view
            .dac_policy_text(policy_id)
            .await
            .map_err(|e| unread(policy_id, e))?
        else {
            return Ok(None);
        };
        self.record(policy_id, &text).map(Some)
    }

    /// Every policy the transaction of `view` holds, by ID.
    pub(crate) async fn list_in(
        &self,
        view: &TransactionZanzibarStore,
    ) -> Result<Vec<Arc<DacPolicy>>, DacPolicyError> {
        let texts = view
            .dac_policy_texts()
            .await
            .map_err(|e| DacPolicyError::List(e.to_string()))?;
        texts
            .iter()
            .map(|(id, text)| self.record(id, text))
            .collect()
    }
}
