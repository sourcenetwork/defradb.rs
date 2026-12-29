use super::*;

impl crate::database::DB {
    /// Store a version the patch added under a version ID no stored version
    /// has, as Go's `SaveCollection` does: the version itself, its entry in
    /// its collection's version index, and, when it is active, the
    /// collection's name and cache entry.
    ///
    /// Validation has already refused a version of a collection that does not
    /// exist, so `version` belongs to a stored collection. Its writes run in
    /// `txn`, which the caller commits.
    pub(crate) async fn store_added_version(
        &self,
        txn: &mut DbTxn,
        version: CollectionVersion,
    ) -> Result<()> {
        let version_id = &version.version_id;
        let data = serde_json::to_vec(&version).map_err(|e| {
            Error::collection_schema_json(
                format!("failed to serialize added schema version '{version_id}'"),
                e,
            )
        })?;
        {
            let systemstore = txn.systemstore()?;
            systemstore
                .set(&CollectionKey::new(version_id).bytes(), &data)
                .await?;
            systemstore
                .set(
                    &CollectionVersionKey::new(&version.collection_id, version_id).bytes(),
                    b"1",
                )
                .await?;
            if version.is_active {
                crate::database::action::retire_active_refresh(
                    &systemstore,
                    &version.collection_id,
                )
                .await?;
                let replaces_on_demand =
                    crate::view::activation::serves_on_demand(&systemstore, &version.name).await?;
                systemstore
                    .set(
                        &CollectionNameKey::new(&version.name).bytes(),
                        version_id.as_bytes(),
                    )
                    .await?;
                self.activate_new_view_version(txn, &version, replaces_on_demand)
                    .await?;
            }
        }

        let lens_collection = version
            .previous_version
            .as_ref()
            .is_some_and(|source| source.transform.is_some())
            .then(|| version.collection_id.clone());

        if version.is_active {
            let systemstore = txn.systemstore()?;
            let mut rooted = version.clone();
            crate::collection::populate_collection_root_id(&systemstore, &mut rooted).await?;
            crate::sync_query::refuse_filtered_field_change(&systemstore, &rooted).await?;
            crate::sync_query::restart_backfills(
                &systemstore,
                &txn.datastore()?,
                rooted.resolved_root_id(),
                Some(&self.owed.requests),
            )
            .await?;
            let registered_name = version.name.clone();
            let cached_collection =
                Collection::load_index_actions(rooted, &txn.systemstore()?).await?;
            if txn.is_explicit() {
                txn.cache_collection(cached_collection.clone());
            }
            let collections = std::sync::Arc::clone(&self.collections);
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                report_added(cached_collection.schema());
                collections.publish_named(&registered_name, cached_collection, &[]);
            })))?;
        } else {
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                report_added(&version)
            })))?;
        }
        if let Some(collection_id) = lens_collection {
            // The cached version may be another one: a transform anywhere in
            // the history puts a lens in it.
            let collections = std::sync::Arc::clone(&self.collections);
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                collections.rcu(|old| {
                    let mut cache = old.clone();
                    cache.note_lens(&collection_id);
                    cache
                });
            })))?;
        }
        Ok(())
    }
}

fn report_added(version: &CollectionVersion) {
    tracing::info!(
        collection = %version.name,
        version = %version.version_id,
        is_active = version.is_active,
        "Stored collection version added by patch"
    );
}
