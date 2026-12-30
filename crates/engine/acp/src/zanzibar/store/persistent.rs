//! Persistent Zanzibar store backed by any Store implementation.

use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use storage::corekv::RetryOptions;
use storage::corekv::{IterOptions, Reader, Store, Writer};
use storage::namespace::{Namespace, NamespacedStore};
#[cfg(not(target_arch = "wasm32"))]
use storage::RegolithStore;

use identity::Did;
use zanzibar::error::{Error, Result};
use zanzibar::store::ZanzibarStore;
#[cfg(not(target_arch = "wasm32"))]
use zanzibar::store::{ScopeAttempt, ScopeOutcome};
use zanzibar::types::{ObjectRef, Policy, Relationship, Subject};

/// Persistent Zanzibar store backed by any Store implementation.
pub struct PersistentZanzibarStore {
    store: NamespacedStore,
    /// Filled once the policy counter is known to cover every stored policy.
    counter_seeded: regolith::sync::OnceCell<()>,
}

impl PersistentZanzibarStore {
    /// Create from an existing Store with ACP namespace isolation.
    pub fn from_store<S>(store: Arc<S>) -> Self
    where
        S: Store + 'static,
    {
        Self {
            store: NamespacedStore::new(store, Namespace::Acpstore),
            counter_seeded: regolith::sync::OnceCell::new(),
        }
    }

    /// A store written before the counter key existed holds policies but no
    /// counter, and allocating from zero there would mint an ID already in
    /// use. Such a counter is seeded by reserving one value per stored policy
    /// (the NAC policy's ID is a constant and never consumed one). A
    /// reservation only moves the counter forward, so two seeders leave a gap
    /// and never a repeat.
    async fn seed_policy_counter(&self) -> Result<()> {
        let txn = self.store.new_txn(true).await.map_err(|e| {
            Error::Serialization(format!("seed policy counter: create transaction: {}", e))
        })?;
        if txn
            .has(POLICY_COUNTER_KEY.as_bytes())
            .await
            .map_err(|e| Error::Serialization(format!("seed policy counter: get: {}", e)))?
        {
            return Ok(());
        }
        let iter_opts = IterOptions::new()
            .with_prefix(POLICY_PREFIX.as_bytes().to_vec())
            .with_keys_only(true);
        let mut iter = txn.iterator(iter_opts).await.map_err(|e| {
            Error::Serialization(format!("seed policy counter: create iterator: {}", e))
        })?;
        let nac_policy_key = Self::policy_key(crate::nac::NODE_POLICY_ID);
        let mut spent = 0u64;
        while let Some(kv) = iter
            .next()
            .await
            .map_err(|e| Error::Serialization(format!("seed policy counter: iterate: {}", e)))?
        {
            if !kv.key.ends_with(nac_policy_key.as_bytes()) {
                spent += 1;
            }
        }
        if spent > 0 {
            self.store
                .allocate(POLICY_COUNTER_KEY.as_bytes(), spent)
                .await
                .map_err(|error| Error::Serialization(error.to_string()))?;
        }
        Ok(())
    }
}

// A path is only openable off-wasm; a browser store comes from OPFS or memory.
#[cfg(not(target_arch = "wasm32"))]
impl PersistentZanzibarStore {
    /// Open a persistent store at the given path.
    pub fn open(path: &std::path::Path) -> crate::Result<Self> {
        let store = RegolithStore::open(path)
            .map_err(|e| crate::Error::Scope(Error::Serialization(e.to_string())))?;
        Ok(Self::from_store(Arc::new(store)))
    }
}

/// Key holding the last issued policy-ID counter.
const POLICY_COUNTER_KEY: &str = "/zanzibar/counter";

const POLICY_PREFIX: &str = "/zanzibar/policy/";

impl PersistentZanzibarStore {
    fn policy_key(policy_id: &str) -> String {
        format!("{}{}", POLICY_PREFIX, policy_id)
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
impl ZanzibarStore for PersistentZanzibarStore {
    fn supports_transactions(&self) -> bool {
        true
    }

    // NAC is the only caller, and no wasm client runs NAC, so the browser
    // keeps the default and builds no shared handle to a single-thread txn.
    #[cfg(not(target_arch = "wasm32"))]
    async fn transact(
        &self,
        max_attempts: u32,
        mut attempt: ScopeAttempt,
    ) -> Result<Option<ScopeOutcome>> {
        let won = datastore::transact(
            self.store.inner(),
            RetryOptions::new(max_attempts),
            move |txn| {
                let scope: Arc<dyn ZanzibarStore> = Arc::new(
                    super::transaction::TransactionZanzibarStore::new(txn.acpstore()),
                );
                let tried = attempt(scope);
                Box::pin(async move {
                    match tried.await {
                        Ok(value) => Ok(value),
                        Err(refusal) => Err(datastore::Error::Abort(refusal)),
                    }
                })
            },
        )
        .await;
        match won {
            Ok(value) => Ok(Some(Ok(value))),
            Err(error) => match error.into_abort() {
                Ok(refusal) => Ok(Some(Err(refusal))),
                Err(datastore::Error::Exhausted(conflict)) => {
                    Err(Error::TransactionConflict(conflict.to_string()))
                }
                Err(datastore::Error::Engine(source)) if source.is_txn_conflict() => {
                    Err(Error::TransactionConflict(source.to_string()))
                }
                Err(other) => Err(Error::Serialization(other.to_string())),
            },
        }
    }

    async fn begin_scope(
        &self,
        readonly: bool,
    ) -> Result<Option<Box<dyn zanzibar::store::ZanzibarScope>>> {
        let txn = datastore::BasicTxn::new(self.store.inner(), 0, readonly)
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?;
        Ok(Some(Box::new(super::transaction::OwnedZanzibarScope(txn))))
    }

    async fn store_policy(&self, policy: &Policy) -> Result<()> {
        let mut txn = self.store.new_txn(false).await.map_err(|e| {
            Error::Serialization(format!("store_policy: create transaction: {}", e))
        })?;

        let key = Self::policy_key(&policy.id);
        let value = serde_json::to_vec(policy)?;
        if let Some(existing) = txn
            .get(key.as_bytes())
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?
        {
            if existing.as_ref() != value.as_slice() {
                return Err(Error::PolicyAlreadyExists(policy.id.clone()));
            }
            return Ok(());
        }

        txn.set(key.as_bytes(), &value)
            .await
            .map_err(|e| Error::Serialization(format!("store_policy: set key {}: {}", key, e)))?;

        txn.commit()
            .await
            .map_err(|e| Error::Serialization(format!("store_policy: commit: {}", e)))?;

        Ok(())
    }

    async fn replace_policy(&self, policy: &Policy) -> Result<bool> {
        // Compare and write in one transaction: a concurrent purge or upgrade
        // either commits first (this try then reads its result and decides
        // again) or loses to this write. A conflict is retried by the caller,
        // not flattened, so a startup upgrade never fails on one.
        let key = Self::policy_key(&policy.id);
        let value = serde_json::to_vec(policy)?;
        let mut txn = self.store.new_txn(false).await.map_err(|e| {
            Error::Serialization(format!("replace_policy: create transaction: {}", e))
        })?;
        let existing = txn
            .get(key.as_bytes())
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?;
        let Some(existing) = existing else {
            // No stored body: nothing to upgrade, and writing one here would
            // create a policy with no owner.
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
        // Overwrite the body in place. Relationships live under
        // `/zanzibar/<policy>/rel/`, apart from the body key, so they are
        // untouched.
        txn.set(key.as_bytes(), &value)
            .await
            .map_err(|e| Error::Serialization(format!("replace_policy: set key: {}", e)))?;
        txn.commit().await.map_err(|error| {
            if error.is_txn_conflict() {
                Error::TransactionConflict(error.to_string())
            } else {
                Error::Serialization(error.to_string())
            }
        })?;
        Ok(true)
    }

    async fn get_policy(&self, policy_id: &str) -> Result<Option<Policy>> {
        let txn =
            self.store.new_txn(true).await.map_err(|e| {
                Error::Serialization(format!("get_policy: create transaction: {}", e))
            })?;

        let key = Self::policy_key(policy_id);

        match txn
            .get(key.as_bytes())
            .await
            .map_err(|e| Error::Serialization(format!("get_policy: get key {}: {}", key, e)))?
        {
            Some(data) => {
                let policy: Policy = serde_json::from_slice(&data)?;
                Ok(Some(policy))
            }
            None => Ok(None),
        }
    }

    async fn has_policy(&self, policy_id: &str) -> Result<bool> {
        let txn =
            self.store.new_txn(true).await.map_err(|e| {
                Error::Serialization(format!("has_policy: create transaction: {}", e))
            })?;
        txn.has(Self::policy_key(policy_id).as_bytes())
            .await
            .map_err(|e| Error::Serialization(format!("has_policy: {}", e)))
    }

    async fn list_policies(&self) -> Result<Vec<Policy>> {
        let txn = self.store.new_txn(true).await.map_err(|e| {
            Error::Serialization(format!("list_policies: create transaction: {}", e))
        })?;

        let iter_opts = IterOptions::new().with_prefix(POLICY_PREFIX.as_bytes().to_vec());

        let mut iter = txn
            .iterator(iter_opts)
            .await
            .map_err(|e| Error::Serialization(format!("list_policies: create iterator: {}", e)))?;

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
        self.counter_seeded
            .get_or_try_init(self.seed_policy_counter())
            .await?;
        self.store
            .allocate(POLICY_COUNTER_KEY.as_bytes(), 1)
            .await
            .map(|range| range.start)
            .map_err(|error| Error::Serialization(error.to_string()))
    }

    async fn delete_policy(&self, policy_id: &str) -> Result<bool> {
        let mut txn = self
            .store
            .new_txn(false)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let key = Self::policy_key(policy_id);

        let exists = txn
            .has(key.as_bytes())
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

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
            for prefix in [
                format!("/zanzibar/{}/rel/", policy_id),
                format!("/zanzibar/{}/subject-index/", policy_id),
                format!("/zanzibar/{}/awaited/", policy_id),
            ] {
                let iter_opts = IterOptions::new().with_prefix(prefix.into_bytes());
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
        }

        txn.commit()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        Ok(exists)
    }

    async fn store_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        let mut txn = self
            .store
            .new_txn(false)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let key = Self::relationship_key(policy_id, rel);
        let value = serde_json::to_vec(rel)?;

        txn.set(key.as_bytes(), &value)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        // Its subject-first index entry, in the same transaction, for the
        // tuples the deciding scan reads: the revoke scan reads only this
        // index. Any other tuple — a DAC document relationship, a collection
        // `reader` — carries none.
        if super::indexed(policy_id, rel) {
            txn.set(
                Self::index_key(policy_id, rel).as_bytes(),
                rel.object_id.as_bytes(),
            )
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        }

        txn.commit()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        Ok(())
    }

    async fn store_relationship_index(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        if !super::indexed(policy_id, rel) {
            return Ok(());
        }
        let mut txn = self
            .store
            .new_txn(false)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        // Blind write of one key: the index entry of a tuple that is already
        // there is written again, and conflicts with nothing around it.
        txn.set(
            Self::index_key(policy_id, rel).as_bytes(),
            rel.object_id.as_bytes(),
        )
        .await
        .map_err(|e| Error::Serialization(e.to_string()))?;
        txn.commit()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        Ok(())
    }

    async fn delete_relationship_index(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        if !super::indexed(policy_id, rel) {
            return Ok(());
        }
        let mut txn = self
            .store
            .new_txn(false)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        txn.delete(Self::index_key(policy_id, rel).as_bytes())
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        txn.commit()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        Ok(())
    }

    async fn delete_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<bool> {
        let mut txn = self
            .store
            .new_txn(false)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let key = Self::relationship_key(policy_id, rel);

        let exists = txn
            .has(key.as_bytes())
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        if exists {
            txn.delete(key.as_bytes())
                .await
                .map_err(|e| Error::Serialization(e.to_string()))?;
            if super::indexed(policy_id, rel) {
                txn.delete(Self::index_key(policy_id, rel).as_bytes())
                    .await
                    .map_err(|e| Error::Serialization(e.to_string()))?;
            }
        }

        txn.commit()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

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
        let txn = self
            .store
            .new_txn(true)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let rel = Relationship::new(resource, object_id, relation, subject.clone());
        let key = Self::relationship_key(policy_id, &rel);

        txn.has(key.as_bytes())
            .await
            .map_err(|e| Error::Serialization(e.to_string()))
    }

    async fn check_permission_direct(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Did,
    ) -> Result<bool> {
        let txn = self
            .store
            .new_txn(true)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let direct = Relationship::with_entity(resource, object_id, relation, subject.clone());
        let direct_key = Self::relationship_key(policy_id, &direct);

        if txn
            .has(direct_key.as_bytes())
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?
        {
            return Ok(true);
        }

        let wildcard = Relationship::new(resource, object_id, relation, Subject::Wildcard);
        let wildcard_key = Self::relationship_key(policy_id, &wildcard);

        if txn
            .has(wildcard_key.as_bytes())
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?
        {
            return Ok(true);
        }

        let prefix = Self::relation_prefix(policy_id, resource, object_id, relation);
        let iter_opts = IterOptions::new().with_prefix(prefix.into_bytes());

        let mut iter = txn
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
        let txn = self
            .store
            .new_txn(true)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let prefix = Self::relation_prefix(policy_id, resource, object_id, relation);
        let iter_opts = IterOptions::new().with_prefix(prefix.into_bytes());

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
        let mut txn = self
            .store
            .new_txn(false)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let prefix = Self::relationship_prefix(policy_id, resource, object_id);
        let iter_opts = IterOptions::new().with_prefix(prefix.clone().into_bytes());

        // The prefix holds the tuples alone: a subject-first index entry lives
        // under `/subject-index/`, outside it. The loop below reads each tuple
        // it finds and deletes that tuple's index entry beside it.
        let mut keys_to_delete = Vec::new();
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
                keys_to_delete.push(kv.key);
            }
        }

        for key in keys_to_delete {
            let value = txn
                .get(&key)
                .await
                .map_err(|e| Error::Serialization(e.to_string()))?;
            if let Some(value) = value {
                let rel: Relationship = serde_json::from_slice(&value)?;
                if super::indexed(policy_id, &rel) {
                    txn.delete(Self::index_key(policy_id, &rel).as_bytes())
                        .await
                        .map_err(|e| Error::Serialization(e.to_string()))?;
                }
            }
            txn.delete(&key)
                .await
                .map_err(|e| Error::Serialization(e.to_string()))?;
        }

        txn.commit()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        Ok(())
    }

    /// Every object of `resource` whose `relation` names `subject`. The scan
    /// decides the set, so it is validated: a tuple landing in the scanned
    /// range that commits first aborts the caller.
    async fn objects_with_relation_subject(
        &self,
        _policy_id: &str,
        _resource: &str,
        _relation: &str,
        _subject: &Subject,
    ) -> Result<Vec<String>> {
        // A standalone store has no caller transaction to validate the scan
        // in, so it cannot decide this set; the transaction-bound store does.
        Err(Error::DecidingScanOutsideTransaction)
    }

    async fn awaits_owner(&self, policy_id: &str, resource: &str, object_id: &str) -> Result<bool> {
        let txn = self
            .store
            .new_txn(true)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        let prefix = super::transaction::TransactionZanzibarStore::awaited_prefix(
            policy_id, resource, object_id,
        );
        let opts = IterOptions::new()
            .with_keys_only(true)
            .with_prefix(prefix.into_bytes());
        let mut iter = txn
            .iterator(opts)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;
        Ok(iter
            .next()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?
            .is_some())
    }
}
