use super::*;
use rapidhash::HashSetExt;
use storage::corekv::OnCommit;

impl<S> crate::database::DB<S>
where
    S: Store,
{
    /// Delete a collection within an existing transaction.
    ///
    /// This removes:
    /// 1. The collection schema from `/collection/id/{version_id}`
    /// 2. The name mapping from `/collection/name/{name}`
    /// 3. The version index entry from `/collection/version/{collection_id}/{version_id}`
    ///
    /// Note: This does NOT delete documents. Use `truncate_collection` first if needed.
    ///
    /// Its `@chunk` collections go with it. Returns each deleted collection's
    /// name and short ID.
    #[instrument(skip(self, txn), fields(collection = %name), name = "db.delete_collection")]
    pub(crate) async fn delete_collection_with_txn(
        &self,
        txn: &mut DbTxn<S>,
        name: &str,
    ) -> Result<Vec<(String, u32)>> {
        let chunk_collections: Vec<String> = match txn.get_collection(name).await? {
            Some(collection) => collection
                .schema()
                .chunked_fields
                .iter()
                .map(|chunked| chunked.collection(name))
                .collect(),
            None => Vec::new(),
        };
        let mut deleted = vec![(
            name.to_string(),
            self.delete_one_collection(txn, name).await?,
        )];
        for chunks in chunk_collections {
            if txn.get_collection(&chunks).await?.is_some() {
                let short_id = self.delete_one_collection(txn, &chunks).await?;
                deleted.push((chunks, short_id));
            }
        }
        Ok(deleted)
    }

    async fn delete_one_collection(&self, txn: &mut DbTxn<S>, name: &str) -> Result<u32> {
        // Get the collection to find its version_id and collection_id
        let collection = txn
            .get_collection(name)
            .await?
            .ok_or_else(|| Error::CollectionNotFound(name.to_string()))?;
        if let Some(source) = &collection.schema().chunk_of {
            if txn.get_collection(&source.collection).await?.is_some() {
                crate::chunk::ensure_admin_changeable(collection.schema())?;
            }
        }

        let version_id = collection.version_id().to_string();
        let collection_id = collection.collection_id().to_string();

        let systemstore = txn.systemstore()?;

        // 1. Delete the full schema from /collection/id/{version_id}
        let collection_key = CollectionKey::new(&version_id);
        systemstore
            .delete(&collection_key.bytes())
            .await
            .map_err(Error::from)?;

        // 2. Delete the name mapping from /collection/name/{name}
        let name_key = CollectionNameKey::new(name);
        systemstore
            .delete(&name_key.bytes())
            .await
            .map_err(Error::from)?;

        // The last version of the collection goes with every relation on it,
        // in this transaction, so a collection added again under the same ID
        // has none. Deleting only the active version keeps them while another
        // version remains (`defra.acp.nac_collection_scope.delete`).
        //
        // This scan decides whether another version remains, so it is
        // validated: a concurrent patch that adds a version inside the range
        // aborts this delete rather than letting it clear relations the new
        // version still needs.
        let version_index_key = CollectionVersionKey::new(&collection_id, &version_id);
        let mut remaining = systemstore
            .iterator(
                IterOptions::new()
                    .with_validation(true)
                    .with_prefix(CollectionVersionKey::collection_prefix(&collection_id)),
            )
            .await
            .map_err(Error::from)?;
        let mut has_other_version = false;
        while let Some(pair) = remaining.next().await.map_err(Error::Storage)? {
            if pair.key != version_index_key.bytes() {
                has_other_version = true;
                break;
            }
        }
        remaining.close().await.map_err(Error::Storage)?;
        if !has_other_version {
            let ids = [collection_id.clone()];
            self.clear_collection_relations_in_txn(txn.acpstore()?, &ids)
                .await?;
        }

        crate::document_projection::project_document(&(txn.datastore()?), name, "").await?;

        // 3. Delete the version index entry from /collection/version/{collection_id}/{version_id}
        systemstore
            .delete(&version_index_key.bytes())
            .await
            .map_err(Error::from)?;

        // The collection's queries go with its last version.
        let mut versions = systemstore
            .iterator(
                IterOptions::new()
                    .with_prefix(CollectionVersionKey::collection_prefix(&collection_id)),
            )
            .await?;
        let remaining = versions.next().await.map_err(Error::Storage)?.is_some();
        versions.close().await.map_err(Error::Storage)?;
        if !remaining {
            crate::sync_query::forget_collection(
                &systemstore,
                collection.schema().resolved_root_id(),
                Some(&self.owed.requests),
            )
            .await?;
        }

        // Remove from transaction's cache
        txn.uncache_collection(name);

        tracing::info!(
            collection_name = %name,
            version_id = %version_id,
            collection_id = %collection_id,
            "Deleted collection"
        );

        Ok(collection.schema().resolved_root_id())
    }

    /// [`Self::delete_collection_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn delete_collection(&self, name: &str) -> Result<()> {
        self.delete_collection_as(&defra_core::RequestContext::ambient(), name)
            .await
    }

    /// Delete a collection.
    ///
    /// This creates a new transaction, calls `delete_collection_with_txn`, commits,
    /// and updates the process-wide cache.
    ///
    /// Note: This does NOT delete documents. Use `truncate_collection` first if needed.
    #[instrument(skip(self), fields(collection = %name), name = "db.delete_collection_auto")]
    pub async fn delete_collection_as(
        &self,
        context: &defra_core::RequestContext,
        name: &str,
    ) -> Result<()> {
        let mut txn = self.new_txn(false).await?;
        // Authorize the whole removal set before deleting anything: a delete
        // takes the named collection's `@chunk` collections with it, so a
        // caller that may patch the parent but not a chunk collection is
        // refused here (`defra.acp.nac_collection_scope.batches`).
        let mut targets: Vec<Option<String>> = Vec::new();
        let named = txn.get_collection(name).await?;
        targets.push(named.as_ref().map(|col| col.collection_id().to_owned()));
        if let Some(collection) = &named {
            for chunked in &collection.schema().chunked_fields {
                let chunks = chunked.collection(collection.name());
                targets.push(
                    txn.get_collection(&chunks)
                        .await?
                        .map(|col| col.collection_id().to_owned()),
                );
            }
        }
        for target in &targets {
            if let Err(error) = self
                .check_collection_or_node_access_in_txn(
                    context,
                    txn.acpstore()?,
                    target.as_deref(),
                    acp::nac::NodePermission::CollectionPatch,
                )
                .await
            {
                let _ = txn.discard();
                return Err(error);
            }
        }

        match self.delete_collection_with_txn(&mut txn, name).await {
            Ok(deleted) => {
                let collections = std::sync::Arc::clone(&self.collections);
                let codes = std::sync::Arc::clone(&self.vector_codes);
                txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                    collections.rcu(|old| {
                        let mut cache = old.clone();
                        for (name, _) in &deleted {
                            cache.remove(name);
                        }
                        cache
                    });
                    for (_, short_id) in &deleted {
                        codes.evict_collection(*short_id);
                    }
                })))?;
                txn.commit().await?;

                Ok(())
            }
            Err(e) => {
                if let Err(discard_err) = txn.discard() {
                    tracing::warn!(
                        error = %discard_err,
                        original_error = %e,
                        "Transaction discard failed after delete_collection error"
                    );
                }
                Err(e)
            }
        }
    }

    /// [`Self::delete_collections_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn delete_collections(&self, names: Vec<String>, active_only: bool) -> Result<()> {
        self.delete_collections_as(&defra_core::RequestContext::ambient(), names, active_only)
            .await
    }

    /// Delete one or more collections by name in a single call (Go #4688 parity).
    ///
    /// - If `active_only` is true, only the active head version of each named
    ///   collection is removed; earlier versions are kept intact.
    /// - If `active_only` is false (Go's default), every version of each named
    ///   collection is removed.
    ///
    /// Names are deduplicated. Name resolution happens up-front: if any name
    /// is unknown, no deletion is performed. Validation (no documents, no
    /// orphan child versions outside the batch, the `@chunk` rules) is
    /// delegated to `delete_collection_versions_batch`.
    pub async fn delete_collections_as(
        &self,
        context: &defra_core::RequestContext,
        names: Vec<String>,
        active_only: bool,
    ) -> Result<()> {
        if names.is_empty() {
            self.check_node_access_as(context, acp::nac::NodePermission::CollectionPatch)
                .await?;
            return Err(Error::InvalidPatch(
                "collection name required: pass at least one name to delete".into(),
            ));
        }
        if names.iter().any(String::is_empty) {
            self.check_node_access_as(context, acp::nac::NodePermission::CollectionPatch)
                .await?;
            return Err(Error::InvalidPatch("collection name can't be empty".into()));
        }

        let mut seen_names = rapidhash::RapidHashSet::new();
        let unique_names: Vec<String> = names
            .into_iter()
            .filter(|n| seen_names.insert(n.clone()))
            .collect();

        let mut txn = self.new_txn(false).await?;
        let outcome: Result<Vec<super::DeletedVersion>> = async {
            let all_versions = self.get_all_collection_versions_with_txn(&txn).await?;
            let mut version_ids: Vec<String> = Vec::new();
            let mut seen_versions = rapidhash::RapidHashSet::new();
            let mut checked_collections = rapidhash::RapidHashSet::new();
            let mut missing_name: Option<String> = None;

            // Check every collection named in the batch before mutating any of
            // them (`defra.acp.nac_collection_scope.batches`). Resolve each
            // target by its registered lookup name (`CollectionNameKey`) inside
            // this transaction so renamed collections keep their registered
            // lookup name just as `DB::get_collection` does.
            for name in &unique_names {
                let mapped = {
                    let systemstore = txn.systemstore()?;
                    systemstore
                        .get(&CollectionNameKey::new(name).bytes())
                        .await
                        .map_err(Error::from)?
                };
                // A name key holds either a version ID (the current format) or,
                // for a collection written before that format, the serialized
                // schema itself; `DbTxn::get_collection` decodes both, so this
                // does too (`crates/database/db/src/txn/mod.rs`).
                let active_version_id = mapped
                    .as_deref()
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .filter(|text| !text.starts_with('{'))
                    .map(str::to_owned);
                let legacy_version_id = mapped.as_deref().and_then(|bytes| {
                    serde_json::from_slice::<schema::CollectionVersion>(bytes)
                        .ok()
                        .map(|stored| stored.version_id)
                });
                let active = active_version_id
                    .as_deref()
                    .or(legacy_version_id.as_deref())
                    .and_then(|vid| {
                        all_versions
                            .iter()
                            .find(|v| v.version_id == vid && !v.is_placeholder)
                    });
                let target_id = active.map(|v| v.collection_id.clone());
                if checked_collections.insert(target_id.clone()) {
                    self.check_collection_or_node_access_in_txn(
                        context,
                        txn.acpstore()?,
                        target_id.as_deref(),
                        acp::nac::NodePermission::CollectionPatch,
                    )
                    .await?;
                }
                let Some(active) = active else {
                    missing_name.get_or_insert_with(|| name.clone());
                    continue;
                };
                if active_only {
                    if seen_versions.insert(active.version_id.clone()) {
                        version_ids.push(active.version_id.clone());
                    }
                } else {
                    for v in &all_versions {
                        if v.collection_id == active.collection_id
                            && seen_versions.insert(v.version_id.clone())
                        {
                            version_ids.push(v.version_id.clone());
                        }
                    }
                }
            }
            if let Some(missing) = missing_name {
                return Err(Error::CollectionNotFound(missing));
            }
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
}
