use std::sync::Arc;

use super::*;
use crate::access::nac::CollectionTxnAuth;
use crate::collection::epoch::EpochedCollections;
use crate::index::vector::engine::diskann::CodeCaches;
use kovan_map::HopscotchMap;
use query::{error::QueryError, prepared::PreparedInputMemo};
use rapidhash::fast::RandomState;
use rapidhash::HashSetExt;
use storage::corekv::OnCommit;

#[cfg(test)]
#[path = "../../../tests/collection/version.rs"]
mod tests;

async fn registered_name_entries(systemstore: &NamespaceView) -> Result<Vec<(String, String)>> {
    let prefix = CollectionNameKey::name_prefix();
    let mut iter = systemstore
        .iterator(
            IterOptions::new()
                .with_prefix(prefix.clone())
                .with_validation(true),
        )
        .await
        .map_err(Error::from)?;
    let mut names = Vec::new();
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        let name = pair
            .key
            .strip_prefix(prefix.as_slice())
            .unwrap_or(pair.key.as_slice());
        let name = String::from_utf8(name.to_vec())
            .map_err(|error| Error::text_decode("collection key contains invalid UTF-8", error))?;
        let stored = String::from_utf8(pair.value.to_vec())
            .map_err(|error| Error::text_decode("collection name version is not UTF-8", error))?;
        let version_id = if stored.starts_with('{') {
            let schema: CollectionVersion = serde_json::from_str(&stored).map_err(|error| {
                Error::collection_schema_json(
                    format!("failed to deserialize collection mapping for '{name}'"),
                    error,
                )
            })?;
            schema.version_id
        } else {
            stored
        };
        names.push((name, version_id));
    }
    iter.close().await.map_err(Error::Storage)?;
    Ok(names)
}

/// The registered lookup names and their active version IDs.
pub(crate) async fn registered_collection_names(
    systemstore: &NamespaceView,
) -> Result<rapidhash::RapidHashMap<String, String>> {
    Ok(registered_name_entries(systemstore)
        .await?
        .into_iter()
        .collect())
}

/// The registered lookup name of `collection_id`.
///
/// An active binding wins. If the only binding still names an inactive
/// version, that name is kept: branching from the inactive version must not
/// move the collection to the definition's new name.
pub(crate) async fn registered_name_for_collection(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<Option<String>> {
    let names = registered_name_entries(systemstore).await?;
    Ok(
        registered_name_from_entries(systemstore, collection_id, &names)
            .await?
            .map(str::to_owned),
    )
}

async fn registered_name_from_entries<'names>(
    systemstore: &NamespaceView,
    collection_id: &str,
    names: &'names [(String, String)],
) -> Result<Option<&'names str>> {
    let mut inactive_binding = None;

    for (name, version_id) in names {
        let version_key = CollectionKey::new(version_id);
        let Some(version) = systemstore
            .get(&version_key.bytes())
            .await
            .map_err(Error::from)?
        else {
            continue;
        };
        let version: CollectionVersion = serde_json::from_slice(&version).map_err(|error| {
            Error::collection_schema_json(
                format!("failed to deserialize schema for version_id '{version_id}'"),
                error,
            )
        })?;
        if version.collection_id == collection_id {
            if version.is_active {
                return Ok(Some(name));
            }
            inactive_binding.get_or_insert(name.as_str());
        }
    }
    Ok(inactive_binding)
}

impl crate::database::DB {
    /// [`Self::set_active_collection_version_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn set_active_collection_version(self: &Arc<Self>, version_id: &str) -> Result<()> {
        self.set_active_collection_version_as(&defra_core::RequestContext::ambient(), version_id)
            .await
    }

    /// Set the active collection version.
    ///
    /// This activates the collection with the given version ID and deactivates
    /// any other versions of the same collection.
    ///
    /// # Arguments
    ///
    /// * `version_id` - The version ID of the collection to activate
    ///
    /// # Errors
    ///
    /// - `CollectionVersionNotFound` if no collection with the given version ID exists
    #[instrument(skip(self), fields(version_id = %version_id), name = "db.set_active_version")]
    pub async fn set_active_collection_version_as(
        self: &Arc<Self>,
        context: &defra_core::RequestContext,
        version_id: &str,
    ) -> Result<()> {
        let inputs = PreparedInputMemo::default();
        let version_id_owned = version_id.to_owned();
        loop {
            let db = Arc::clone(self);
            let context_for_attempt = context.clone();
            let version_id_for_attempt = version_id_owned.clone();
            let inputs_for_attempt = inputs.clone();
            match self
                .transact_db(move |txn| {
                    let (db, context, version_id, inputs) = (
                        Arc::clone(&db),
                        context_for_attempt.clone(),
                        version_id_for_attempt.clone(),
                        inputs_for_attempt.clone(),
                    );
                    Box::pin(async move {
                        db.stage_active_collection_version(
                            txn,
                            &context,
                            &version_id,
                            Some(&inputs),
                        )
                        .await
                    })
                })
                .await
            {
                Err(Error::Query(QueryError::NeedsInput(request))) => {
                    inputs
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs(self, context, wave)
                        })
                        .await?;
                }
                Err(error) => return Err(error),
                Ok(target) => {
                    tracing::info!(
                        collection_name = %target.name,
                        version_id = %version_id,
                        "Set active collection version"
                    );
                    self.settle_owed_reindexes_after_commit().await;
                    self.build_owed_views().await;
                    return Ok(());
                }
            }
        }
    }

    pub(crate) async fn stage_active_collection_version(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        version_id: &str,
        inputs: Option<&PreparedInputMemo>,
    ) -> Result<CollectionVersion> {
        self.stage_collection_version(txn, context, version_id, inputs, false)
            .await
    }

    /// An import's activation of a stored version (`defra.backup.car.import`):
    /// as an activation, with two exceptions. A generated chunk collection is
    /// restored with its parent, as the collection that made it serves it: a
    /// user activates no chunk collection of its own, and is refused as
    /// `ensure_admin_changeable` refuses, but an import restores the node the
    /// backup was taken from, chunk collections and all. And no name is refused
    /// as reserved (`defra.collection_version.define.builtin_type_names`): an
    /// import activates what its backup records as active.
    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    pub(crate) async fn stage_restored_collection_version(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        version_id: &str,
        inputs: Option<&PreparedInputMemo>,
    ) -> Result<CollectionVersion> {
        self.stage_collection_version(txn, context, version_id, inputs, true)
            .await
    }

    async fn stage_collection_version(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        version_id: &str,
        inputs: Option<&PreparedInputMemo>,
        restoring: bool,
    ) -> Result<CollectionVersion> {
        if version_id.is_empty() {
            self.check_node_access_in_txn(
                context,
                txn.acpstore()?,
                acp::nac::NodePermission::CollectionPatch,
            )
            .await?;
            return Err(Error::CollectionVersionIDEmpty);
        }

        // Resolve the target version first so NAC checks the collection's own
        // object; a missing version falls back to the node arm before
        // reporting not-found.
        let collection_key = CollectionKey::new(version_id);
        let target_bytes = {
            let systemstore = txn.systemstore()?;
            systemstore
                .get(&collection_key.bytes())
                .await
                .map_err(Error::from)?
        };
        let Some(target_bytes) = target_bytes else {
            self.check_node_access_in_txn(
                context,
                txn.acpstore()?,
                acp::nac::NodePermission::CollectionPatch,
            )
            .await?;
            return Err(Error::CollectionVersionNotFound(version_id.to_string()));
        };
        let mut target_schema: CollectionVersion =
            serde_json::from_slice(&target_bytes).map_err(|e| {
                Error::collection_schema_json(
                    format!(
                        "failed to deserialize schema for version_id '{}'",
                        version_id
                    ),
                    e,
                )
            })?;
        let target_cid = (!target_schema.is_placeholder && !target_schema.collection_id.is_empty())
            .then_some(target_schema.collection_id.as_str());
        self.check_collection_or_node_access_in_txn(
            context,
            txn.acpstore()?,
            target_cid,
            acp::nac::NodePermission::CollectionPatch,
        )
        .await?;

        // Check if this is a forward chunk embedding-switch activation on a synced
        // generated chunk collection version. Non-switch or rollback activations
        // on generated chunk collections remain refused by `ensure_admin_changeable`.
        let chunk_switch = {
            let systemstore = txn.systemstore()?;
            let collection_key = CollectionKey::new(version_id);
            let target_bytes = systemstore
                .get(&collection_key.bytes())
                .await
                .map_err(Error::from)?
                .ok_or(Error::CollectionVersionNotFound(version_id.to_string()))?;
            let mut target_schema: CollectionVersion = serde_json::from_slice(&target_bytes)
                .map_err(|e| {
                    Error::collection_schema_json(
                        format!(
                            "failed to deserialize schema for version_id '{}'",
                            version_id
                        ),
                        e,
                    )
                })?;
            crate::collection::populate_collection_root_id(&systemstore, &mut target_schema)
                .await?;
            if target_schema.is_generated()
                && !target_schema.is_active
                && target_schema.embedding_generation.is_some()
            {
                let versions = crate::definition::loader::get_collections_by_collection_id(
                    &systemstore,
                    &target_schema.collection_id,
                )
                .await?;
                let active = versions
                    .iter()
                    .find(|v| v.is_active && v.version_id != target_schema.version_id);
                if let Some(old_schema) = active {
                    let is_forward = is_ancestor_version(
                        &versions,
                        &old_schema.version_id,
                        &target_schema.version_id,
                    );
                    if is_forward
                        && schema::definition_validation::chunk_embedding_switch_forward(
                            old_schema,
                            &target_schema,
                        )
                    {
                        // Enforce the same target policy-binding, lineage policy
                        // immutability, and chunk-settings checks as ordinary
                        // version activation before dispatching to the switch.
                        if let (None, Some(policy_cid)) =
                            (&target_schema.policy, &target_schema.policy_cid)
                        {
                            return Err(Error::CollectionVersionPolicyNotHeld {
                                version_id: version_id.to_string(),
                                policy_cid: policy_cid.clone(),
                            });
                        }
                        for other_schema in &versions {
                            if other_schema.version_id == target_schema.version_id {
                                continue;
                            }
                            if other_schema.policy.is_some()
                                && other_schema.policy != target_schema.policy
                            {
                                return Err(Error::InvalidPatch(
                                    crate::collection::acp::POLICY_IMMUTABLE.to_string(),
                                ));
                            }
                            crate::chunk::user_writes::ensure_keeps_first_chunk_settings(
                                &target_schema,
                                other_schema,
                            )?;
                        }
                        Some((old_schema.clone(), target_schema))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((old_schema, target_schema)) = chunk_switch {
            let Some(inputs) = inputs else {
                return Err(Error::InvalidPatch(
                    "a chunk embedding switch cannot run in an explicit transaction".into(),
                ));
            };
            return self
                .activate_chunk_embedding_switch(txn, context, &old_schema, target_schema, inputs)
                .await;
        }

        // Extract the target schema and perform all systemstore operations in a block
        // so the systemstore reference is dropped before calling txn.commit()
        let (target_schema, name) = {
            let systemstore = txn.systemstore()?;
            crate::collection::populate_collection_root_id(&systemstore, &mut target_schema)
                .await?;
            if !restoring {
                crate::chunk::ensure_admin_changeable(&target_schema)?;
            }
            // A synced version binds its policy by CID. Rebuilt without the
            // reference, the record commits to less than its identity does,
            // and activating it would serve the collection unpoliced,
            // indistinguishable from one that never had a policy.
            if let (None, Some(policy_cid)) = (&target_schema.policy, &target_schema.policy_cid) {
                return Err(Error::CollectionVersionPolicyNotHeld {
                    version_id: version_id.to_string(),
                    policy_cid: policy_cid.clone(),
                });
            }

            let collection_id = target_schema.collection_id.clone();
            let name = registered_name_for_collection(&systemstore, &collection_id)
                .await?
                .unwrap_or_else(|| target_schema.name.clone());

            // Refuse activating a version whose name is currently bound to a
            // different active collection. Check `patch-collection` on that
            // holder first so an unauthorized caller cannot probe its existence
            // or hijack its name binding.
            let name_key = CollectionNameKey::new(&name);
            // The definition name of the concrete version `name` serves for
            // this collection now, if it serves one.
            let mut served_definition = None;
            if let Some(holder_bytes) = systemstore.get(&name_key.bytes()).await? {
                // A binding holds either a version ID or, from before the
                // binding pointed at one, the holder's serialized schema: read
                // it the way every other name lookup does (`loader.rs`), so a
                // legacy binding is recognized as its holder rather than
                // missed, which would let the activation overwrite it.
                let holder_schema = match std::str::from_utf8(&holder_bytes) {
                    Ok(holder_vid) if !holder_vid.starts_with('{') => {
                        match systemstore
                            .get(&CollectionKey::new(holder_vid).bytes())
                            .await?
                        {
                            Some(holder_bytes) => {
                                serde_json::from_slice::<CollectionVersion>(&holder_bytes).ok()
                            }
                            None => None,
                        }
                    }
                    _ => serde_json::from_slice::<CollectionVersion>(&holder_bytes).ok(),
                };
                if let Some(holder_schema) = holder_schema {
                    if holder_schema.collection_id != collection_id {
                        let holder_cid = (!holder_schema.is_placeholder
                            && !holder_schema.collection_id.is_empty())
                        .then_some(holder_schema.collection_id.as_str());
                        self.check_collection_or_node_access_in_txn(
                            context,
                            txn.acpstore()?,
                            holder_cid,
                            acp::nac::NodePermission::CollectionPatch,
                        )
                        .await?;
                        return Err(Error::CollectionAlreadyExists(name));
                    }
                    if holder_schema.is_active && !holder_schema.is_placeholder {
                        served_definition = Some(holder_schema.name);
                    }
                }
            }

            // A synced version reaches here without the checks a new
            // collection passes. It is served under two names, which a
            // placeholder rename leaves different: `name` for lookups and its
            // definition's for its types. Neither may put it in place of a
            // built-in type, but a concrete collection already served under
            // one from before this check may switch between its own versions.
            // A restore takes no name: it gives back what the backup records.
            if !restoring && !target_schema.is_active {
                let newly_reserved = [name.as_str(), target_schema.name.as_str()]
                    .into_iter()
                    .find(|served| {
                        schema::definition_validation::is_reserved_collection_name(served)
                            && !served_definition
                                .as_deref()
                                .is_some_and(|held| *served == name || *served == held)
                    });
                if let Some(reserved) = newly_reserved {
                    return Err(Error::SchemaValidation(
                        schema::definition_validation::reserved_name_error(reserved).into(),
                    ));
                }
            }

            // Binding is an activation step, not a temporary patch. Moving
            // back to a version with another policy would silently change who
            // may read the retained history, so every active switch keeps the
            // policy bound to the collection's lineage.
            let version_prefix = CollectionVersionKey::collection_prefix(&collection_id);
            let opts = IterOptions::new().with_prefix(version_prefix);
            let mut iter = systemstore.iterator(opts).await?;
            while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
                let key_str = String::from_utf8_lossy(&pair.key);
                let Some(other_version_id) = key_str.rsplit('/').next() else {
                    continue;
                };
                if other_version_id == version_id {
                    continue;
                }
                let other_key = CollectionKey::new(other_version_id);
                let Some(other_bytes) = systemstore.get(&other_key.bytes()).await? else {
                    continue;
                };
                let other_schema = match serde_json::from_slice::<CollectionVersion>(&other_bytes) {
                    Ok(schema) => schema,
                    Err(error) => {
                        iter.close().await.map_err(Error::Storage)?;
                        return Err(Error::collection_schema_json(
                            format!(
                                "failed to deserialize schema for version_id '{other_version_id}'"
                            ),
                            error,
                        ));
                    }
                };
                if other_schema.policy.is_some() && other_schema.policy != target_schema.policy {
                    iter.close().await.map_err(Error::Storage)?;
                    return Err(Error::InvalidPatch(
                        crate::collection::acp::POLICY_IMMUTABLE.to_string(),
                    ));
                }
            }
            iter.close().await.map_err(Error::Storage)?;

            // Rotate the claim once per handoff, including a generic refresh
            // registered while the collection had no active version.
            if !target_schema.is_active {
                crate::database::action::retire_active_refresh(&systemstore, &collection_id)
                    .await?;
            }
            let replaces_on_demand =
                crate::view::activation::serves_on_demand(&systemstore, &name).await?;
            self.activate_view_generation(
                txn,
                &target_schema,
                target_schema.is_active,
                replaces_on_demand,
            )
            .await?;
            target_schema.is_active = true;

            // Store the updated target schema
            let target_data = crate::definition::stored_definition(&target_schema)?;
            systemstore
                .set(&collection_key.bytes(), &target_data)
                .await
                .map_err(Error::from)?;

            // Update the name pointer to point to this version
            let name_key = CollectionNameKey::new(&name);
            systemstore
                .set(&name_key.bytes(), version_id.as_bytes())
                .await
                .map_err(Error::from)?;
            crate::definition::migration::owe_reindex(
                &systemstore,
                &self.collections,
                &collection_id,
                None,
            )
            .await?;
            crate::sync_query::refuse_filtered_field_change(&systemstore, &target_schema).await?;
            crate::sync_query::restart_backfills(
                &systemstore,
                &txn.datastore()?,
                target_schema.resolved_root_id(),
                Some(&self.owed.requests),
            )
            .await?;

            // Find and deactivate other versions with the same collection_id
            let version_prefix = CollectionVersionKey::collection_prefix(&collection_id);
            let opts = IterOptions::new().with_prefix(version_prefix);
            let mut iter = systemstore.iterator(opts).await.map_err(Error::from)?;

            while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
                // Extract version_id from key: /collection/version/{collection_id}/{version_id}
                let key_str = String::from_utf8_lossy(&pair.key);
                if let Some(other_version_id) = key_str.rsplit('/').next() {
                    if other_version_id != version_id {
                        // Load, deactivate, and store the other version
                        let other_key = CollectionKey::new(other_version_id);
                        if let Some(other_bytes) = systemstore
                            .get(&other_key.bytes())
                            .await
                            .map_err(Error::from)?
                        {
                            let other = serde_json::from_slice::<CollectionVersion>(&other_bytes);
                            if let Ok(other_schema) = &other {
                                crate::chunk::user_writes::ensure_keeps_first_chunk_settings(
                                    &target_schema,
                                    other_schema,
                                )?;
                            }
                            match other {
                                Ok(other_schema) if !restoring && other_schema.is_generated() => {
                                    crate::chunk::ensure_admin_changeable(&other_schema)?;
                                }
                                Ok(mut other_schema) if other_schema.is_active => {
                                    other_schema.is_active = false;
                                    let other_data =
                                        serde_json::to_vec(&other_schema).map_err(|e| {
                                            Error::collection_schema_json(
                                                format!(
                                                    "failed to serialize schema for version_id '{}'",
                                                    other_version_id
                                                ),
                                                e,
                                            )
                                        })?;
                                    systemstore
                                        .set(&other_key.bytes(), &other_data)
                                        .await
                                        .map_err(Error::from)?;
                                }
                                Ok(_) => {}
                                // The name now points at the version being activated,
                                // and version scans skip an undecodable record
                                // (`get_all_collection_versions_with_txn`), so it is
                                // not served; it is reported rather than failing the switch.
                                Err(error) => tracing::warn!(
                                    version_id = %other_version_id,
                                    %error,
                                    "A stored collection version cannot be decoded, so it was not deactivated"
                                ),
                            }
                        }
                    }
                }
            }
            iter.close().await.map_err(Error::Storage)?;

            (target_schema, name)
        };

        crate::document_projection::project_document(&(txn.datastore()?), &name, "").await?;

        let collection =
            Collection::load_index_actions(target_schema.clone(), &txn.systemstore()?).await?;
        if txn.is_explicit() {
            txn.cache_collection_named(&name, collection.clone());
        }
        let cache = std::sync::Arc::clone(&self.collections);
        let registered_name = name.clone();
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            cache.publish_named(&registered_name, collection, &[]);
        })))?;
        if let Some(release) = self.local_commit_release().cloned() {
            let activated = target_schema.version_id.clone();
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                release.version_activated(activated.clone());
            })))?;
        }
        Ok(target_schema)
    }
}

/// Whether `ancestor_id` is a strict ancestor of `descendant_id` along
/// `previous_version` links within `versions`.
fn is_ancestor_version(
    versions: &[CollectionVersion],
    ancestor_id: &str,
    descendant_id: &str,
) -> bool {
    let mut current = descendant_id;
    let mut steps = 0;
    while steps <= versions.len() {
        let Some(version) = versions.iter().find(|v| v.version_id == current) else {
            return false;
        };
        let Some(prev) = &version.previous_version else {
            return false;
        };
        if prev.source_collection_id == ancestor_id {
            return true;
        }
        current = prev.source_collection_id.as_str();
        steps += 1;
    }
    false
}

impl crate::database::DB {
    /// Get a collection by version ID from the cache.
    ///
    /// This searches the in-memory cache for a collection with the given version ID.
    /// It only returns active collections that are in the cache.
    pub fn get_collection_by_version_id(&self, version_id: &str) -> Result<Option<Collection>> {
        Ok(self
            .collections
            .peek(|cache| cache.by_version(version_id).cloned()))
    }

    /// Get a collection by version ID, searching both cache and KV store.
    pub async fn get_collection_by_version_id_full(
        &self,
        version_id: &str,
    ) -> Result<Option<Collection>> {
        // The cache answers by the version's collection, which it holds at its
        // active version: a hit is this version only when the IDs agree. An
        // older version comes from the stored versions below.
        if let Some(c) = self
            .get_collection_by_version_id(version_id)?
            .filter(|c| c.version_id() == version_id)
        {
            return Ok(Some(c));
        }
        // Inactive versions are stored under a key that names the version.
        let txn = self.new_txn(true).await?;
        let stored = {
            let systemstore = txn.systemstore()?;
            crate::definition::loader::get_collection_by_version_id(&systemstore, version_id)
                .await?
        };
        let _ = txn.discard();
        Ok(stored.map(|schema| Collection::new(schema, self.crdts().clone())))
    }

    /// Get the active collection versions, from the in-memory cache.
    ///
    /// The cheap counterpart to `get_all_collection_versions`, which scans the
    /// whole `/collection/` prefix. A selector that does not ask for inactive
    /// versions is answerable from the cache alone, which is the distinction
    /// `CollectionSelector::needs_all_versions` draws.
    pub fn get_active_collection_versions(&self) -> Result<Vec<CollectionVersion>> {
        self.get_all_active_collections_internal()
    }

    /// Get all collection versions from storage (active and inactive).
    ///
    /// This scans `/collection/id/` prefix to load ALL versions, matching
    /// Go's behavior of loading all versions for cross-collection validation.
    pub async fn get_all_collection_versions(&self) -> Result<Vec<CollectionVersion>> {
        let txn = self.new_txn(true).await?;
        let versions = self.get_all_collection_versions_with_txn(&txn).await?;
        let _ = txn.discard();
        Ok(versions)
    }

    /// Get all collection versions visible in a transaction snapshot.
    pub(crate) async fn get_all_collection_versions_with_txn(
        &self,
        txn: &DbTxn,
    ) -> Result<Vec<CollectionVersion>> {
        read_all_collection_versions(&txn.systemstore()?).await
    }

    /// [`Self::delete_collection_version_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn delete_collection_version(
        &self,
        version_id: &str,
        also_deleting: &[String],
    ) -> Result<()> {
        self.delete_collection_version_as(
            &defra_core::RequestContext::ambient(),
            version_id,
            also_deleting,
        )
        .await
    }

    /// Delete a specific collection version by version_id.
    ///
    /// This performs true deletion (not deactivation): removes the version from
    /// the KV store, version index, name pointer (if active), blockstore blocks,
    /// and in-memory cache.
    ///
    /// # Validation
    ///
    /// - The version must exist
    /// - No non-deleted child versions may reference this as PreviousVersion
    /// - The collection must have no documents
    /// - No surviving collection's field may reference the collection the
    ///   version belongs to
    ///
    /// A parent's `@chunk` collections go with it, so this deletes them in one
    /// batch. A chunk collection is refused while its parent stays.
    ///
    /// `also_deleting` is **ignored**: this call removes `version_id` and its
    /// own `@chunk` versions only, so a version named there survives and still
    /// counts as a child of `version_id`. To delete several versions together,
    /// name them all in [`Self::delete_collection_versions_batch_as`], which
    /// removes the set in one transaction and clears a collection's relations
    /// only when no version of it remains.
    pub async fn delete_collection_version_as(
        &self,
        context: &defra_core::RequestContext,
        version_id: &str,
        _also_deleting: &[String],
    ) -> Result<()> {
        self.delete_collection_versions_batch_as(context, vec![version_id.to_owned()])
            .await
    }

    /// [`Self::delete_collection_versions_batch_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn delete_collection_versions_batch(&self, version_ids: Vec<String>) -> Result<()> {
        self.delete_collection_versions_batch_as(
            &defra_core::RequestContext::ambient(),
            version_ids,
        )
        .await
    }

    /// Delete multiple collection versions in a single batch.
    ///
    /// Versions are sorted topologically (children before parents based on
    /// PreviousVersion) and deleted in that order. When checking for child
    /// references, other versions in the batch are excluded from validation.
    pub async fn delete_collection_versions_batch_as(
        &self,
        context: &defra_core::RequestContext,
        version_ids: Vec<String>,
    ) -> Result<()> {
        if version_ids.is_empty() {
            self.check_node_access_as(context, acp::nac::NodePermission::CollectionPatch)
                .await?;
            return Ok(());
        }
        self.delete_batch(context, super::delete::DeleteTargets::Versions(version_ids))
            .await
    }

    pub(super) fn version_deletion(&self, context: &defra_core::RequestContext) -> DeleteVersions {
        DeleteVersions {
            auth: self.collection_txn_auth(context, acp::nac::NodePermission::CollectionPatch),
            collections: self.collections.clone(),
            forbidden_collection_ids: self.forbidden_collection_ids.clone(),
            schema_heads: self.schema_heads.clone(),
            vector_codes: self.vector_codes.clone(),
            switches: self.view_switches.clone(),
            requests: self.owed.requests.clone(),
        }
    }

    /// A patch or an explicit transaction has already scanned the definitions.
    /// Keep its catalog and schema heads current for subsequent statements.
    pub(crate) async fn delete_selected_versions(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        version_ids: Vec<String>,
        all_versions: &[CollectionVersion],
        added: &[CollectionVersion],
    ) -> Result<()> {
        if version_ids.is_empty() {
            return Ok(());
        }
        let views = DeleteTxn {
            systemstore: txn.systemstore()?,
            datastore: txn.datastore()?,
            blockstore: txn.blockstore()?,
            headstore: txn.headstore()?,
            acpstore: txn.acpstore()?,
            catalog: Some(txn),
        };
        let replacements = self
            .version_deletion(context)
            .delete_selected_versions(&views, &version_ids, all_versions, added)
            .await?;
        if !replacements.is_empty() {
            self.record_replacement_owners(txn, context, &replacements)
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn ensure_collection_empty(
        &self,
        txn: &DbTxn,
        version: &CollectionVersion,
    ) -> Result<()> {
        ensure_collection_empty(&txn.datastore()?, version).await
    }
}

pub(super) async fn read_all_collection_versions(
    systemstore: &NamespaceView,
) -> Result<Vec<CollectionVersion>> {
    let mut versions = Vec::new();
    let opts = IterOptions::new()
        .with_prefix(CollectionKey::collection_prefix())
        .with_validation(true);
    let mut iter = systemstore.iterator(opts).await?;
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        match serde_json::from_slice::<CollectionVersion>(&pair.value) {
            Ok(mut col) => {
                crate::collection::populate_collection_root_id(systemstore, &mut col).await?;
                versions.push(col);
            }
            Err(error) => tracing::warn!(
                %error,
                "Failed to deserialize collection version during scan"
            ),
        }
    }
    iter.close().await.map_err(Error::Storage)?;
    Ok(versions)
}

/// Only a transaction with other statements needs a local catalog. A standalone
/// batch publishes the same changes at commit without staging a second copy.
trait DeleteCatalog: defra_core::thread_bounds::MaybeSync {
    fn heads(&self, collection_id: &str) -> Option<Vec<cid::Cid>>;
    fn stage(&self, id: &str, removed_name: Option<&str>, head: Option<(cid::Cid, u64)>);
}

impl DeleteCatalog for DbTxn {
    fn heads(&self, collection_id: &str) -> Option<Vec<cid::Cid>> {
        self.schema_head(collection_id).map(|(heads, _)| heads)
    }

    fn stage(&self, id: &str, removed_name: Option<&str>, head: Option<(cid::Cid, u64)>) {
        if let Some(name) = removed_name {
            self.forget_collection(name, id);
        }
        if let Some((cid, height)) = head {
            self.stage_schema_head(id, cid, height);
        } else {
            self.clear_schema_head(id);
        }
    }
}

pub(super) struct DeleteTxn<'a> {
    pub(super) systemstore: NamespaceView,
    datastore: NamespaceView,
    blockstore: NamespaceView,
    headstore: NamespaceView,
    acpstore: NamespaceView,
    catalog: Option<&'a dyn DeleteCatalog>,
}

impl DeleteTxn<'_> {
    pub(super) fn autocommit(txn: &datastore::BasicTxn) -> Self {
        let mut datastore = txn.datastore();
        if crate::document_projection::has_document_projector(&datastore) {
            datastore = datastore.with_projection_staged(acp::StagedCount::new().shared());
        }
        Self {
            systemstore: txn.systemstore(),
            datastore,
            blockstore: txn.blockstore(),
            headstore: txn.headstore(),
            acpstore: txn.acpstore(),
            catalog: None,
        }
    }
}

pub(super) struct DeleteVersions {
    auth: Option<CollectionTxnAuth>,
    collections: Arc<EpochedCollections>,
    forbidden_collection_ids: Arc<HopscotchMap<String, (), RandomState>>,
    schema_heads: Arc<HopscotchMap<String, (Vec<cid::Cid>, u64), RandomState>>,
    vector_codes: Arc<CodeCaches>,
    switches: Arc<views::switch_wait::SwitchWaits>,
    requests: crate::owed::Requests,
}

impl DeleteVersions {
    pub(super) async fn check_target(&self, txn: &DeleteTxn<'_>, id: Option<&str>) -> Result<()> {
        if let Some(auth) = &self.auth {
            auth.check_target_in_txn(txn.acpstore.clone(), id).await?;
        }
        Ok(())
    }

    /// Deletes a version and stages its in-memory publication for commit.
    async fn delete_collection_version_with_txn(
        &self,
        txn: &DeleteTxn<'_>,
        target_schema: &CollectionVersion,
        all_versions: &[CollectionVersion],
        deleting_versions: &rapidhash::RapidHashSet<&str>,
        names: &[(String, String)],
    ) -> Result<()> {
        let version_id = target_schema.version_id.as_str();
        let collection_id = target_schema.collection_id.clone();
        let name = registered_name_from_entries(&txn.systemstore, &collection_id, names)
            .await?
            .unwrap_or(&target_schema.name)
            .to_owned();

        let current_head = txn
            .catalog
            .and_then(|catalog| catalog.heads(&collection_id))
            .or_else(|| {
                self.schema_heads
                    .get(&collection_id)
                    .map(|(heads, _)| heads.clone())
            });
        let (is_deleting_last_local_version, remaining_head) = remaining_schema_head(
            all_versions,
            &collection_id,
            deleting_versions,
            current_head.as_deref(),
        );

        // Perform the actual deletion
        {
            let systemstore = &txn.systemstore;

            // 1. Delete /collection/id/{version_id}
            let collection_key = CollectionKey::new(version_id);
            systemstore
                .delete(&collection_key.bytes())
                .await
                .map_err(Error::from)?;
            let activated_key = crate::backup::activated_collection_key(&collection_id);
            if systemstore.get(&activated_key).await?.as_deref() == Some(version_id.as_bytes()) {
                systemstore
                    .delete(&activated_key)
                    .await
                    .map_err(Error::from)?;
            }

            // 2. Delete /collection/version/{collection_id}/{version_id}
            let version_index_key = CollectionVersionKey::new(&collection_id, version_id);
            systemstore
                .delete(&version_index_key.bytes())
                .await
                .map_err(Error::from)?;

            if is_deleting_last_local_version {
                crate::sync_query::forget_collection(
                    systemstore,
                    target_schema.resolved_root_id(),
                    Some(&self.requests),
                )
                .await?;
            }

            // 3. If version was active, delete /collection/name/{name}
            if target_schema.is_active {
                if !is_deleting_last_local_version {
                    crate::database::action::retire_view_refresh(systemstore, target_schema)
                        .await?;
                }
                let name_key = CollectionNameKey::new(&name);
                systemstore
                    .delete(&name_key.bytes())
                    .await
                    .map_err(Error::from)?;
            }
        }

        if let Some(catalog) = txn.catalog {
            catalog.stage(
                &collection_id,
                target_schema.is_active.then_some(name.as_str()),
                remaining_head,
            );
        }
        if target_schema.is_active {
            crate::document_projection::project_document(&txn.datastore, &name, "").await?;
        }

        let remove_collection = target_schema.is_active || is_deleting_last_local_version;
        let cache = self.collections.clone();
        let forbidden = self.forbidden_collection_ids.clone();
        let schema_heads = self.schema_heads.clone();
        let vector_codes = self.vector_codes.clone();
        let root_id = target_schema.resolved_root_id();
        let switches = self.switches.clone();
        let deleted = remove_collection.then(|| target_schema.clone());
        // A sync may have put an inactive version in the only cache slot.
        // Restore the registered survivor with this transaction's index
        // statuses, but only if the deleted version still owns that slot.
        let replacement = if remove_collection {
            None
        } else {
            crate::collection::loader::load_collection_from_systemstore(&txn.systemstore, &name)
                .await?
                .filter(|active| {
                    active.collection_id() == collection_id
                        && active.schema().is_active
                        && !deleting_versions.contains(active.version_id())
                })
        };
        // A synced cache slot can lack an index even when the deleted
        // definition on disk declares it. Validate every status the restored
        // version might have to take from this snapshot.
        if let Some(active) = &replacement {
            let store = &txn.systemstore;
            for index in active.get_indexes() {
                let key = storage::keys::systemstore::ActionStatusKey::with_subject(
                    &collection_id,
                    crate::Action::BACKFILL_INDEX,
                    index.id.to_string(),
                );
                store.get(&key.bytes()).await?;
            }
        }
        let version_id = version_id.to_owned();
        txn.systemstore
            .on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                let should_evict = |map: &crate::collection::CollectionMap| {
                    remove_collection || map.by_version(&version_id).is_some()
                };
                if cache.peek(should_evict) {
                    cache.rcu(|old| {
                        let mut cache = old.clone();
                        if should_evict(old) {
                            cache.remove_id(&collection_id);
                            if let Some(active) = &replacement {
                                // The registered name outranks a synced offer.
                                // Keep settlements published since the read.
                                let restored = active
                                    .with_current_index_actions(old.by_id(&collection_id), &[]);
                                cache.put_named(&name, restored);
                            }
                        }
                        cache
                    });
                }
                if let Some(deleted) = &deleted {
                    switches.end_latest(deleted, views::AbandonReason::Deleted);
                }
                if let Some((cid, height)) = remaining_head {
                    schema_heads.insert(collection_id.clone(), (vec![cid], height));
                } else {
                    schema_heads.remove(&collection_id);
                }
                // A later creation of the same collection clears this mark in
                // the same ordered stream, even if both share a commit receipt.
                if is_deleting_last_local_version {
                    forbidden.insert(collection_id, ());
                    vector_codes.evict_collection(root_id);
                }
                tracing::info!(%version_id, collection_name = %name, "Deleted collection version");
            })))
            .await?;
        Ok(())
    }

    /// Check `patch-collection` in `txn` against every collection named by
    /// `version_ids` (in order, deduplicated; an unknown version checks the
    /// node arm) before any version is deleted.
    async fn check_versions_patch_access_in_txn(
        &self,
        txn: &DeleteTxn<'_>,
        versions: &rapidhash::RapidHashMap<&str, &CollectionVersion>,
        version_ids: &[&str],
    ) -> Result<()> {
        if self.auth.is_none() {
            return Ok(());
        }
        let mut checked = rapidhash::RapidHashSet::new();
        for &version_id in version_ids {
            let target_cid = versions
                .get(version_id)
                .filter(|v| !v.collection_id.is_empty())
                .filter(|v| {
                    !v.is_placeholder
                        || versions.values().any(|real| {
                            !real.is_placeholder && real.collection_id == v.collection_id
                        })
                })
                .map(|v| v.collection_id.as_str());
            if checked.insert(target_cid) {
                self.check_target(txn, target_cid).await?;
            }
        }
        Ok(())
    }

    /// Refuse removing every version of a collection another collection's
    /// surviving field still points at, so a delete can never leave a
    /// relation naming a collection that is gone.
    fn check_no_surviving_field_references(
        all_versions: &[CollectionVersion],
        deleting: &rapidhash::RapidHashSet<&str>,
        retired: &rapidhash::RapidHashSet<&str>,
        replacements: &rapidhash::RapidHashSet<&str>,
        added: &[CollectionVersion],
    ) -> Result<()> {
        if retired.len() == replacements.len() {
            return Ok(());
        }
        if all_versions
            .iter()
            .filter(|version| !deleting.contains(version.version_id.as_str()))
            .chain(added)
            .any(|version| {
                version.fields.iter().any(|field| {
                    // A `SelfRef` stores the other member's relative index in
                    // a collection set, not a collection ID, so it is resolved
                    // the way the query planner and NAC resolve it: the same
                    // `collection_set_id` with that `relative_id`. Comparing
                    // the index with a collection ID would never match
                    // (`defra.acp.nac_collection_scope.batches`).
                    let target = match &field.kind {
                        schema::FieldKind::SelfRef { relative_id, .. } => {
                            let set_id = version
                                .collection_set
                                .as_ref()
                                .map(|set| set.collection_set_id.as_str());
                            all_versions
                                .iter()
                                .find(|other| {
                                    if relative_id.is_empty() {
                                        // An empty `relative_id` is a `Self`
                                        // field, which points at its own
                                        // collection, not at whichever version
                                        // is listed first.
                                        other.collection_id == version.collection_id
                                    } else {
                                        set_id.is_some()
                                            && other.collection_set.as_ref().is_some_and(|set| {
                                                Some(set.collection_set_id.as_str()) == set_id
                                                    && set.relative_id.to_string() == *relative_id
                                            })
                                    }
                                })
                                .map(|other| other.collection_id.as_str())
                                .or_else(|| {
                                    field.relation_name.as_deref().and_then(|name| {
                                        all_versions
                                            .iter()
                                            .find(|other| {
                                                other.collection_id != version.collection_id
                                                    && other.fields.iter().any(|f| {
                                                        f.relation_name.as_deref() == Some(name)
                                                    })
                                            })
                                            .map(|other| other.collection_id.as_str())
                                    })
                                })
                        }
                        other => other.relation_collection_id(),
                    };
                    target.is_some_and(|id| retired.contains(id) && !replacements.contains(id))
                })
            })
        {
            return Err(Error::InvalidPatch(
                "cannot remove a collection while another field references it".to_string(),
            ));
        }
        Ok(())
    }

    /// Deletes a batch of versions and stages their in-memory publication.
    ///
    /// Authorizes `patch-collection` in `txn` on every collection the call
    /// removes, `@chunk` versions included, before deleting anything: the
    /// expansion happens here, so a caller that names a parent the caller may
    /// patch cannot delete chunk collections it may not
    /// (`defra.acp.nac_collection_scope.batches`).
    ///
    /// Return the IDs that need a new owner after their old relations are cleared.
    pub(super) async fn delete_selected_versions(
        &self,
        txn: &DeleteTxn<'_>,
        version_ids: &[String],
        all_versions: &[CollectionVersion],
        added: &[CollectionVersion],
    ) -> Result<Vec<String>> {
        let version_map: rapidhash::RapidHashMap<&str, &CollectionVersion> = all_versions
            .iter()
            .map(|v| (v.version_id.as_str(), v))
            .collect();

        let chunks = super::chunk_versions::chunk_versions_to_add(all_versions, version_ids);
        let mut deleting_versions = rapidhash::RapidHashSet::new();
        let version_ids: Vec<&str> = version_ids
            .iter()
            .chain(&chunks)
            .map(String::as_str)
            .filter(|id| deleting_versions.insert(*id))
            .collect();
        // Authorize the whole set before reporting whether a named version
        // exists: an unknown version has no collection of its own, so the
        // check takes the node arm, exactly as a caller with no authority on
        // any named collection is refused rather than told which ones exist
        // (`defra.acp.nac_collection_scope.batches`).
        self.check_versions_patch_access_in_txn(txn, &version_map, &version_ids)
            .await?;
        for &version_id in &version_ids {
            if !version_map.contains_key(version_id) {
                return Err(Error::CollectionVersionNotFound(version_id.to_owned()));
            }
        }

        // A replacement keeps the relation target, not the old root or grants.
        let mut retired_ids: rapidhash::RapidHashSet<&str> = version_ids
            .iter()
            .map(|&id| version_map[id].collection_id.as_str())
            .collect();
        for version in all_versions {
            if deleting_versions.contains(version.version_id.as_str()) {
                continue;
            }
            retired_ids.remove(version.collection_id.as_str());
            if version.previous_version.as_ref().is_some_and(|previous| {
                deleting_versions.contains(previous.source_collection_id.as_str())
            }) {
                return Err(Error::InvalidPatch(
                    "cannot delete a version that is used by a newer version, first delete the new version".to_string(),
                ));
            }
        }

        let replacements = added
            .iter()
            .filter(|version| !version.is_placeholder)
            .map(|version| version.collection_id.as_str())
            .filter(|id| retired_ids.contains(id))
            .collect();
        Self::check_no_surviving_field_references(
            all_versions,
            &deleting_versions,
            &retired_ids,
            &replacements,
            added,
        )?;
        crate::chunk::user_writes::ensure_removed_with_parent(all_versions, |version| {
            deleting_versions.contains(version.version_id.as_str())
        })?;

        // All versions share the same physical ranges. An inactive version
        // can be the last owner, even if it does not materialize new rows.
        #[derive(Default)]
        struct Removal {
            checked: bool,
            names: Vec<(String, String)>,
        }
        let mut removals = rapidhash::RapidHashMap::new();
        for &id in &version_ids {
            let version = version_map[id];
            let collection_id = version.collection_id.as_str();
            let removal: &mut Removal = removals.entry(collection_id).or_default();
            if !removal.checked
                && (version.is_active || version.is_local || retired_ids.contains(collection_id))
            {
                ensure_collection_empty(&txn.datastore, version).await?;
                removal.checked = true;
            }
        }

        // Group the ordered bindings once. Resolve each candidate against the
        // live transaction because an earlier deletion can remove its version.
        for entry in registered_name_entries(&txn.systemstore).await? {
            if let Some(removal) = version_map
                .get(entry.1.as_str())
                .and_then(|version| removals.get_mut(version.collection_id.as_str()))
            {
                removal.names.push(entry);
            }
        }

        let mut sorted = Vec::with_capacity(version_ids.len());
        let mut remaining = deleting_versions.clone();

        // Visit children before parents. If a cycle remains, the whole cycle
        // is being removed, so its internal order does not matter.
        while !remaining.is_empty() {
            let before = remaining.len();
            for &id in &version_ids {
                if !remaining.contains(id) {
                    continue;
                }
                let has_child = remaining.iter().any(|&other| {
                    other != id
                        && version_map[other]
                            .previous_version
                            .as_ref()
                            .is_some_and(|prev| prev.source_collection_id == id)
                });
                if !has_child {
                    sorted.push(id);
                    remaining.remove(id);
                }
            }
            if remaining.len() == before {
                sorted.extend(remaining);
                break;
            }
        }

        // A field block can be shared across versions and collections. The
        // first version's block is also the collection ID of its replacement.
        let mut retired: rapidhash::RapidHashSet<_> = deleting_versions
            .iter()
            .flat_map(|id| definition_block_ids(version_map[*id]))
            .collect();
        for version in all_versions
            .iter()
            .filter(|v| !deleting_versions.contains(v.version_id.as_str()))
            .chain(added)
        {
            for id in definition_block_ids(version) {
                retired.remove(id);
            }
        }
        for id in retired {
            if let Ok(cid) = cid::Cid::try_from(id) {
                txn.blockstore.delete(&cid.to_bytes()).await?;
            }
        }

        for version_id in sorted {
            let version = version_map[version_id];
            self.delete_collection_version_with_txn(
                txn,
                version,
                all_versions,
                &deleting_versions,
                &removals[version.collection_id.as_str()].names,
            )
            .await?;
        }
        for id in &retired_ids {
            retire_collection_root(&txn.systemstore, id).await?;
        }
        // A local collection's history goes with its last version, whichever
        // delete path removed it.
        let mut cleared = rapidhash::RapidHashSet::new();
        for &version_id in &version_ids {
            let version = version_map[version_id];
            if version.is_local
                && retired_ids.contains(version.collection_id.as_str())
                && cleared.insert(version.collection_id.as_str())
            {
                super::local_history::clear_local_history(
                    &txn.headstore,
                    &txn.blockstore,
                    &txn.systemstore,
                    version,
                )
                .await?;
            }
        }
        if let Some(auth) = &self.auth {
            if !retired_ids.is_empty() {
                let mut ids: Vec<String> = retired_ids.into_iter().map(str::to_owned).collect();
                auth.clear_relations_in_txn(txn.acpstore.clone(), &ids)
                    .await?;
                ids.retain(|id| replacements.contains(id.as_str()));
                return Ok(ids);
            }
        }
        Ok(Vec::new())
    }
}

/// A document version can outlive a view under this ID. Retire their shared
/// root, and the import-activated collection mark, on the last deletion so an
/// old refresh cannot publish rows or errors and a collection added again
/// under the same ID is the operator's own.
pub(super) async fn retire_collection_root(systemstore: &NamespaceView, id: &str) -> Result<()> {
    let key = storage::keys::systemstore::CollectionID::new(id);
    systemstore.delete(&key.bytes()).await?;
    systemstore
        .delete(&crate::backup::activated_collection_key(id))
        .await?;
    crate::database::action::retire_root_refresh(systemstore, id).await
}

/// A former sibling may have written rows of either kind under the same root.
pub(super) async fn ensure_collection_empty(
    datastore: &NamespaceView,
    version: &CollectionVersion,
) -> Result<()> {
    if has_document_rows(datastore, &version.collection_id).await?
        || has_view_rows(datastore, version.root_id).await?
    {
        return Err(Error::InvalidPatch(
            "cannot delete a collection that has documents, first delete the documents and then delete the version".to_string(),
        ));
    }
    Ok(())
}

async fn has_document_rows(datastore: &NamespaceView, collection_id: &str) -> Result<bool> {
    if has_rows(datastore, crate::collection::document_prefix(collection_id)).await? {
        return Ok(true);
    }
    has_rows(datastore, storage::keys::deleted_doc_prefix(collection_id)).await
}

async fn has_view_rows(datastore: &NamespaceView, root_id: u32) -> Result<bool> {
    if has_rows(
        datastore,
        storage::keys::datastore::ViewCacheKey::collection_prefix(root_id),
    )
    .await?
    {
        return Ok(true);
    }
    has_rows(
        datastore,
        storage::keys::view::ViewPositionKey::view_prefix(root_id),
    )
    .await
}

/// A writer reads the definition; validate the opposite commit order too,
/// when a new row lands after this scan and before the definition is removed.
async fn has_rows(datastore: &NamespaceView, prefix: Vec<u8>) -> Result<bool> {
    let opts = IterOptions::new()
        .with_prefix(prefix)
        .with_keys_only(true)
        .with_validation(true);
    let mut iter = datastore.iterator(opts).await?;
    let occupied = iter.next().await.map_err(Error::Storage)?.is_some();
    iter.close().await.map_err(Error::Storage)?;
    Ok(occupied)
}

fn definition_block_ids(version: &CollectionVersion) -> impl Iterator<Item = &str> {
    [version.collection_id.as_str(), version.version_id.as_str()]
        .into_iter()
        .chain(version.fields.iter().map(|field| field.id.as_str()))
        .filter(|id| !id.is_empty())
}

fn remaining_schema_head(
    versions: &[CollectionVersion],
    collection_id: &str,
    deleting_versions: &rapidhash::RapidHashSet<&str>,
    current_heads: Option<&[cid::Cid]>,
) -> (bool, Option<(cid::Cid, u64)>) {
    let mut last_version_deleted = true;
    let mut height = 0;
    let mut fallback_head = None;
    let mut surviving_ids = rapidhash::RapidHashSet::new();
    for version in versions {
        if version.collection_id != collection_id
            || deleting_versions.contains(version.version_id.as_str())
        {
            continue;
        }
        last_version_deleted = false;
        if version.is_placeholder {
            continue;
        }
        height += 1;
        surviving_ids.insert(version.version_id.as_str());
        if let Ok(cid) = cid::Cid::try_from(version.version_id.as_str()) {
            let rank = (version.is_active, cid);
            if fallback_head
                .as_ref()
                .is_none_or(|(current, _)| rank > *current)
            {
                fallback_head = Some((rank, cid));
            }
        }
    }
    let current_head = current_heads.and_then(|heads| {
        heads
            .iter()
            .copied()
            .filter(|cid| surviving_ids.contains(cid.to_string().as_str()))
            .max()
    });
    (
        last_version_deleted,
        current_head
            .or_else(|| fallback_head.map(|(_, cid)| cid))
            .map(|cid| (cid, height)),
    )
}
