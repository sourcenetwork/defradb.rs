//! The view of a policy's relationship log, as the store keeps it for
//! acp.rs's evaluator ([`crate::acp_view`]): the grants of the valid set and
//! each object's owner, the links a counting create carries, the grants of a
//! link relation to a bare object (kept only to be listed), the collection
//! each object of the log belongs to, and the model each collection's
//! objects are checked under. Whoever judges the log rewrites the view to
//! what the log says; checks only read it.

use std::collections::{BTreeMap, BTreeSet};

use acp_rs::domain::{Object, Subject};

use storage::corekv::IterOptions;
use zanzibar::error::{Error, Result};
use zanzibar::types::{Relationship, Subject as TupleSubject};

use super::TransactionZanzibarStore;
use crate::acp_view::{self, ModelChoice};

/// One policy's view, keyed so two views compare entry by entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewEntries {
    /// The keys of the grants acp.rs's evaluator reads.
    grants: BTreeSet<Vec<u8>>,
    /// The keys of the grants it reads nothing from.
    inert: BTreeSet<Vec<u8>>,
    /// `(resource, object)` to the collection the object belongs to: every
    /// object some create in the log names, valid or not, and every
    /// collection of the policy. An object here is under access control even
    /// when nobody owns it.
    homes: BTreeMap<(String, String), String>,
    /// Collection ID to the model its objects are checked under, encoded.
    models: BTreeMap<String, Vec<u8>>,
}

fn grant(relationship: &Relationship, subject: Subject) -> acp_rs::domain::Relationship {
    acp_rs::domain::Relationship::new(
        Object::new(
            relationship.resource.as_str(),
            relationship.object_id.as_str(),
        ),
        relationship.relation.as_str(),
        subject,
    )
}

impl ViewEntries {
    /// A tuple of the valid set, or an object's owner. A grant of a relation
    /// to a bare object is kept apart: the log never follows one.
    pub fn tuple(&mut self, policy_id: &str, relationship: Relationship) {
        if let Some(subject) = acp_view::subject(&relationship.subject, false) {
            self.grants.insert(acp_view::grant_key(
                policy_id,
                &grant(&relationship, subject),
            ));
            return;
        }
        if let TupleSubject::EntitySet {
            resource,
            object_id,
            relation,
        } = &relationship.subject
        {
            if relation.is_empty() {
                let subject = Subject::Object(Object::new(resource.as_str(), object_id.as_str()));
                self.inert.insert(acp_view::inert_key(
                    policy_id,
                    &grant(&relationship, subject),
                ));
            }
        }
    }

    /// A link a counting create carries: `relationship`'s subject is the
    /// linked object, with an empty relation.
    pub fn link(&mut self, policy_id: &str, relationship: Relationship) {
        if let Some(subject) = acp_view::subject(&relationship.subject, true) {
            self.grants.insert(acp_view::grant_key(
                policy_id,
                &grant(&relationship, subject),
            ));
        }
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

    /// How many grants acp.rs reads, links included.
    pub fn grant_count(&self) -> usize {
        self.grants.len()
    }
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Serialization(error.to_string())
}

impl TransactionZanzibarStore {
    /// Every entry under `prefix`, read without validation: the view is
    /// rewritten only by a judge whose own reads decide it.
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
        for (key, _) in self
            .entries_of(acp_view::grants_prefix(policy_id), true)
            .await?
        {
            view.grants.insert(key);
        }
        for (key, _) in self
            .entries_of(acp_view::inert_prefix(policy_id), true)
            .await?
        {
            view.inert.insert(key);
        }
        let homes = acp_view::homes_prefix(policy_id);
        for (key, value) in self.entries_of(homes.clone(), false).await? {
            let Some((resource, rest)) = key.get(homes.len()..).and_then(split_name) else {
                continue;
            };
            let Some((object, _)) = split_name(rest) else {
                continue;
            };
            view.homes.insert(
                (resource.to_owned(), object.to_owned()),
                String::from_utf8_lossy(&value).into_owned(),
            );
        }
        let models = acp_view::models_prefix(policy_id);
        for (key, value) in self.entries_of(models.clone().into_bytes(), false).await? {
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
        for (was, now) in [
            (&stored.grants, &wanted.grants),
            (&stored.inert, &wanted.inert),
        ] {
            for key in was.difference(now) {
                self.view.delete(key).await.map_err(failed)?;
            }
            for key in now.difference(was) {
                self.view.set(key, &[]).await.map_err(failed)?;
            }
        }
        let home = |(resource, object): &(String, String)| {
            acp_view::home_key(policy_id, &Object::new(resource.as_str(), object.as_str()))
        };
        for key in stored.homes.keys() {
            if !wanted.homes.contains_key(key) {
                self.view.delete(&home(key)).await.map_err(failed)?;
            }
        }
        for (key, collection) in &wanted.homes {
            if stored.homes.get(key) != Some(collection) {
                self.view
                    .set(&home(key), collection.as_bytes())
                    .await
                    .map_err(failed)?;
            }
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

    /// Keep `text` as the policy text of `revision`. A revision never
    /// changes, so the text is written blind: two writers write one value.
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

    /// The text of the revision in force for `collection_id` of `policy_id`,
    /// when the collection is in the view of the policy's log.
    pub async fn collection_policy_text(
        &self,
        policy_id: &str,
        collection_id: &str,
    ) -> Result<Option<String>> {
        let key = acp_view::model_key(policy_id, collection_id);
        let Some(choice) = self.get_value(key.as_bytes()).await? else {
            return Ok(None);
        };
        let choice: ModelChoice = serde_json::from_slice(choice.as_ref())?;
        let key = acp_view::text_key(policy_id, &choice.base);
        Ok(self
            .view
            .get_parts(key.as_bytes(), &[])
            .await
            .map_err(failed)?
            .map(|text| String::from_utf8_lossy(text.as_ref()).into_owned()))
    }

    /// The genesis text of the DAC policy `policy_id`, when the node holds it.
    pub async fn dac_policy_text(&self, policy_id: &str) -> Result<Option<String>> {
        let key = acp_view::policy_record_key(policy_id);
        Ok(self
            .get_value(key.as_bytes())
            .await?
            .map(|text| String::from_utf8_lossy(text.as_ref()).into_owned()))
    }

    /// Every DAC policy the node holds: its ID and genesis text.
    pub async fn dac_policy_texts(&self) -> Result<Vec<(String, String)>> {
        let options = IterOptions::new()
            .with_validation(self.validated())
            .with_prefix(acp_view::POLICY_RECORDS.as_bytes().to_vec());
        let mut iter = self.view.iterator(options).await.map_err(failed)?;
        let mut found = Vec::new();
        while let Some(kv) = iter.next().await.map_err(failed)? {
            let id = String::from_utf8_lossy(&kv.key[acp_view::POLICY_RECORDS.len()..]);
            found.push((
                id.into_owned(),
                String::from_utf8_lossy(&kv.value).into_owned(),
            ));
        }
        Ok(found)
    }

    /// Keep `text` as the record of the DAC policy `policy_id`, its genesis.
    /// A policy ID names one genesis, so the record is written blind.
    pub async fn keep_dac_policy(&self, policy_id: &str, text: &str) -> Result<()> {
        let key = acp_view::policy_record_key(policy_id);
        self.view
            .set(key.as_bytes(), text.as_bytes())
            .await
            .map_err(failed)
    }
}

/// One length-prefixed name of a view key, and what follows it.
fn split_name(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let colon = bytes.iter().position(|b| *b == b':')?;
    let len: usize = std::str::from_utf8(&bytes[..colon]).ok()?.parse().ok()?;
    let name = bytes.get(colon + 1..colon + 1 + len)?;
    Some((std::str::from_utf8(name).ok()?, &bytes[colon + 1 + len..]))
}
