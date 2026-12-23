//! The view of a policy's relationship log, as the store keeps it: the tuples
//! of the valid set under the same keys the permission engine reads, the
//! collection each object of the log belongs to, and the revision each
//! collection is on; and the same grants as acp.rs's evaluator reads them,
//! with the model each collection's objects are checked under
//! ([`crate::acp_view`]). Whoever judges the log rewrites the view to what
//! the log says; the engines only read it.

use std::collections::{BTreeMap, BTreeSet};

use acp_rs::domain::Object;

use storage::corekv::IterOptions;
use zanzibar::error::{Error, Result};
use zanzibar::types::{Policy, Relationship};

use super::TransactionZanzibarStore;
use crate::acp_view::{self, ModelChoice};

/// One policy's view, keyed so two views compare entry by entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewEntries {
    /// The tuples, by their store key.
    tuples: BTreeMap<String, Relationship>,
    /// `(resource, object)` to the collection the object belongs to: every
    /// object some create in the log names, valid or not, and every
    /// collection of the policy. An object here is under access control even
    /// when nobody owns it.
    homes: BTreeMap<(String, String), String>,
    /// Collection ID to the CID of the revision in force for it.
    in_force: BTreeMap<String, String>,
    /// The keys of the grants acp.rs's evaluator reads.
    grants: BTreeSet<Vec<u8>>,
    /// Collection ID to the model its objects are checked under, encoded.
    models: BTreeMap<String, Vec<u8>>,
}

impl ViewEntries {
    /// A tuple of the valid set, or an object's owner.
    pub fn tuple(&mut self, policy_id: &str, relationship: Relationship) {
        self.put(policy_id, relationship, false);
    }

    /// A link a counting create carries: `relationship`'s subject is the
    /// linked object, with an empty relation.
    pub fn link(&mut self, policy_id: &str, relationship: Relationship) {
        self.put(policy_id, relationship, true);
    }

    fn put(&mut self, policy_id: &str, relationship: Relationship, link: bool) {
        if let Some(subject) = acp_view::subject(&relationship.subject, link) {
            let grant = acp_rs::domain::Relationship::new(
                Object::new(
                    relationship.resource.as_str(),
                    relationship.object_id.as_str(),
                ),
                relationship.relation.as_str(),
                subject,
            );
            self.grants.insert(acp_view::grant_key(policy_id, &grant));
        }
        let key = TransactionZanzibarStore::relationship_key(policy_id, &relationship);
        self.tuples.insert(key, relationship);
    }

    /// The model the objects of `collection` are checked under.
    pub fn model(&mut self, collection: &str, choice: &ModelChoice) -> Result<()> {
        self.models
            .insert(collection.to_owned(), serde_json::to_vec(choice)?);
        Ok(())
    }

    pub fn home(&mut self, resource: &str, object: &str, collection: &str) {
        self.homes.insert(
            (resource.to_owned(), object.to_owned()),
            collection.to_owned(),
        );
    }

    pub fn in_force(&mut self, collection: &str, revision: &str) {
        self.in_force
            .insert(collection.to_owned(), revision.to_owned());
    }

    pub fn tuples(&self) -> impl Iterator<Item = &Relationship> {
        self.tuples.values()
    }

    pub fn has_tuple(&self, policy_id: &str, relationship: &Relationship) -> bool {
        self.tuples
            .contains_key(&TransactionZanzibarStore::relationship_key(
                policy_id,
                relationship,
            ))
    }
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Serialization(error.to_string())
}

impl TransactionZanzibarStore {
    /// Every entry under `prefix`, read without validation: the view is
    /// rewritten only by a judge whose own reads decide it.
    async fn entries(&self, prefix: String) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.entries_of(prefix.into_bytes(), false).await
    }

    async fn entries_of(
        &self,
        prefix: Vec<u8>,
        keys_only: bool,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let options = IterOptions::new()
            .with_validation(false)
            .with_keys_only(keys_only)
            .with_prefix(prefix);
        let mut iter = self.view.iterator(options).await.map_err(failed)?;
        let mut entries = Vec::new();
        while let Some(kv) = iter.next().await.map_err(failed)? {
            entries.push((kv.key.to_vec(), kv.value.to_vec()));
        }
        Ok(entries)
    }

    /// The view of `policy_id` the store holds now.
    pub async fn read_view(&self, policy_id: &str) -> Result<ViewEntries> {
        let mut view = ViewEntries::default();
        for (_, value) in self.entries(format!("/zanzibar/{policy_id}/rel/")).await? {
            let relationship: Relationship = serde_json::from_slice(&value)?;
            view.tuple(policy_id, relationship);
        }
        let homes = Self::home_prefix(policy_id);
        for (key, value) in self.entries(homes.clone()).await? {
            let key = String::from_utf8_lossy(&key[homes.len()..]).into_owned();
            let Some((resource, object)) = key.split_once('/') else {
                continue;
            };
            view.home(resource, object, &String::from_utf8_lossy(&value));
        }
        let in_force = Self::in_force_prefix(policy_id);
        for (key, value) in self.entries(in_force.clone()).await? {
            view.in_force(
                &String::from_utf8_lossy(&key[in_force.len()..]),
                &String::from_utf8_lossy(&value),
            );
        }
        let grants = acp_view::grants_prefix(policy_id);
        for (key, _) in self.entries_of(grants, true).await? {
            view.grants.insert(key);
        }
        let models = acp_view::models_prefix(policy_id);
        for (key, value) in self.entries(models.clone()).await? {
            view.models.insert(
                String::from_utf8_lossy(&key[models.len()..]).into_owned(),
                value,
            );
        }
        Ok(view)
    }

    /// Make the stored view of `policy_id`, which is `stored`, into `wanted`:
    /// write what `wanted` adds or changes and remove what it drops.
    pub async fn write_view(
        &self,
        policy_id: &str,
        stored: &ViewEntries,
        wanted: &ViewEntries,
    ) -> Result<()> {
        for key in stored.tuples.keys() {
            if !wanted.tuples.contains_key(key) {
                self.view.delete(key.as_bytes()).await.map_err(failed)?;
            }
        }
        for (key, relationship) in &wanted.tuples {
            if !stored.tuples.contains_key(key) {
                let value = serde_json::to_vec(relationship)?;
                self.view
                    .set(key.as_bytes(), &value)
                    .await
                    .map_err(failed)?;
            }
        }
        for (resource, object) in stored.homes.keys() {
            if !wanted
                .homes
                .contains_key(&(resource.clone(), object.clone()))
            {
                let key = Self::home_key(policy_id, resource, object);
                self.view.delete(key.as_bytes()).await.map_err(failed)?;
            }
        }
        for ((resource, object), collection) in &wanted.homes {
            let key = (resource.clone(), object.clone());
            if stored.homes.get(&key) != Some(collection) {
                let key = Self::home_key(policy_id, resource, object);
                self.view
                    .set(key.as_bytes(), collection.as_bytes())
                    .await
                    .map_err(failed)?;
            }
        }
        for collection in stored.in_force.keys() {
            if !wanted.in_force.contains_key(collection) {
                let key = Self::in_force_key(policy_id, collection);
                self.view.delete(key.as_bytes()).await.map_err(failed)?;
            }
        }
        for (collection, revision) in &wanted.in_force {
            if stored.in_force.get(collection) != Some(revision) {
                let key = Self::in_force_key(policy_id, collection);
                self.view
                    .set(key.as_bytes(), revision.as_bytes())
                    .await
                    .map_err(failed)?;
            }
        }
        for key in stored.grants.difference(&wanted.grants) {
            self.view.delete(key).await.map_err(failed)?;
        }
        for key in wanted.grants.difference(&stored.grants) {
            self.view.set(key, &[]).await.map_err(failed)?;
        }
        for collection in stored.models.keys() {
            if !wanted.models.contains_key(collection) {
                let key = acp_view::model_key(policy_id, collection);
                self.view.delete(key.as_bytes()).await.map_err(failed)?;
            }
        }
        for (collection, choice) in &wanted.models {
            if stored.models.get(collection) != Some(choice) {
                let key = acp_view::model_key(policy_id, collection);
                self.view
                    .set(key.as_bytes(), choice)
                    .await
                    .map_err(failed)?;
            }
        }
        Ok(())
    }

    /// Whether the text of `revision` of `policy_id` is kept for acp.rs's
    /// evaluator.
    pub async fn has_revision_text(&self, policy_id: &str, revision: &str) -> Result<bool> {
        let key = acp_view::text_key(policy_id, revision);
        Ok(self
            .view
            .get_parts(key.as_bytes(), &[])
            .await
            .map_err(failed)?
            .is_some())
    }

    /// Keep `text` as the policy text of `revision`, written blind as
    /// [`Self::keep_revision_policy`] is.
    pub async fn keep_revision_text(
        &self,
        policy_id: &str,
        revision: &str,
        text: &str,
    ) -> Result<()> {
        let key = acp_view::text_key(policy_id, revision);
        self.view
            .set(key.as_bytes(), text.as_bytes())
            .await
            .map_err(failed)
    }

    /// The policy body of the revision in force for `collection_id`, when
    /// the collection is in a view of `policy_id`'s log.
    pub async fn collection_policy(
        &self,
        policy_id: &str,
        collection_id: &str,
    ) -> Result<Option<Policy>> {
        let key = Self::in_force_key(policy_id, collection_id);
        let Some(revision) = self
            .view
            .get_parts(key.as_bytes(), &[])
            .await
            .map_err(failed)?
        else {
            return Ok(None);
        };
        let revision = String::from_utf8_lossy(revision.as_ref()).into_owned();
        zanzibar::store::ZanzibarStore::revision_policy(self, policy_id, &revision).await
    }

    /// Whether the engine body of `revision` of `policy_id` is kept.
    pub async fn has_revision_policy(&self, policy_id: &str, revision: &str) -> Result<bool> {
        let key = Self::revision_key(policy_id, revision);
        Ok(self
            .view
            .get_parts(key.as_bytes(), &[])
            .await
            .map_err(failed)?
            .is_some())
    }

    /// Keep `policy` as the engine body of `revision`. A revision never
    /// changes, so the body is written blind: two writers write one value.
    pub async fn keep_revision_policy(&self, policy: &Policy, revision: &str) -> Result<()> {
        let key = Self::revision_key(&policy.id, revision);
        let value = serde_json::to_vec(policy)?;
        self.view.set(key.as_bytes(), &value).await.map_err(failed)
    }
}
