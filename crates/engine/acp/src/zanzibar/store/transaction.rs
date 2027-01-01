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

pub(crate) trait LoadFastPathsCallback<T, Fut>: FnOnce() -> Fut
where
    Fut: std::future::Future<Output = crate::Result<(T, bool, bool, Vec<String>)>>,
{
}

impl<Callback, T, Fut> LoadFastPathsCallback<T, Fut> for Callback
where
    Callback: FnOnce() -> Fut + ?Sized,
    Fut: std::future::Future<Output = crate::Result<(T, bool, bool, Vec<String>)>>,
{
}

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

    /// Point lookup for whether a raw Zanzibar key exists in the transaction snapshot.
    pub(crate) async fn has_raw_key(&self, key: &[u8]) -> Result<bool> {
        self.has_value(key).await
    }

    /// Inspect all stored tuples on one object prefix (`/zanzibar/<policy>/rel/<resource>/<object>/`)
    /// in a single keys-only prefix scan without JSON deserialization.
    ///
    /// Returns `(has_owner, matches_owner, matches_direct_grant, has_non_owner_tuple)`.
    pub(crate) async fn scan_object_access_summary(
        &self,
        prefix: &[u8],
        actor_hash: Option<&str>,
        wildcard_hash: &str,
        direct_grant_relations: &[String],
    ) -> Result<(bool, bool, bool, bool)> {
        let prefix_len = prefix.len();
        let iter_opts = IterOptions::new()
            .with_validation(self.validated)
            .with_keys_only(true)
            .with_prefix(prefix.to_vec());
        let mut iter = self
            .view
            .iterator(iter_opts)
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?;

        let mut has_owner = false;
        let mut matches_owner = false;
        let mut matches_direct_grant = false;
        let mut has_non_owner = false;

        while let Some(kv) = iter
            .next()
            .await
            .map_err(|e| Error::Serialization(e.to_string()))?
        {
            // Key format: `/zanzibar/{policy_id}/rel/{resource}/{object_id}/{relation}/{subject_hash}`
            // NamespaceView strips the namespace prefix, so `kv.key` starts with `prefix`.
            let Some(tail) = kv.key.get(prefix_len..) else {
                has_non_owner = true;
                continue;
            };
            let Ok(tail_str) = std::str::from_utf8(tail) else {
                has_non_owner = true;
                continue;
            };
            let Some((relation, subject_hash)) = tail_str.split_once('/') else {
                has_non_owner = true;
                continue;
            };
            let subject_matches =
                subject_hash == wildcard_hash || actor_hash.is_some_and(|h| h == subject_hash);
            if relation == crate::OWNER_RELATION {
                has_owner = true;
                if subject_matches {
                    matches_owner = true;
                }
            } else {
                has_non_owner = true;
                if subject_matches && direct_grant_relations.iter().any(|r| r == relation) {
                    matches_direct_grant = true;
                }
            }
        }
        let _ = iter.close().await;
        Ok((
            has_owner,
            matches_owner,
            matches_direct_grant,
            has_non_owner,
        ))
    }

    /// Perform one sequential keys-only range scan over `/zanzibar/<policy>/rel/<resource>/`
    /// to classify every registered object for an unfiltered full-collection scan.
    ///
    /// Returns:
    /// - `Ok(None)` if the estimated heap bytes of `denied` + `complex` exceed `max_bytes`
    ///   (caller falls back to per-document checks with bounded memory).
    /// - `Ok(Some(None))` if zero tuples exist under the resource prefix (every document is
    ///   unregistered/public, without requiring policy lookup).
    /// - `Ok(Some(Some((loaded, denied, complex, used_bytes))))` where any object not in
    ///   `denied` or `complex` is guaranteed readable (public, owned, or direct-granted).
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub(crate) async fn scan_resource_visibility<T, F, Fut>(
        &self,
        resource_prefix: &[u8],
        actor_hash: Option<&str>,
        wildcard_hash: &str,
        max_bytes: usize,
        load_fast_paths: F,
    ) -> crate::Result<
        Option<
            Option<(
                T,
                rapidhash::RapidHashSet<String>,
                rapidhash::RapidHashSet<String>,
                usize,
            )>,
        >,
    >
    where
        F: LoadFastPathsCallback<T, Fut>,
        Fut: std::future::Future<Output = crate::Result<(T, bool, bool, Vec<String>)>>,
    {
        use rapidhash::{HashSetExt, RapidHashSet};

        let prefix_len = resource_prefix.len();
        let iter_opts = IterOptions::new()
            .with_validation(self.validated)
            .with_keys_only(true)
            .with_prefix(resource_prefix.to_vec());
        let mut iter = self
            .view
            .iterator(iter_opts)
            .await
            .map_err(|e| crate::Error::from(Error::Serialization(e.to_string())))?;

        let mut buf = Vec::with_capacity(512);
        let mut more = iter
            .next_page(512, 512 * 1024, &mut buf)
            .await
            .map_err(|e| crate::Error::from(Error::Serialization(e.to_string())))?;
        if buf.is_empty() {
            let _ = iter.close().await;
            return Ok(Some(None));
        }

        // At least one tuple exists: load and validate the policy once.
        let (loaded, owner_grants_read, unshared_denies_read, direct_grant_relations) =
            match load_fast_paths().await {
                Ok(fp) => fp,
                Err(err) => {
                    let _ = iter.close().await;
                    return Err(err);
                }
            };

        let mut denied = RapidHashSet::new();
        let mut complex = RapidHashSet::new();
        let mut used_bytes: usize = 0;
        let mut cur_obj = String::new();
        let mut has_owner = false;
        let mut matches_owner = false;
        let mut matches_direct_grant = false;
        let mut has_non_owner = false;

        let flush_obj = |obj: &mut String,
                         has_owner: &mut bool,
                         matches_owner: &mut bool,
                         matches_direct: &mut bool,
                         has_non_owner: &mut bool,
                         denied: &mut RapidHashSet<String>,
                         complex: &mut RapidHashSet<String>,
                         used_bytes: &mut usize|
         -> bool {
            if !obj.is_empty() && *has_owner {
                let allowed = (*matches_owner && owner_grants_read) || *matches_direct;
                if !allowed {
                    let entry = std::mem::take(obj);
                    let entry_bytes =
                        entry.capacity().max(entry.len()) + std::mem::size_of::<String>() + 16;
                    let inserted = if !*matches_owner && !*has_non_owner && unshared_denies_read {
                        denied.insert(entry)
                    } else {
                        complex.insert(entry)
                    };
                    if inserted {
                        *used_bytes = used_bytes.saturating_add(entry_bytes);
                        if *used_bytes > max_bytes {
                            return false;
                        }
                    }
                }
            }
            obj.clear();
            *has_owner = false;
            *matches_owner = false;
            *matches_direct = false;
            *has_non_owner = false;
            true
        };

        loop {
            for kv in buf.drain(..) {
                // Key tail after `/zanzibar/{policy}/rel/{resource}/`: `{object_id}/{relation}/{subject_hash}`
                let Some(tail) = kv.key.get(prefix_len..) else {
                    continue;
                };
                let Ok(tail_str) = std::str::from_utf8(tail) else {
                    continue;
                };
                let Some((obj_id, rest)) = tail_str.split_once('/') else {
                    continue;
                };
                if obj_id != cur_obj {
                    if !flush_obj(
                        &mut cur_obj,
                        &mut has_owner,
                        &mut matches_owner,
                        &mut matches_direct_grant,
                        &mut has_non_owner,
                        &mut denied,
                        &mut complex,
                        &mut used_bytes,
                    ) {
                        let _ = iter.close().await;
                        return Ok(None);
                    }
                    cur_obj.push_str(obj_id);
                }
                let Some((relation, subject_hash)) = rest.split_once('/') else {
                    has_non_owner = true;
                    continue;
                };
                let subject_matches =
                    subject_hash == wildcard_hash || actor_hash.is_some_and(|h| h == subject_hash);
                if relation == crate::OWNER_RELATION {
                    has_owner = true;
                    if subject_matches {
                        matches_owner = true;
                    }
                } else {
                    has_non_owner = true;
                    if subject_matches && direct_grant_relations.iter().any(|r| r == relation) {
                        matches_direct_grant = true;
                    }
                }
            }
            if !more {
                break;
            }
            workers::yield_now().await;
            more = iter
                .next_page(512, 512 * 1024, &mut buf)
                .await
                .map_err(|e| crate::Error::from(Error::Serialization(e.to_string())))?;
        }

        let _ = iter.close().await;
        if !flush_obj(
            &mut cur_obj,
            &mut has_owner,
            &mut matches_owner,
            &mut matches_direct_grant,
            &mut has_non_owner,
            &mut denied,
            &mut complex,
            &mut used_bytes,
        ) {
            return Ok(None);
        }
        Ok(Some(Some((loaded, denied, complex, used_bytes))))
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

    /// The two prefixes holding a policy's objects: its relationship tuples,
    /// and the subject-first index entries written beside them.
    fn policy_key_prefixes(policy_id: &str) -> [String; 2] {
        [
            format!("/zanzibar/{}/rel/", policy_id),
            format!("/zanzibar/{}/subject-index/", policy_id),
        ]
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

            // The policy's relationship tuples (`/rel/`) and their
            // subject-first index entries (`/subject-index/`) live under two
            // prefixes. Deleting one family alone leaves the other orphaned,
            // and a later `remove_admin` would read a stale entry.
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
