use std::sync::Arc;

use super::*;
use query::{error::QueryError, prepared::PreparedInputMemo};
use rapidhash::HashSetExt;
use storage::corekv::OnCommit;

async fn registered_name_entries(systemstore: &NamespaceView) -> Result<Vec<(String, String)>> {
    let prefix = CollectionNameKey::name_prefix();
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix.clone()))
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
    let mut inactive_binding = None;

    for (name, version_id) in names {
        let version_key = CollectionKey::new(&version_id);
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
            inactive_binding.get_or_insert(name);
        }
    }
    Ok(inactive_binding)
}

impl<S> crate::database::DB<S>
where
    S: Store + 'static,
{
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
                    return Ok(());
                }
            }
        }
    }

    pub(crate) async fn stage_active_collection_version(
        &self,
        txn: &DbTxn<S>,
        context: &defra_core::RequestContext,
        version_id: &str,
        inputs: Option<&PreparedInputMemo>,
    ) -> Result<CollectionVersion> {
        self.stage_collection_version(txn, context, version_id, inputs, false)
            .await
    }

    /// An import's activation of a stored version (`defra.backup.car.import`):
    /// as an activation, except that a generated chunk collection is restored
    /// with its parent, as the collection that made it serves it. A user
    /// activates no chunk collection of its own, and is refused as
    /// `ensure_admin_changeable` refuses, but an import restores the node the
    /// backup was taken from, chunk collections and all.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn stage_restored_collection_version(
        &self,
        txn: &DbTxn<S>,
        context: &defra_core::RequestContext,
        version_id: &str,
        inputs: Option<&PreparedInputMemo>,
    ) -> Result<CollectionVersion> {
        self.stage_collection_version(txn, context, version_id, inputs, true)
            .await
    }

    async fn stage_collection_version(
        &self,
        txn: &DbTxn<S>,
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

            // Update target to be active
            target_schema.is_active = true;

            // Store the updated target schema
            let target_data = serde_json::to_vec(&target_schema).map_err(|e| {
                Error::collection_schema_json(
                    format!("failed to serialize schema for version_id '{}'", version_id),
                    e,
                )
            })?;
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

impl<S> crate::database::DB<S>
where
    S: Store,
{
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
        // Search all stored versions (including inactive)
        let all_versions = self.get_all_collection_versions().await?;
        Ok(all_versions
            .into_iter()
            .find(|v| v.version_id == version_id)
            .map(|schema| Collection::new(schema, self.crdts().clone())))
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
        txn: &DbTxn<S>,
    ) -> Result<Vec<CollectionVersion>> {
        let mut versions = Vec::new();
        let prefix = CollectionKey::collection_prefix();

        {
            let systemstore = txn.systemstore()?;
            let opts = IterOptions::new().with_prefix(prefix).with_validation(true);
            let mut iter = systemstore.iterator(opts).await.map_err(Error::from)?;

            while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
                match serde_json::from_slice::<CollectionVersion>(&pair.value) {
                    Ok(mut col) => {
                        crate::collection::populate_collection_root_id(&systemstore, &mut col)
                            .await?;
                        versions.push(col);
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "Failed to deserialize collection version during scan"
                        );
                    }
                }
            }

            iter.close().await.map_err(Error::Storage)?;
        }

        Ok(versions)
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
        let mut txn = self.new_txn(false).await?;
        let outcome: Result<Vec<DeletedVersion>> = async {
            let all_versions = self.get_all_collection_versions_with_txn(&txn).await?;
            // Single-version delete removes only `version_id` (and its own
            // `@chunk` versions when it is a parent); use that exact deletion
            // set for authorization, lineage validation, and relation cleanup
            // so a surviving sibling never loses its collection relations.
            let mut deleting = vec![version_id.to_string()];
            let chunks = super::chunk_versions::chunk_versions_to_add(&all_versions, &deleting);
            deleting.extend(chunks);
            let deleted = if deleting.len() == 1 {
                // The batch below authorizes the set it expands; this single
                // version has to authorize itself.
                self.check_versions_patch_access_in_txn(context, &txn, &all_versions, &deleting)
                    .await?;
                let deleting_set: rapidhash::RapidHashSet<&str> =
                    deleting.iter().map(String::as_str).collect();
                Self::check_no_surviving_field_references(&all_versions, &deleting_set)?;
                let deleted = vec![
                    self.delete_collection_version_with_txn(&mut txn, version_id, &[])
                        .await?,
                ];
                // The batch below clears its own; this single-version path
                // clears the collection it may have emptied.
                self.clear_removed_versions_relations(&mut txn, &deleted)
                    .await?;
                deleted
            } else {
                self.delete_collection_versions_batch_with_txn(&mut txn, context, deleting)
                    .await?
            };
            Ok(deleted)
        }
        .await;
        match outcome {
            Ok(deleted) => {
                txn.commit().await?;
                deleted
                    .iter()
                    .for_each(|deleted| self.after_version_deleted(deleted));
                Ok(())
            }
            Err(error) => {
                let _ = txn.discard();
                Err(error)
            }
        }
    }

    /// Deletes a version and stages its in-memory publication for commit.
    async fn delete_collection_version_with_txn(
        &self,
        txn: &mut DbTxn<S>,
        version_id: &str,
        also_deleting: &[String],
    ) -> Result<DeletedVersion> {
        let target_schema = {
            let systemstore = txn.systemstore()?;
            let collection_key = CollectionKey::new(version_id);
            let target_bytes = systemstore
                .get(&collection_key.bytes())
                .await
                .map_err(Error::from)?
                .ok_or(Error::CollectionVersionNotFound(version_id.to_string()))?;
            let mut schema =
                serde_json::from_slice::<CollectionVersion>(&target_bytes).map_err(|e| {
                    Error::collection_schema_json(
                        format!("failed to deserialize version '{}'", version_id),
                        e,
                    )
                })?;

            crate::collection::populate_collection_root_id(&systemstore, &mut schema).await?;

            schema
        };

        let collection_id = target_schema.collection_id.clone();
        let name = registered_name_for_collection(&txn.systemstore()?, &collection_id)
            .await?
            .unwrap_or_else(|| target_schema.name.clone());

        // Validate: no child versions reference this (excluding batch siblings)
        let all_versions = self.get_all_collection_versions_with_txn(txn).await?;
        for other in &all_versions {
            if let Some(ref prev) = other.previous_version {
                if prev.source_collection_id == version_id
                    && !also_deleting.contains(&other.version_id)
                {
                    return Err(Error::InvalidPatch(
                        "cannot delete a version that is used by a newer version, first delete the new version".to_string(),
                    ));
                }
            }
        }
        let mut deleting_versions: rapidhash::RapidHashSet<&str> =
            also_deleting.iter().map(String::as_str).collect();
        deleting_versions.insert(version_id);
        crate::chunk::user_writes::ensure_removed_with_parent(&all_versions, |version| {
            deleting_versions.contains(version.version_id.as_str())
        })?;
        // The collection loses its last version only when this call removes
        // every version it has. `also_deleting` names the batch siblings the
        // caller is removing too; a version it names but this call does not
        // remove stays stored, so it must count as remaining. No stored
        // version descends from a removed one (`ensure_removed_with_parent`
        // above refuses that), so the named set is the whole removed set.
        let is_deleting_last_local_version = all_versions
            .iter()
            .filter(|version| version.collection_id == collection_id)
            .all(|version| deleting_versions.contains(version.version_id.as_str()));
        let current_head = txn
            .schema_head(&collection_id)
            .map(|(heads, _)| heads)
            .or_else(|| {
                self.schema_heads
                    .get(&collection_id)
                    .map(|(heads, _)| heads.clone())
            });
        let (_, remaining_head) = remaining_schema_head(
            &all_versions,
            &collection_id,
            &deleting_versions,
            current_head.as_deref(),
        );

        // Validate: no documents exist
        if target_schema.is_active {
            let has_data = self
                .collection_has_data_with_txn(txn, &target_schema)
                .await?;
            if has_data {
                return Err(Error::InvalidPatch(
                    "cannot delete a collection that has documents, first delete the documents and then delete the version".to_string(),
                ));
            }
        }

        // Perform the actual deletion
        {
            let systemstore = txn.systemstore()?;

            // 1. Delete /collection/id/{version_id}
            let collection_key = CollectionKey::new(version_id);
            systemstore
                .delete(&collection_key.bytes())
                .await
                .map_err(Error::from)?;

            // 2. Delete /collection/version/{collection_id}/{version_id}
            let version_index_key = CollectionVersionKey::new(&collection_id, version_id);
            systemstore
                .delete(&version_index_key.bytes())
                .await
                .map_err(Error::from)?;

            // 3. If version was active, delete /collection/name/{name}
            if target_schema.is_active {
                let name_key = CollectionNameKey::new(&name);
                systemstore
                    .delete(&name_key.bytes())
                    .await
                    .map_err(Error::from)?;
            }
        }

        if target_schema.is_active {
            if txn.is_explicit() {
                txn.uncache_collection(&name);
            }
            crate::document_projection::project_document(&txn.datastore()?, &name, "").await?;
        }

        // Every relation on the collection goes once the caller has deleted
        // its last version: `delete_collection_version_as` and the batch below
        // clear them once per collection, after every version in the call is
        // gone.

        // 4. Delete IPLD blocks from blockstore (collection CID + field CIDs)
        {
            let blockstore = txn.blockstore()?;
            // Delete the version CID block itself
            if let Ok(cid) = cid::Cid::try_from(version_id) {
                let _ = blockstore.delete(&cid.to_bytes()).await;
            }
            // Delete field CID blocks
            for field in &target_schema.fields {
                if !field.id.is_empty() {
                    if let Ok(cid) = cid::Cid::try_from(field.id.as_str()) {
                        let _ = blockstore.delete(&cid.to_bytes()).await;
                    }
                }
            }
        }

        let active = target_schema.is_active;
        if active {
            txn.uncache_collection(&name);
        }
        if let Some((cid, height)) = remaining_head {
            txn.stage_schema_head(&collection_id, cid, height);
        } else {
            txn.clear_schema_head(&collection_id);
        }
        let cache = self.collections.clone();
        let forbidden = self.forbidden_collection_ids.clone();
        let schema_heads = self.schema_heads.clone();
        let vector_codes = self.vector_codes.clone();
        let root_id = target_schema.resolved_root_id();
        let deleted = DeletedVersion {
            version_id: version_id.to_owned(),
            name: name.clone(),
            collection_id: collection_id.clone(),
            is_last_local_version: is_deleting_last_local_version,
        };
        let callback_name = name;
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            if active {
                cache.rcu(|old| {
                    let mut cache = old.clone();
                    cache.remove(&callback_name);
                    cache
                });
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
        })))?;
        Ok(deleted)
    }

    /// Reports a committed deletion. Cache removal, forbidden IDs and
    /// vector-code eviction run as ordered commit callbacks; a creation
    /// callback registered later in the same transaction clears the mark.
    pub(crate) fn after_version_deleted(&self, deleted: &DeletedVersion) {
        tracing::info!(
            version_id = %deleted.version_id,
            collection_name = %deleted.name,
            "Deleted collection version"
        );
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
        let mut txn = self.new_txn(false).await?;
        let outcome: Result<Vec<DeletedVersion>> = async {
            self.delete_collection_versions_batch_with_txn(&mut txn, context, version_ids)
                .await
        }
        .await;
        match outcome {
            Ok(deleted) => {
                txn.commit().await?;
                deleted
                    .iter()
                    .for_each(|deleted| self.after_version_deleted(deleted));
                Ok(())
            }
            Err(error) => {
                let _ = txn.discard();
                Err(error)
            }
        }
    }

    /// Check `patch-collection` in `txn` against every collection named by
    /// `version_ids` (in order, deduplicated; an unknown version checks the
    /// node arm) before any version is deleted.
    async fn check_versions_patch_access_in_txn(
        &self,
        context: &defra_core::RequestContext,
        txn: &DbTxn<S>,
        all_versions: &[CollectionVersion],
        version_ids: &[String],
    ) -> Result<()> {
        use rapidhash::HashSetExt;
        let mut checked = rapidhash::RapidHashSet::new();
        for version_id in version_ids {
            let target_cid = all_versions
                .iter()
                .find(|v| v.version_id == *version_id && !v.is_placeholder)
                .filter(|v| !v.collection_id.is_empty())
                .map(|v| v.collection_id.clone());
            if checked.insert(target_cid.clone()) {
                self.check_collection_or_node_access_in_txn(
                    context,
                    txn.acpstore()?,
                    target_cid.as_deref(),
                    acp::nac::NodePermission::CollectionPatch,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Refuse removing every version of a collection another collection's
    /// surviving field still points at, so a delete can never leave a
    /// relation naming a collection that is gone. Both the batch path and the
    /// single-version path check it, in the transaction that deletes.
    fn check_no_surviving_field_references(
        all_versions: &[CollectionVersion],
        deleting: &rapidhash::RapidHashSet<&str>,
    ) -> Result<()> {
        let removed_collection_ids: rapidhash::RapidHashSet<&str> = all_versions
            .iter()
            .filter(|version| {
                deleting.contains(version.version_id.as_str())
                    && all_versions.iter().all(|other| {
                        other.collection_id != version.collection_id
                            || deleting.contains(other.version_id.as_str())
                    })
            })
            .map(|version| version.collection_id.as_str())
            .collect();
        if all_versions.iter().any(|version| {
            !deleting.contains(version.version_id.as_str())
                && version.fields.iter().any(|field| {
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
                    target.is_some_and(|id| removed_collection_ids.contains(id))
                })
        }) {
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
    pub(crate) async fn delete_collection_versions_batch_with_txn(
        &self,
        txn: &mut DbTxn<S>,
        context: &defra_core::RequestContext,
        version_ids: Vec<String>,
    ) -> Result<Vec<DeletedVersion>> {
        if version_ids.is_empty() {
            return Ok(Vec::new());
        }

        // Sort topologically: children before parents
        // A child has a PreviousVersion pointing to a parent in the batch
        let all_versions = self.get_all_collection_versions_with_txn(txn).await?;
        let version_map: rapidhash::RapidHashMap<&str, &CollectionVersion> = all_versions
            .iter()
            .map(|v| (v.version_id.as_str(), v))
            .collect();

        let mut version_ids = version_ids;
        let mut seen: rapidhash::RapidHashSet<String> = version_ids.iter().cloned().collect();
        version_ids.retain(|id| seen.remove(id));
        version_ids.extend(super::chunk_versions::chunk_versions_to_add(
            &all_versions,
            &version_ids,
        ));
        // Authorize the whole set before reporting whether a named version
        // exists: an unknown version has no collection of its own, so the
        // check takes the node arm, exactly as a caller with no authority on
        // any named collection is refused rather than told which ones exist
        // (`defra.acp.nac_collection_scope.batches`).
        self.check_versions_patch_access_in_txn(context, txn, &all_versions, &version_ids)
            .await?;
        for version_id in &version_ids {
            if !version_map.contains_key(version_id.as_str()) {
                return Err(Error::CollectionVersionNotFound(version_id.clone()));
            }
        }

        let deleting_versions: rapidhash::RapidHashSet<&str> =
            version_ids.iter().map(String::as_str).collect();

        for version in &all_versions {
            if deleting_versions.contains(version.version_id.as_str()) {
                if version.is_active && self.collection_has_data_with_txn(txn, version).await? {
                    return Err(Error::InvalidPatch(
                        "cannot delete a collection that has documents, first delete the documents and then delete the version".to_string(),
                    ));
                }
                continue;
            }

            if version.previous_version.as_ref().is_some_and(|previous| {
                deleting_versions.contains(previous.source_collection_id.as_str())
            }) {
                return Err(Error::InvalidPatch(
                    "cannot delete a version that is used by a newer version, first delete the new version".to_string(),
                ));
            }
        }

        Self::check_no_surviving_field_references(&all_versions, &deleting_versions)?;
        crate::chunk::user_writes::ensure_removed_with_parent(&all_versions, |version| {
            deleting_versions.contains(version.version_id.as_str())
        })?;

        let mut sorted = Vec::with_capacity(version_ids.len());
        let mut remaining: rapidhash::RapidHashSet<String> = version_ids.iter().cloned().collect();

        // Simple topological sort: repeatedly find versions whose children
        // (within the batch) have already been added to sorted
        let max_iterations = version_ids.len() * version_ids.len();
        let mut iterations = 0;
        while !remaining.is_empty() {
            iterations += 1;
            if iterations > max_iterations {
                // Break cycles by just adding remaining in any order
                for id in &remaining {
                    sorted.push(id.clone());
                }
                break;
            }

            let mut added_any = false;
            let remaining_snapshot: Vec<String> = remaining.iter().cloned().collect();
            for id in &remaining_snapshot {
                // Check if any remaining version has this as its parent
                let has_remaining_child = remaining.iter().any(|other_id| {
                    if other_id == id {
                        return false;
                    }
                    version_map
                        .get(other_id.as_str())
                        .and_then(|v| v.previous_version.as_ref())
                        .map(|prev| prev.source_collection_id == *id)
                        .unwrap_or(false)
                });

                if !has_remaining_child {
                    sorted.push(id.clone());
                    remaining.remove(id);
                    added_any = true;
                }
            }

            if !added_any {
                // All remaining have circular deps, add them all
                for id in &remaining {
                    sorted.push(id.clone());
                }
                break;
            }
        }

        // Delete each version in topological order
        let mut deleted = Vec::with_capacity(sorted.len());
        for version_id in &sorted {
            deleted.push(
                self.delete_collection_version_with_txn(txn, version_id, &version_ids)
                    .await?,
            );
        }
        self.clear_removed_versions_relations(txn, &deleted).await?;

        Ok(deleted)
    }

    /// Clear every relation on each collection among `deleted` that lost its
    /// last version, once per collection however many of its versions the
    /// call deleted, in `txn`.
    ///
    async fn clear_removed_versions_relations(
        &self,
        txn: &mut DbTxn<S>,
        deleted: &[DeletedVersion],
    ) -> Result<()> {
        let mut collection_ids: Vec<String> = Vec::new();
        for version in deleted
            .iter()
            .filter(|version| version.is_last_local_version)
        {
            if !collection_ids.contains(&version.collection_id) {
                collection_ids.push(version.collection_id.clone());
            }
        }
        if !collection_ids.is_empty() {
            self.clear_collection_relations_in_txn(txn.acpstore()?, &collection_ids)
                .await?;
        }
        Ok(())
    }

    /// Check if a collection has any documents in the datastore, read in `txn`.
    pub(crate) async fn collection_has_data_with_txn(
        &self,
        txn: &DbTxn<S>,
        version: &schema::CollectionVersion,
    ) -> Result<bool> {
        if !version.is_materialized {
            return Ok(false);
        }

        let has_data = {
            let datastore = txn.datastore()?;

            let prefix = if version.query.is_some() {
                // View: check view cache prefix using short ID
                storage::keys::datastore::ViewCacheKey::collection_prefix(version.root_id)
            } else {
                // Regular collection: check document prefix
                format!("/d/{}/", version.collection_id).as_bytes().to_vec()
            };

            let opts = IterOptions::new().with_prefix(prefix);
            let mut iter = datastore.iterator(opts).await.map_err(Error::from)?;
            let has_any = iter.next().await.map_err(Error::Storage)?.is_some();
            iter.close().await.map_err(Error::Storage)?;
            has_any
        };
        Ok(has_data)
    }
}

pub(crate) fn remaining_schema_head(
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

/// A collection version a transaction deleted, for post-commit reporting
/// ([`crate::database::DB::after_version_deleted`]) and for clearing the
/// relations of a collection that lost its last version.
pub(crate) struct DeletedVersion {
    version_id: String,
    name: String,
    collection_id: String,
    /// No version of the collection is left.
    is_last_local_version: bool,
}
