//! Zanzibar reads and writes bound to the authorized database transaction.
//! The caller owns commit/discard; no operation opens or commits another transaction.
use datastore::NamespaceView;
use identity::Did;
use storage::corekv::IterOptions;
use zanzibar::error::{Error, Result};
use zanzibar::store::ZanzibarStore;
use zanzibar::types::{ObjectRef, Policy, Relationship, Subject};

pub struct TransactionZanzibarStore {
    view: NamespaceView,
    validated: bool,
}
const POLICY_PREFIX: &str = "/zanzibar/policy/";
impl TransactionZanzibarStore {
    pub fn new(view: NamespaceView) -> Self {
        Self {
            view,
            validated: true,
        }
    }

    /// A store whose reads stay at the transaction snapshot without taking
    /// part in its commit validation.
    pub fn new_unvalidated(view: NamespaceView) -> Self {
        Self {
            view,
            validated: false,
        }
    }

    /// Read a point value. Unlike `get_parts` with named parts, an unvalidated
    /// read cannot make the transaction conflict.
    async fn get_value(&self, key: &[u8]) -> Result<Option<impl AsRef<[u8]>>> {
        let value = if self.validated {
            self.view.get(key).await
        } else {
            self.view.get_parts(key, &[]).await
        };
        value.map_err(|error| Error::Serialization(error.to_string()))
    }

    async fn has_value(&self, key: &[u8]) -> Result<bool> {
        Ok(self.get_value(key).await?.is_some())
    }

    /// Whether the store holds `relationship` under `policy_id`, read for a
    /// decision of a transaction that may write nothing: the read is
    /// validated at its commit whether or not it writes, so a removal of the
    /// relationship that commits first makes the transaction run again.
    pub async fn has_relationship_for_update(
        &self,
        policy_id: &str,
        relationship: &Relationship,
    ) -> Result<bool> {
        let key = Self::relationship_key(policy_id, relationship);
        Ok(self
            .view
            .get_for_update(key.as_bytes())
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?
            .is_some())
    }

    /// A write to a tuple of the node's own access control object: the
    /// transaction owes what its [`datastore::NodeAccessWrites`] asks at
    /// commit, which rebuilds the edge snapshot. A collection tuple is not in
    /// that snapshot (it holds the node object's tuples only), so writing one
    /// does not withdraw it.
    fn written(&self, policy_id: &str, resource: &str) -> Result<()> {
        if policy_id != crate::nac::NODE_POLICY_ID || resource != crate::nac::NODE_RESOURCE_NAME {
            return Ok(());
        }
        self.view
            .node_access_written()
            .map_err(|error| Error::Serialization(error.to_string()))
    }
    fn policy_key(policy_id: &str) -> String {
        format!("{}{}", POLICY_PREFIX, policy_id)
    }

    /// The prefixes holding a policy's objects: its relationship tuples, the
    /// subject-first index entries written beside them, and the records of
    /// objects awaiting their owner.
    fn policy_key_prefixes(policy_id: &str) -> [String; 3] {
        [
            format!("/zanzibar/{}/rel/", policy_id),
            format!("/zanzibar/{}/subject-index/", policy_id),
            format!("/zanzibar/{}/awaited/", policy_id),
        ]
    }

    /// The prefix of the records that `object_id` of `resource` awaits its
    /// owner, one per holder: an object ID holds no `/`, so it names that
    /// object's records alone.
    pub(super) fn awaited_prefix(policy_id: &str, resource: &str, object_id: &str) -> String {
        format!("/zanzibar/{policy_id}/awaited/{resource}/{object_id}/")
    }

    /// The record that `object_id` of `resource` awaits its owner for
    /// `holder`.
    fn awaited_key(policy_id: &str, resource: &str, object_id: &str, holder: &[u8]) -> Vec<u8> {
        let mut key = Self::awaited_prefix(policy_id, resource, object_id).into_bytes();
        key.extend_from_slice(holder);
        key
    }

    /// Records, in this transaction, that `object_id` of `resource` awaits
    /// its owner, for `holder`: until every holder's record is released,
    /// local document access control lets nobody act on the object while it
    /// has no owner ([`ZanzibarStore::awaits_owner`]). A backup import writes
    /// one, with its header as `holder`, before it commits a document it
    /// creates (`defra.backup.car.import.access_control`). A blind write: it
    /// decides nothing, and each holder's record is its own, so one import's
    /// release never opens what another still holds.
    pub async fn await_owner(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        holder: &[u8],
    ) -> Result<()> {
        self.view
            .set(
                &Self::awaited_key(policy_id, resource, object_id, holder),
                &[],
            )
            .await
            .map_err(|error| Error::Serialization(error.to_string()))
    }

    /// Takes away `holder`'s record that `object_id` awaits its owner. The
    /// records other holders wrote stay theirs to release.
    pub async fn release_owner(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        holder: &[u8],
    ) -> Result<()> {
        self.view
            .delete(&Self::awaited_key(policy_id, resource, object_id, holder))
            .await
            .map_err(|error| Error::Serialization(error.to_string()))
    }

    /// Whether `holder`'s record that `object_id` awaits its owner is here:
    /// a purge takes every holder's away, so a backup import's release
    /// tells a record written again after a purge from a stale index entry
    /// (`defra.backup.car.import.access_control`).
    pub async fn awaits_owner_for(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        holder: &[u8],
    ) -> Result<bool> {
        self.has_value(&Self::awaited_key(policy_id, resource, object_id, holder))
            .await
    }

    /// Takes away every record that `object_id` awaits its owner, whoever
    /// wrote it: for an object this node no longer holds, purged, so one
    /// added again under the same ID awaits nothing.
    pub async fn forget_awaited(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> Result<()> {
        let opts = IterOptions::new()
            .with_validation(self.validated)
            .with_keys_only(true)
            .with_prefix(Self::awaited_prefix(policy_id, resource, object_id).into_bytes());
        let mut iter = self
            .view
            .iterator(opts)
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?;
        let mut keys = Vec::new();
        while let Some(kv) = iter
            .next()
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?
        {
            keys.push(kv.key);
        }
        drop(iter);
        for key in keys {
            self.view
                .delete(&key)
                .await
                .map_err(|error| Error::Serialization(error.to_string()))?;
        }
        Ok(())
    }

    /// The prefix of every record that an object of `resource` awaits its
    /// owner under `policy_id`: `<object>/<holder>` follows it. A backup
    /// export writes each it covers as an `awaited` state record
    /// (`defra.backup.car.format.state`).
    pub fn awaited_resource_prefix(policy_id: &str, resource: &str) -> String {
        format!("/zanzibar/{policy_id}/awaited/{resource}/")
    }

    fn relationship_key(policy_id: &str, rel: &Relationship) -> String {
        format!("/zanzibar/{}{}", policy_id, rel.storage_key())
    }

    fn index_key(policy_id: &str, rel: &Relationship) -> String {
        format!("/zanzibar/{}{}", policy_id, rel.subject_index_key())
    }

    fn relationship_prefix(policy_id: &str, resource: &str, object_id: &str) -> String {
        format!(
            "/zanzibar/{}{}",
            policy_id,
            Relationship::object_prefix(resource, object_id)
        )
    }

    fn relation_prefix(policy_id: &str, resource: &str, object_id: &str, relation: &str) -> String {
        format!(
            "/zanzibar/{}{}",
            policy_id,
            Relationship::relation_prefix(resource, object_id, relation)
        )
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl ZanzibarStore for TransactionZanzibarStore {
    fn supports_transactions(&self) -> bool {
        true
    }
    async fn store_policy(&self, policy: &Policy) -> Result<()> {
        let key = Self::policy_key(&policy.id);
        let value = serde_json::to_vec(policy)?;
        if let Some(existing) = self.get_value(key.as_bytes()).await? {
            if existing.as_ref() != value.as_slice() {
                return Err(Error::PolicyAlreadyExists(policy.id.clone()));
            }
            return Ok(());
        }

        self.view
            .set(key.as_bytes(), &value)
            .await
            .map_err(|e| Error::Serialization(format!("store_policy: set key {}: {}", key, e)))?;

        self.written(&policy.id, crate::nac::NODE_RESOURCE_NAME)
    }

    async fn replace_policy(&self, policy: &Policy) -> Result<bool> {
        let key = Self::policy_key(&policy.id);
        let value = serde_json::to_vec(policy)?;
        let Some(existing) = self.get_value(key.as_bytes()).await? else {
            // No stored body in this view: nothing to upgrade, and writing one
            // here would create a policy with no owner.
            return Ok(false);
        };
        if existing.as_ref() == value.as_slice() {
            return Ok(false);
        }
        // A body that is not a policy is not one an older build wrote: refuse
        // it instead of overwriting bytes this code cannot read.
        serde_json::from_slice::<Policy>(existing.as_ref()).map_err(|error| {
            Error::InvalidPolicy(format!(
                "stored policy '{}' does not parse as a policy: {}",
                policy.id, error
            ))
        })?;
        self.view
            .set(key.as_bytes(), &value)
            .await
            .map_err(|e| Error::Serialization(format!("replace_policy: set key: {}", e)))?;
        self.written(&policy.id, crate::nac::NODE_RESOURCE_NAME)?;
        Ok(true)
    }

    async fn get_policy(&self, policy_id: &str) -> Result<Option<Policy>> {
        let key = Self::policy_key(policy_id);

        match self.get_value(key.as_bytes()).await? {
            Some(data) => {
                let policy: Policy = serde_json::from_slice(data.as_ref())?;
                Ok(Some(policy))
            }
            None => Ok(None),
        }
    }

    async fn has_policy(&self, policy_id: &str) -> Result<bool> {
        self.has_value(Self::policy_key(policy_id).as_bytes()).await
    }

    async fn list_policies(&self) -> Result<Vec<Policy>> {
        let iter_opts = IterOptions::new()
            .with_validation(self.validated)
            .with_prefix(POLICY_PREFIX.as_bytes().to_vec());

        let mut iter =
            self.view.iterator(iter_opts).await.map_err(|e| {
                Error::Serialization(format!("list_policies: create iterator: {}", e))
            })?;

        let mut policies = Vec::new();
        while let Some(kv) = iter
            .next()
            .await
            .map_err(|e| Error::Serialization(format!("list_policies: iterate: {}", e)))?
        {
            let policy: Policy = serde_json::from_slice(&kv.value)?;
            policies.push(policy);
        }

        Ok(policies)
    }

    async fn next_policy_counter(&self) -> Result<u64> {
        Err(Error::Serialization(
            "policy IDs must be allocated before the mutation transaction".into(),
        ))
    }

    async fn delete_policy(&self, policy_id: &str) -> Result<bool> {
        let txn = &self.view;

        let key = Self::policy_key(policy_id);

        let exists = self.has_value(key.as_bytes()).await?;

        if exists {
            txn.delete(key.as_bytes())
                .await
                .map_err(|e| Error::Serialization(e.to_string()))?;

            // The policy's relationship tuples (`/rel/`), their subject-first
            // index entries (`/subject-index/`) and the records of objects
            // awaiting their owner (`/awaited/`) live under three prefixes.
            // Deleting one family alone leaves the others orphaned, and a
            // later `remove_admin` would read a stale entry.
            let mut keys_to_delete = Vec::new();
            for prefix in Self::policy_key_prefixes(policy_id) {
                let iter_opts = IterOptions::new()
                    .with_validation(self.validated)
                    .with_prefix(prefix.into_bytes());
                let mut iter = txn
                    .iterator(iter_opts)
                    .await
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                while let Some(kv) = iter
                    .next()
                    .await
                    .map_err(|e| Error::Serialization(e.to_string()))?
                {
                    keys_to_delete.push(kv.key);
                }
            }

            for key in keys_to_delete {
                txn.delete(&key)
                    .await
                    .map_err(|e| Error::Serialization(e.to_string()))?;
            }
            self.written(policy_id, crate::nac::NODE_RESOURCE_NAME)?;
        }

        Ok(exists)
    }

    async fn store_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        let txn = &self.view;

        let key = Self::relationship_key(policy_id, rel);
        let value = serde_json::to_vec(rel)?;

        txn.set(key.as_bytes(), &value)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        self.store_relationship_index(policy_id, rel).await?;

        self.written(policy_id, &rel.resource)
    }

    /// The subject-first index entry, written blind in the caller's
    /// transaction: it conflicts with no tuple around it, only with a revoke
    /// that scans the same subject. Only the tuples the deciding scan reads
    /// carry an entry, as `super::indexed` decides.
    async fn store_relationship_index(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        if !super::indexed(policy_id, rel) {
            return Ok(());
        }
        self.view
            .set(
                Self::index_key(policy_id, rel).as_bytes(),
                rel.object_id.as_bytes(),
            )
            .await
            .map_err(|e| Error::Serialization(e.to_string()))
    }

    /// Remove the subject-first index entry, in the caller's transaction.
    async fn delete_relationship_index(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        if !super::indexed(policy_id, rel) {
            return Ok(());
        }
        self.view
            .delete(Self::index_key(policy_id, rel).as_bytes())
            .await
            .map_err(|e| Error::Serialization(e.to_string()))
    }

    async fn delete_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<bool> {
        let txn = &self.view;

        let key = Self::relationship_key(policy_id, rel);

        let exists = self.has_value(key.as_bytes()).await?;

        if exists {
            txn.delete(key.as_bytes())
                .await
                .map_err(|e| Error::Serialization(e.to_string()))?;
            self.delete_relationship_index(policy_id, rel).await?;
            self.written(policy_id, &rel.resource)?;
        }

        Ok(exists)
    }

    async fn has_relationship(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<bool> {
        let rel = Relationship::new(resource, object_id, relation, subject.clone());
        let key = Self::relationship_key(policy_id, &rel);

        self.has_value(key.as_bytes()).await
    }

    async fn check_permission_direct(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Did,
    ) -> Result<bool> {
        let direct = Relationship::with_entity(resource, object_id, relation, subject.clone());
        let direct_key = Self::relationship_key(policy_id, &direct);

        if self.has_value(direct_key.as_bytes()).await? {
            return Ok(true);
        }

        let wildcard = Relationship::new(resource, object_id, relation, Subject::Wildcard);
        let wildcard_key = Self::relationship_key(policy_id, &wildcard);

        if self.has_value(wildcard_key.as_bytes()).await? {
            return Ok(true);
        }

        let prefix = Self::relation_prefix(policy_id, resource, object_id, relation);
        let iter_opts = IterOptions::new()
            .with_validation(self.validated)
            .with_prefix(prefix.into_bytes());

        let mut iter = self
            .view
            .iterator(iter_opts)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        while let Some(kv) = iter
            .next()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?
        {
            let rel: Relationship = serde_json::from_slice(&kv.value)?;
            if rel.subject.is_typed_wildcard() {
                return Ok(true);
            }
        }

        Ok(false)
    }

    async fn get_relation_subjects(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<Subject>> {
        let txn = &self.view;

        let prefix = Self::relation_prefix(policy_id, resource, object_id, relation);
        let iter_opts = IterOptions::new()
            .with_validation(self.validated)
            .with_prefix(prefix.into_bytes());

        let mut iter = txn
            .iterator(iter_opts)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let mut subjects = Vec::new();

        while let Some(kv) = iter
            .next()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?
        {
            let rel: Relationship = serde_json::from_slice(&kv.value)?;
            subjects.push(rel.subject);
        }

        Ok(subjects)
    }

    async fn get_relation_targets(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<ObjectRef>> {
        let subjects = self
            .get_relation_subjects(policy_id, resource, object_id, relation)
            .await?;

        let targets: Vec<_> = subjects
            .into_iter()
            .filter_map(|s| match s {
                Subject::EntitySet {
                    resource,
                    object_id,
                    ..
                } => Some(ObjectRef::new(resource, object_id)),
                _ => None,
            })
            .collect();

        Ok(targets)
    }

    async fn delete_object_relationships(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> Result<()> {
        let txn = &self.view;

        let prefix = Self::relationship_prefix(policy_id, resource, object_id);
        let iter_opts = IterOptions::new()
            .with_validation(self.validated)
            .with_prefix(prefix.clone().into_bytes());

        let mut tuples = Vec::new();
        {
            let mut iter = txn
                .iterator(iter_opts)
                .await
                .map_err(|e| Error::Serialization(e.to_string()))?;

            while let Some(kv) = iter
                .next()
                .await
                .map_err(|e| Error::Serialization(e.to_string()))?
            {
                tuples.push(kv);
            }
        }

        let deleted = !tuples.is_empty();
        for tuple in tuples {
            txn.delete(&tuple.key)
                .await
                .map_err(|e| Error::Serialization(e.to_string()))?;
            // The stored relationship names its subject: take its
            // subject-first index entry with it. A value this store wrote
            // always parses; one that does not fails here instead of leaving
            // an index entry pointing at a tuple that is gone.
            let rel: Relationship = serde_json::from_slice(&tuple.value)?;
            self.delete_relationship_index(policy_id, &rel).await?;
        }
        if deleted {
            self.written(policy_id, resource)?;
        }

        Ok(())
    }

    /// Every object of `resource` whose `relation` names `subject`, read in
    /// the caller's transaction. The scan decides the set, so it is always
    /// validated there: a tuple landing in the scanned range that commits
    /// first aborts the caller.
    async fn objects_with_relation_subject(
        &self,
        policy_id: &str,
        resource: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<Vec<String>> {
        // Only the tuples `indexed` names have a subject-first entry, and a
        // collection's `owner` is the only one: any other shape would scan an
        // empty range and answer "none", which a caller cannot tell from a
        // real empty set. Refuse it instead, so a new query shape adds its
        // index rather than reading a wrong answer.
        let probe = Relationship::new(resource, "", relation, subject.clone());
        if !super::indexed(policy_id, &probe) {
            return Err(Error::UnsupportedRelationshipQuery(format!(
                "no subject index for {resource}#{relation} in policy {policy_id}"
            )));
        }
        // One subject's index entries for `relation` on `resource`:
        // `/zanzibar/{policy}/subject-index/{resource}/{relation}/{subject}/{object}`.
        // The range names only what this subject holds, so a revoke that
        // decides this set conflicts with a write that could change it and
        // with nothing else; validation makes a concurrent add by the same
        // subject abort the revoke rather than land behind it.
        let prefix = format!(
            "/zanzibar/{}{}",
            policy_id,
            Relationship::subject_index_prefix(resource, relation, subject)
        );
        let iter_opts = IterOptions::new()
            .with_validation(true)
            .with_prefix(prefix.clone().into_bytes());
        let mut iter = self
            .view
            .iterator(iter_opts)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        let mut objects = Vec::new();
        while let Some(kv) = iter
            .next()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?
        {
            if let Ok(object_id) = std::str::from_utf8(&kv.value) {
                objects.push(object_id.to_string());
            }
        }
        Ok(objects)
    }

    async fn awaits_owner(&self, policy_id: &str, resource: &str, object_id: &str) -> Result<bool> {
        let opts = IterOptions::new()
            .with_validation(self.validated)
            .with_keys_only(true)
            .with_prefix(Self::awaited_prefix(policy_id, resource, object_id).into_bytes());
        let mut iter = self
            .view
            .iterator(opts)
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?;
        Ok(iter
            .next()
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?
            .is_some())
    }
}

pub(super) struct OwnedZanzibarScope(pub datastore::BasicTxn);

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl zanzibar::store::ZanzibarScope for OwnedZanzibarScope {
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn store(&self) -> std::sync::Arc<dyn ZanzibarStore> {
        std::sync::Arc::new(TransactionZanzibarStore::new(self.0.acpstore()))
    }
    async fn commit(self: Box<Self>) -> Result<()> {
        self.0.commit().await.map_err(|error| match error {
            datastore::Error::Storage(source) if source.is_txn_conflict() => {
                Error::TransactionConflict(source.to_string())
            }
            other => Error::Serialization(other.to_string()),
        })
    }
}
