use super::*;
use std::sync::Arc;
use storage::corekv::{OnAbort, OnCommit};

impl crate::database::DB {
    /// Create and store a new schema version from a validated patched schema.
    ///
    /// Handles unique index creation, CID generation, placeholder/pending
    /// migration linking, IsActive handling, the writes, and cache updates.
    /// Its reads and writes run in `txn`; the caller commits it and then
    /// passes the result to [`Self::after_version_stored`].
    pub(crate) async fn store_new_version(
        &self,
        txn: &mut DbTxn,
        mut new_schema: CollectionVersion,
        old_schema: &CollectionVersion,
        context: &defra_core::RequestContext,
        options: VersionWriteOptions,
        migration: Option<lens::LensConfig>,
    ) -> Result<StoredVersion> {
        let VersionWriteOptions {
            is_active_explicitly_set,
            policy_bound,
            lens_store,
        } = options;
        let old_version_id = old_schema.version_id.as_str();
        let collection_id = old_schema.collection_id.as_str();
        let registered_name = {
            let systemstore = txn.systemstore()?;
            crate::collection::ops::registered_name_for_collection(&systemstore, collection_id)
                .await?
        };
        let actual_name = registered_name.unwrap_or_else(|| old_schema.name.clone());
        let actual_name = actual_name.as_str();
        let collection_name = actual_name;

        let all_existing = self.get_all_collection_versions_with_txn(txn).await?;

        // Also run schema-level validation for checks not covered by definition validators
        // (e.g., relation field requires relation_name, policy format validation)
        new_schema.validate()?;

        // Block unsafe policy transitions (protected→open, resource name change).
        // These transitions can silently expose previously protected documents.
        crate::collection::acp::block_unsafe_policy_transition(
            actual_name,
            old_schema.policy.as_ref(),
            new_schema.policy.as_ref(),
            false,
        )?;

        // Auto-create missing FK indexes for primary relations added via patch.
        // This runs AFTER validation (which rejects index mutations on existing schemas)
        // but BEFORE CID generation (since indexes are part of the schema content).
        {
            // Go uses sequential IDs starting from the next available for this collection
            let schema_max_index_id = new_schema
                .indexes
                .iter()
                .map(|idx| idx.id)
                .max()
                .unwrap_or(0);
            let retired = crate::index::manager::index_id_floor(
                &txn.datastore()?,
                new_schema.resolved_root_id(),
            )
            .await?;
            let mut next_index_id = schema_max_index_id.max(retired);

            let mut indexes_to_add = Vec::new();
            for field in &new_schema.fields {
                if !field.kind.is_relation() || field.kind.is_array() {
                    continue;
                }
                let rel_name = match field.relation_name.as_ref() {
                    Some(n) => n,
                    None => continue,
                };
                let other_col_id = match field.kind.relation_collection_id() {
                    Some(id) => id,
                    None => continue,
                };
                let other_col = if other_col_id == new_schema.name
                    || other_col_id == new_schema.collection_id
                {
                    Some(&new_schema)
                } else {
                    all_existing.iter().find(|c| {
                        (c.name == other_col_id || c.collection_id == other_col_id) && c.is_active
                    })
                };

                let other_field = other_col
                    .and_then(|col| col.field_by_relation(rel_name, &new_schema.name, &field.name));
                if field.is_primary {
                    // Go's getOneToOneIndexRequestsForPatch only creates unique
                    // indexes for one-to-one relations added via patch. One-to-many
                    // indexes are NOT auto-created during patching (only during
                    // initial schema creation via finalizeRelations).
                    //
                    // When the other side doesn't exist yet (multi-collection patch
                    // where collections are patched sequentially), skip index creation
                    // here. The missing index will be created when the other collection
                    // is patched (see cross-collection index check below).
                    let is_one_to_one = other_field.map(|f| !f.kind.is_array()).unwrap_or(false);
                    if is_one_to_one {
                        match new_schema.ensure_one_to_one_unique_index(&field.name, &mut || {
                            next_index_id += 1;
                            next_index_id
                        }) {
                            Ok(Some(index)) => indexes_to_add.push(index),
                            Ok(None) => {}
                            Err(e) => return Err(Error::InvalidSchemaPatch(e)),
                        }
                    }
                }
            }
            for index in indexes_to_add {
                new_schema.indexes.push(index);
            }
        }

        // A branch hashes the most recent collection head, even when it
        // branches from an older version or the head has yet to commit.
        let persisted_version_count = all_existing
            .iter()
            .filter(|version| version.collection_id == collection_id && !version.is_placeholder)
            .count() as u64;
        let matches_versions = |(heads, height): &(Vec<cid::Cid>, u64)| {
            *height == persisted_version_count
                && !heads.is_empty()
                && heads.iter().all(|head| {
                    all_existing.iter().any(|version| {
                        version.collection_id == collection_id
                            && version.version_id == head.to_string()
                    })
                })
        };
        let (collection_heads, collection_priority) = {
            match txn
                .schema_head(collection_id)
                .filter(|head| matches_versions(head))
                .or_else(|| {
                    self.schema_heads
                        .get(collection_id)
                        .filter(matches_versions)
                }) {
                Some((heads, h)) => (heads, h + 1),
                None => {
                    // Fallback: compute from version chain (for databases loaded from storage)
                    let versions_map: rapidhash::RapidHashMap<&str, &CollectionVersion> =
                        all_existing
                            .iter()
                            .map(|v| (v.version_id.as_str(), v))
                            .collect();
                    let mut depth = 0u64;
                    let mut current_id = old_schema.version_id.as_str();
                    while let Some(v) = versions_map.get(current_id) {
                        match &v.previous_version {
                            Some(prev) => {
                                depth += 1;
                                current_id = prev.source_collection_id.as_str();
                            }
                            None => break,
                        }
                    }
                    let version_depth = depth + 1;
                    let old_cid = cid::Cid::try_from(old_schema.version_id.as_str()).ok();
                    (old_cid.into_iter().collect(), version_depth + 1)
                }
            }
        };

        // Build collection name → collection_id map for resolving FieldKind::Named
        let collection_id_map: rapidhash::RapidHashMap<String, String> = all_existing
            .iter()
            .filter(|c| c.is_active)
            .map(|c| (c.name.clone(), c.collection_id.clone()))
            .collect();

        // Generate new version_id from schema content with headstore heads and priority
        let (new_version_id, query_select, query_transform) =
            Self::generate_patch_version_id_with_heads(
                &mut new_schema,
                old_schema,
                collection_priority,
                &collection_heads,
                &collection_id_map,
            )?;

        // Update new schema with version info
        new_schema.version_id = new_version_id.clone();

        // Check if a placeholder version exists with this ID (from pre-registered migration).
        // When set_migration is called before patch_collection, it creates a placeholder
        // with previous_version.transform set. We need to copy that transform to preserve
        // the migration link.
        let mut replaced_version_index_collection_id = None;
        let placeholder_transform = {
            let systemstore = txn.systemstore()?;
            let placeholder_key = CollectionKey::new(&new_version_id);
            match systemstore
                .get(&placeholder_key.bytes())
                .await
                .map_err(Error::from)?
            {
                Some(data) => {
                    let placeholder: CollectionVersion =
                        serde_json::from_slice(&data).map_err(|e| {
                            Error::collection_schema_json(
                                "failed to deserialize placeholder version",
                                e,
                            )
                        })?;
                    tracing::debug!(
                        new_version_id = %new_version_id,
                        is_placeholder = placeholder.is_placeholder,
                        has_previous_version = placeholder.previous_version.is_some(),
                        transform = ?placeholder.previous_version.as_ref().and_then(|pv| pv.transform.as_ref()),
                        "patch_collection: found existing version"
                    );
                    if placeholder.is_placeholder {
                        if placeholder.collection_id != collection_id {
                            replaced_version_index_collection_id = Some(placeholder.collection_id);
                        }
                        // Found a placeholder - extract its transform
                        placeholder.previous_version.and_then(|pv| pv.transform)
                    } else {
                        None
                    }
                }
                None => None,
            }
        };

        // Use placeholder transform if available, otherwise None
        new_schema.previous_version = Some(CollectionSource {
            source_collection_id: old_version_id.to_string(),
            transform: placeholder_transform.clone(),
        });

        if placeholder_transform.is_some() {
            tracing::debug!(
                new_version = %new_version_id,
                transform_id = ?placeholder_transform,
                "Linked pre-registered migration from placeholder to new schema version"
            );
        }

        // Also check for pending migrations targeting this new version (in-memory fallback)
        {
            if let Some((_source_id, transform_id)) = self.pending_migrations.get(&new_version_id) {
                if let Some(ref mut prev) = new_schema.previous_version {
                    // Only override if we didn't already get a transform from the placeholder
                    if prev.transform.is_none() {
                        prev.transform = Some(transform_id.clone());
                        tracing::debug!(
                            new_version = %new_version_id,
                            transform_id = %transform_id,
                            "Linked pending migration to new schema version"
                        );
                    }
                }
            }
        }

        // Attaching a lens to this collection's edge — either inline on the
        // patch or by adopting a pre-registered placeholder / pending
        // migration — is a migration decision and requires `set-migration` on
        // this collection before any version or lens is written
        // (`defra.acp.nac_collection_scope.set_migration`).
        let attaches_lens = migration.is_some()
            || new_schema
                .previous_version
                .as_ref()
                .and_then(|pv| pv.transform.as_ref())
                .is_some();
        if attaches_lens {
            self.check_collection_access_in_txn(
                context,
                txn.acpstore()?,
                collection_id,
                acp::nac::NodePermission::MigrationSet,
            )
            .await?;
        }

        if policy_bound {
            self.register_retained_documents_for_binding(txn, old_schema, &new_schema, context)
                .await?;
        }

        {
            use schema::definition_validation::{
                existing_field_mutations, ExistingFieldMutationRefusal,
            };
            let linked_transform = new_schema
                .previous_version
                .as_ref()
                .and_then(|previous| previous.transform.clone());
            let linked = linked_transform.is_some();
            let mutations = existing_field_mutations(old_schema, &new_schema);
            let needs_lens = mutations.iter().any(|mutation| mutation.requires_lens());
            // An empty lens converts nothing, so it carries a CRDT change but
            // neither a value of one kind into another nor a value to a new
            // name. The lens the edge ends up with is the inline migration,
            // which replaces a linked one, else the one registered
            // beforehand. That one is read from `lens_store`, which inside a
            // transaction also holds the lenses the transaction registered.
            let empty_lens = match (&migration, &linked_transform) {
                (Some(migration), _) => migration.lenses.is_empty(),
                (None, Some(transform)) if needs_lens => lens_store
                    .list()
                    .await
                    .map_err(Error::from)?
                    .get(transform)
                    .ok_or_else(|| {
                        Error::InvalidPatch(
                            ExistingFieldMutationRefusal::LensNotFound {
                                lens: transform.clone(),
                            }
                            .to_string(),
                        )
                    })?
                    .is_empty(),
                _ => false,
            };
            for mutation in mutations.iter().filter(|mutation| mutation.requires_lens()) {
                let field = mutation.field_name().to_string();
                if migration.is_none() && !linked {
                    return Err(Error::InvalidPatch(
                        ExistingFieldMutationRefusal::LensRequired { field }.to_string(),
                    ));
                }
                if empty_lens && mutation.changes_kind() {
                    return Err(Error::InvalidPatch(
                        ExistingFieldMutationRefusal::KindLensEmpty { field }.to_string(),
                    ));
                }
                // Stored documents keep the value under the old name, and
                // only a lens moves it.
                if empty_lens && mutation.renames() {
                    return Err(Error::InvalidPatch(
                        ExistingFieldMutationRefusal::RenameLensEmpty { field }.to_string(),
                    ));
                }
            }
        }

        // Go compatibility: respect explicit IsActive=false in the patch, otherwise default to true.
        // When IsActive was explicitly set to false in the patch, preserve it.
        // When the new version is inactive, keep the old version active.
        if !is_active_explicitly_set {
            new_schema.is_active = true;
        }

        let pending_binding = if policy_bound && new_schema.is_active {
            Some(self.stage_pending_binding(txn, &new_schema)?)
        } else {
            None
        };

        let committed_migration = if let Some(mut config) = migration {
            config.source_collection_version_id = old_version_id.to_string();
            config.destination_collection_version_id = new_version_id.clone();

            let lens = self.prepare_lens(config.clone()).await?;
            let config = lens.config.clone();
            lens_store
                .add_with_id(lens.id.clone(), config.clone())
                .await?;
            self.owe_lens_on_commit(txn, lens.id.clone(), config, lens_store.clone())?;
            new_schema.previous_version = Some(CollectionSource {
                source_collection_id: old_version_id.to_string(),
                transform: Some(lens.id.to_string()),
            });
            Some(lens)
        } else {
            None
        };

        // Create old schema copy for storage. If new schema is active, mark old as inactive.
        // If new schema is inactive (explicit IsActive=false), old version stays active.
        let mut old_schema_inactive = old_schema.clone();
        if new_schema.is_active {
            old_schema_inactive.is_active = false;
        }

        tracing::info!(
            collection = %collection_name,
            old_version = %old_version_id,
            new_version = %new_version_id,
            field_count = new_schema.fields.len(),
            "Creating new schema version"
        );

        // Prepare serialized data before getting systemstore reference
        let old_version_key = CollectionKey::new(old_version_id);
        let old_version_data = serde_json::to_vec(&old_schema_inactive).map_err(|e| {
            Error::collection_schema_json(
                format!(
                    "failed to serialize old schema version '{}'",
                    old_version_id
                ),
                e,
            )
        })?;
        let new_version_key = CollectionKey::new(&new_version_id);
        let new_version_data = serde_json::to_vec(&new_schema).map_err(|e| {
            Error::collection_schema_json(
                format!(
                    "failed to serialize new schema version '{}'",
                    new_version_id
                ),
                e,
            )
        })?;
        let name_key = CollectionNameKey::new(actual_name);
        let version_index_key = CollectionVersionKey::new(collection_id, &new_version_id);
        let old_version_index_key = CollectionVersionKey::new(collection_id, old_version_id);

        // Perform all writes in a scoped block so systemstore reference is dropped
        {
            let systemstore = txn.systemstore()?;

            crate::collection::parts::prepare(self.store().as_ref(), &systemstore, &new_schema)
                .await?;

            // 1. Store old version at /collection/id/{old_version_id} with is_active = false
            systemstore
                .set(&old_version_key.bytes(), &old_version_data)
                .await
                .map_err(Error::from)?;

            // 2. Store new version at /collection/id/{new_version_id}
            systemstore
                .set(&new_version_key.bytes(), &new_version_data)
                .await
                .map_err(Error::from)?;

            // 3. Update /collection/name/{name} - only point to new version if it's active.
            // If new version is inactive, keep name pointing to old version (which stays active).
            if new_schema.is_active {
                // The source of the patch can be an inactive sibling. The
                // name handoff retires the collection's current claim.
                crate::database::action::retire_active_refresh(&systemstore, collection_id).await?;
                systemstore
                    .set(&name_key.bytes(), new_version_id.as_bytes())
                    .await
                    .map_err(Error::from)?;
                crate::definition::migration::owe_reindex(
                    &systemstore,
                    &self.collections,
                    collection_id,
                    None,
                )
                .await?;
            }

            // 4. Add version index at /collection/version/{collection_id}/{new_version_id}
            systemstore
                .set(&version_index_key.bytes(), b"1")
                .await
                .map_err(Error::from)?;

            // 5. Also ensure old version is in the version index (may already exist)
            systemstore
                .set(&old_version_index_key.bytes(), b"1")
                .await
                .map_err(Error::from)?;

            if let Some(previous_collection_id) = replaced_version_index_collection_id {
                let stale_index_key =
                    CollectionVersionKey::new(previous_collection_id, &new_version_id);
                systemstore
                    .delete(&stale_index_key.bytes())
                    .await
                    .map_err(Error::from)?;
            }

            if let Some(lens) = &committed_migration {
                lens.write(&txn.blockstore()?, &systemstore).await?;
            }
        } // systemstore reference dropped here

        // Store field and collection definition blocks in blockstore for Bitswap sync.
        // New fields have no definition head; changed fields point at the field
        // block they replace, so a replica can apply the replacement by identity.
        {
            let blockstore = txn.blockstore()?;

            let commitments = schema::Commitments::of(&new_schema);
            let mut field_cids = Vec::new();
            for update in super::version::field_definition_updates(&new_schema, old_schema) {
                let field = &new_schema.fields[update.index];
                match schema::generate_field_block_with_priority_and_heads(
                    field,
                    1,
                    &update.heads,
                    commitments.is_governed(),
                ) {
                    Ok(block_with_cid) => {
                        blockstore
                            .set(&block_with_cid.cid.to_bytes(), &block_with_cid.bytes)
                            .await
                            .map_err(Error::from)?;
                        field_cids.push(block_with_cid.cid);
                    }
                    Err(e) => {
                        tracing::warn!(
                            field_name = %field.name,
                            error = %e,
                            "Failed to generate field block for patch"
                        );
                    }
                }
            }

            // Generate and store the collection definition block
            let name_changed = new_schema.name != old_schema.name;
            let col_name = if name_changed {
                Some(new_schema.name.as_str())
            } else {
                None
            };
            match schema::generate_collection_block_full_with_query(
                col_name,
                &field_cids,
                collection_priority,
                &collection_heads,
                query_select.as_deref(),
                query_transform.as_ref(),
                commitments,
            ) {
                Ok(block_with_cid) => {
                    blockstore
                        .set(&block_with_cid.cid.to_bytes(), &block_with_cid.bytes)
                        .await
                        .map_err(Error::from)?;
                }
                Err(e) => {
                    tracing::warn!(
                        collection_name = %actual_name,
                        error = %e,
                        "Failed to generate collection block for patch"
                    );
                }
            }
        }

        if let Ok(new_cid) = cid::Cid::try_from(new_version_id.as_str()) {
            txn.stage_schema_head(collection_id, new_cid, collection_priority);
            let schema_heads = std::sync::Arc::clone(&self.schema_heads);
            let head_collection_id = collection_id.to_owned();
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                schema_heads.insert(head_collection_id, (vec![new_cid], collection_priority));
            })))?;
        }

        let collections = std::sync::Arc::clone(&self.collections);
        let registered_name = actual_name.to_string();
        let active = new_schema.is_active;
        let cached_collection = if active {
            Some(Collection::load_index_actions(new_schema.clone(), &txn.systemstore()?).await?)
        } else {
            None
        };
        if let Some(collection) = &cached_collection {
            if new_schema.name != actual_name {
                txn.uncache_collection(actual_name);
            }
            txn.cache_collection_named(&registered_name, collection.clone());
        }
        let published_binding = pending_binding;
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            if let Some(collection) = cached_collection {
                collections.publish_named(&registered_name, collection, &[]);
            }
            if let Some((policies, collection_id)) = published_binding {
                policies.remove(&collection_id);
            }
        })))?;
        if new_schema.is_active {
            let view = txn.datastore()?;
            crate::document_projection::project_document(&(view), actual_name, "").await?;
            if new_schema.name != actual_name {
                crate::document_projection::project_document(&(view), &new_schema.name, "").await?;
            }
        }
        // Cross-collection one-to-one index creation.
        // When collections are patched sequentially (e.g., Author then Book), the
        // primary side (Author) may not get its unique index when it is stored
        // because the other side (Book) didn't have the relation field yet. Now that
        // this collection is stored, check if any OTHER collection has a primary
        // non-array relation that targets this collection and now forms a one-to-one,
        // and add the missing unique index.
        if new_schema.is_active {
            self.create_cross_collection_one_to_one_indexes(context, txn, &new_schema)
                .await?;
        }

        Ok(StoredVersion {
            schema: new_schema,
            migration: committed_migration,
        })
    }

    /// Publish the policy `new_schema` binds as its collection's binding
    /// policy just before `txn` commits, so a block served while the commit
    /// lands is already governed by it, and withdraw it if `txn` aborts after
    /// publishing it: an abort that never published leaves another
    /// transaction's entry alone. The caller removes the returned entry once
    /// the version is cached.
    pub(crate) fn stage_pending_binding(
        &self,
        txn: &DbTxn,
        new_schema: &CollectionVersion,
    ) -> Result<(Arc<crate::database::BindingPolicies>, String)> {
        let policy = new_schema.policy.clone().ok_or_else(|| {
            Error::InvalidPatch("policy binding has no policy to apply".to_string())
        })?;
        let collection_id = new_schema.collection_id.clone();
        let binding_policies = Arc::clone(&self.binding_policies);
        let published = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (before_commit_policies, before_commit_published) =
            (Arc::clone(&binding_policies), Arc::clone(&published));
        let before_commit_collection_id = collection_id.clone();
        let before_commit_policy = policy.clone();
        txn.before_commit(Box::new(move || {
            before_commit_policies.insert(
                before_commit_collection_id.clone(),
                before_commit_policy.clone(),
            );
            before_commit_published.store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        }))?;
        let abort_policies = Arc::clone(&binding_policies);
        let abort_collection_id = collection_id.clone();
        txn.on_abort(OnAbort::Sync(Box::new(move || {
            if published.load(std::sync::atomic::Ordering::Acquire)
                && abort_policies.get(&abort_collection_id).as_ref() == Some(&policy)
            {
                abort_policies.remove(&abort_collection_id);
            }
        })))?;
        Ok((binding_policies, collection_id))
    }

    /// What a version that becomes active with a policy its collection's
    /// current version does not carry owes in the transaction that activates
    /// it: every retained document registered under the policy, and the
    /// policy published as the binding one until the version is cached. A
    /// patch that adds a version and an activation of a stored one take this
    /// path; a patch that changes a version registers and stages in
    /// `store_new_version`. `current` is the collection's active version
    /// before, if it has one.
    pub(crate) async fn register_binding(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        current: Option<&CollectionVersion>,
        new_schema: &CollectionVersion,
    ) -> Result<(Arc<crate::database::BindingPolicies>, String)> {
        self.register_retained_documents_for_binding(
            txn,
            current.unwrap_or(new_schema),
            new_schema,
            context,
        )
        .await?;
        self.stage_pending_binding(txn, new_schema)
    }

    /// Register every retained document under the policy a new active version
    /// binds, in that version's transaction, owned by the caller. A collection
    /// with none needs no caller or provider to register them; one whose
    /// document is already registered under the policy keeps that registration.
    /// The collection's cached policy only changes after commit, so no reader
    /// can observe the new policy before its retained documents are registered.
    async fn register_retained_documents_for_binding(
        &self,
        txn: &DbTxn,
        old_schema: &CollectionVersion,
        new_schema: &CollectionVersion,
        context: &defra_core::RequestContext,
    ) -> Result<()> {
        let policy = new_schema.policy.as_ref().ok_or_else(|| {
            Error::InvalidPatch("policy binding has no policy to apply".to_string())
        })?;
        let collection = Collection::new(old_schema.clone(), self.crdts().clone());
        let datastore = txn.datastore()?;
        let systemstore = txn.systemstore()?;
        let documents = collection
            .get_all_with_datastore_including_deleted_validated(&datastore, &systemstore)
            .await?;
        if documents.is_empty() {
            return Ok(());
        }
        let owner = context
            .identity()
            .ok_or_else(|| {
                Error::InvalidPatch(format!(
                    "binding a policy to collection '{}' requires an identity to own its retained documents",
                    new_schema.name
                ))
            })
            .and_then(|identity| {
                identity::Did::new(identity).map_err(|error| {
                    Error::InvalidPatch(format!("malformed policy binding identity: {error}"))
                })
            })?;
        let provider = self.document_acp().ok_or_else(|| {
            Error::InvalidPatch(format!(
                "binding a policy to collection '{}' requires a document access provider",
                new_schema.name
            ))
        })?;
        let bound = provider.bind_transaction(txn.acpstore()?).ok_or_else(|| {
            Error::InvalidPatch(format!(
                "binding a policy to collection '{}' requires a document access provider that can join the activation transaction, so retained documents are registered before access opens",
                new_schema.name
            ))
        })?;

        for document in documents {
            let doc_id = document.id().ok_or_else(|| {
                Error::InvalidPatch(format!(
                    "collection '{}' has a retained document without an ID",
                    new_schema.name
                ))
            })?;
            let doc_id = doc_id.to_string();
            let registration = |error: acp::Error| {
                Error::Acp(format!(
                    "failed to register retained document {doc_id} under policy '{}': {error}",
                    policy.id
                ))
            };
            if bound
                .is_doc_registered(&policy.id, &policy.resource_name, &doc_id)
                .await
                .map_err(registration)?
            {
                continue;
            }
            bound
                .register_doc_object(&owner, &policy.id, &policy.resource_name, &doc_id, &[])
                .await
                .map_err(registration)?;
        }
        Ok(())
    }

    /// The follow-up to a stored version once its transaction commits:
    /// register its lens, drop the pending migration it consumed, and rebuild
    /// the indexes an activation owes.
    pub(crate) async fn after_version_stored(
        &self,
        stored: StoredVersion,
        commit: Option<&crate::txn::fence::CommitToken>,
    ) {
        let StoredVersion {
            schema: new_schema,
            migration: committed_migration,
        } = stored;
        let new_version_id = &new_schema.version_id;
        if let Some(lens) = committed_migration {
            self.bump_migration_generation();
            self.register_committed_lens(lens.id, lens.config).await;
        }

        // Clean up any pending migration that was linked to this version
        self.pending_migrations.remove(new_version_id);

        // After switching active versions, rebuild the indexes the switch owes.
        if new_schema.is_active {
            self.settle_owed_reindexes_with_commit(commit).await;
        }
    }

    /// Check other active collections for primary relation fields that target
    /// `just_patched` and now form one-to-one relations needing unique indexes.
    async fn create_cross_collection_one_to_one_indexes(
        &self,
        context: &defra_core::RequestContext,
        txn: &mut DbTxn,
        just_patched: &CollectionVersion,
    ) -> Result<()> {
        // Candidates are the other active versions as this transaction sees
        // them, so a collection stored earlier in the same patch is included.
        let candidates: Vec<(String, CollectionVersion)> = self
            .get_all_collection_versions_with_txn(txn)
            .await?
            .into_iter()
            .filter(|version| version.is_active && version.name != just_patched.name)
            .map(|version| (version.name.clone(), version))
            .collect();

        for (coll_name, other_schema) in &candidates {
            let mut one_to_one = Vec::new();
            for field in &other_schema.fields {
                if !field.kind.is_relation() || field.kind.is_array() || !field.is_primary {
                    continue;
                }
                let rel_name = match field.relation_name.as_ref() {
                    Some(n) => n,
                    None => continue,
                };
                let target_col_id = match field.kind.relation_collection_id() {
                    Some(id) => id,
                    None => continue,
                };
                // Only interested in relations targeting the just-patched collection
                if target_col_id != just_patched.name && target_col_id != just_patched.collection_id
                {
                    continue;
                }
                // Find the matching field on just_patched
                let matching_field =
                    just_patched.field_by_relation(rel_name, &other_schema.name, &field.name);
                if matching_field.is_some_and(|f| !f.kind.is_array()) {
                    one_to_one.push(field.name.as_str());
                }
            }
            if one_to_one.is_empty() {
                continue;
            }

            let mut index_changes = Vec::new();
            let mut updated_schema = other_schema.clone();
            let max_index_id = updated_schema
                .indexes
                .iter()
                .map(|idx| idx.id)
                .max()
                .unwrap_or(0);
            let retired = crate::index::manager::index_id_floor(
                &txn.datastore()?,
                updated_schema.resolved_root_id(),
            )
            .await?;
            let mut next_id = max_index_id.max(retired);

            for field_name in one_to_one {
                // Check if unique index already exists
                match updated_schema.ensure_one_to_one_unique_index(field_name, &mut || {
                    next_id += 1;
                    next_id
                }) {
                    Ok(Some(index)) => {
                        index_changes.push((index.id, None));
                        updated_schema.indexes.push(index);
                    }
                    Ok(None) => {}
                    Err(e) => return Err(Error::InvalidSchemaPatch(e)),
                }
            }

            if !index_changes.is_empty() {
                // Adding an automatic unique index mutates `updated_schema`'s
                // collection, so the caller must hold `patch-collection` on it.
                self.check_collection_access_in_txn(
                    context,
                    txn.acpstore()?,
                    &updated_schema.collection_id,
                    acp::nac::NodePermission::CollectionPatch,
                )
                .await?;
                // Store updated schema with new indexes
                let key = CollectionKey::new(&updated_schema.version_id);
                let data = serde_json::to_vec(&updated_schema).map_err(|e| {
                    Error::collection_schema_json(
                        format!(
                            "failed to serialize updated schema '{}'",
                            updated_schema.version_id
                        ),
                        e,
                    )
                })?;
                {
                    let systemstore = txn.systemstore()?;
                    systemstore
                        .set(&key.bytes(), &data)
                        .await
                        .map_err(Error::from)?;
                }
                let cached_collection =
                    Collection::load_index_actions(updated_schema.clone(), &txn.systemstore()?)
                        .await?;
                txn.cache_collection(cached_collection.clone());
                let collections = std::sync::Arc::clone(&self.collections);
                let registered_name = coll_name.to_string();
                txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                    collections.publish_named(&registered_name, cached_collection, &index_changes);
                })))?;
            }
        }

        Ok(())
    }
}

/// A version [`crate::database::DB::store_new_version`] wrote, and the lens it
/// committed, for the follow-up once its transaction commits.
pub(crate) struct StoredVersion {
    pub(super) schema: CollectionVersion,
    pub(crate) migration: Option<crate::definition::migration::committed_lenses::PreparedLens>,
}

/// The patch-controlled choices a new collection version is stored with.
pub(crate) struct VersionWriteOptions {
    pub(crate) is_active_explicitly_set: bool,
    pub(crate) policy_bound: bool,
    /// Where a lens registered beforehand is read from: the database's
    /// store, or inside a transaction the transaction's own, which also
    /// holds the lenses it registered.
    pub(crate) lens_store: Arc<dyn lens::TransformStore>,
}
