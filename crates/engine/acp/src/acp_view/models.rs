//! The model a check on an object of a collection is evaluated under, and
//! the process-wide cache of compiled models.
//!
//! The relationship log judges every object under the revision in force for
//! its own collection. A check walks objects of several resources, so the
//! view names, per collection, the revision each resource is read under
//! ([`ModelChoice`]): the collection's own resource under its revision in
//! force, every other resource that has collections under the furthest
//! revision in force among them, and a resource with no collection under the
//! collection's own revision. That is the log's choice for every object
//! while all the collections of one resource are on one revision.

use std::collections::BTreeMap;
use std::sync::Arc;

use acp_rs::defra::model::{resources_model, revision_model};
use acp_rs::policy::Compiled;
use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;
use relationship_log::{ResourceRules, Revision};
use serde::{Deserialize, Serialize};

use super::keys::{model_key, text_key};
use crate::error::{Error, Result};
use crate::zanzibar::store::TransactionZanzibarStore;

/// Which revision each resource of a policy is read under when an object of
/// one collection is checked: `base` (the collection's revision in force)
/// for every resource `resources` does not name. Revisions are named by
/// their CIDs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub base: String,
    pub resources: BTreeMap<String, String>,
}

/// Compiled models and lowered revisions, shared by every scope of one ACP.
/// A revision never changes, and a model is keyed by the exact choice it was
/// built from, so no entry is ever replaced.
pub(crate) struct Models {
    compiled: HopscotchMap<String, Arc<Compiled>, RandomState>,
    revisions: HopscotchMap<String, Arc<Revision>, RandomState>,
}

impl Default for Models {
    fn default() -> Self {
        Self {
            compiled: HopscotchMap::with_hasher(RandomState::default()),
            revisions: HopscotchMap::with_hasher(RandomState::default()),
        }
    }
}

fn invalid(policy_id: &str, reason: impl std::fmt::Display) -> Error {
    Error::InvalidPolicy(format!("the access view of policy {policy_id}: {reason}"))
}

impl Models {
    /// The model a check on an object of `collection_id` reads, `None`
    /// when the view names no choice for the collection.
    pub(crate) async fn for_collection(
        &self,
        store: &TransactionZanzibarStore,
        policy_id: &str,
        collection_id: &str,
    ) -> Result<Option<Arc<Compiled>>> {
        let key = model_key(policy_id, collection_id);
        let Some(value) =
            store
                .get_value(key.as_bytes())
                .await
                .map_err(|error| Error::StorageRead {
                    operation: "acp view: model".to_owned(),
                    details: error.to_string(),
                })?
        else {
            return Ok(None);
        };
        let value = value.as_ref();
        let cached = format!("{policy_id}\0{}", String::from_utf8_lossy(value));
        if let Some(compiled) = self.compiled.get(&cached) {
            return Ok(Some(compiled));
        }
        let choice: ModelChoice = serde_json::from_slice(value)?;
        let base = self.revision(store, policy_id, &choice.base).await?;
        let mut taken: BTreeMap<String, Arc<Revision>> = base
            .resources
            .keys()
            .map(|resource| (resource.clone(), base.clone()))
            .collect();
        for (resource, revision) in &choice.resources {
            let revision = self.revision(store, policy_id, revision).await?;
            if revision.resources.contains_key(resource) {
                taken.insert(resource.clone(), revision);
            }
        }
        let resources: Vec<(&str, &ResourceRules)> = taken
            .iter()
            .filter_map(|(name, revision)| {
                Some((name.as_str(), revision.resources.get(name.as_str())?))
            })
            .collect();
        // Resources from several revisions may not compile together (a
        // later revision's arrow into a resource an earlier one shapes
        // otherwise); the collection's own revision always does, as its
        // publication checked.
        let compiled = match resources_model(resources) {
            Ok(compiled) => compiled,
            Err(_) => revision_model(&base).map_err(|error| invalid(policy_id, error))?,
        };
        Ok(Some(
            self.compiled.get_or_insert(cached, Arc::new(compiled)),
        ))
    }

    /// The revision `revision` of `policy_id`, lowered from the text the
    /// view keeps for it.
    async fn revision(
        &self,
        store: &TransactionZanzibarStore,
        policy_id: &str,
        revision: &str,
    ) -> Result<Arc<Revision>> {
        let cached = format!("{policy_id}@{revision}");
        if let Some(lowered) = self.revisions.get(&cached) {
            return Ok(lowered);
        }
        let key = text_key(policy_id, revision);
        let text = store
            .namespace()
            .get_parts(key.as_bytes(), &[])
            .await
            .map_err(|error| Error::StorageRead {
                operation: "acp view: revision text".to_owned(),
                details: error.to_string(),
            })?
            .ok_or_else(|| invalid(policy_id, format!("no text for revision {revision}")))?;
        let text = std::str::from_utf8(text.as_ref())
            .map_err(|error| invalid(policy_id, format!("revision {revision}: {error}")))?;
        let policy = crate::policy_text::parse(text).map_err(Box::new)?;
        let lowered = crate::policy_text::management_revision(&policy).map_err(Box::new)?;
        Ok(self.revisions.get_or_insert(cached, Arc::new(lowered)))
    }
}
