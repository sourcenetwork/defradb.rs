use super::*;
use storage::corekv::IterOptions;

impl crate::database::DB {
    /// Store a version the patch added under a version ID no stored version
    /// has, as Go's `SaveCollection` does: the version itself, its entry in
    /// its collection's version index, and, when it is active, the
    /// collection's name and cache entry.
    ///
    /// Validation has already refused a version of a collection that does not
    /// exist, so `version` belongs to a stored collection. Its writes run in
    /// `txn`, which the caller commits. A version that binds a policy has
    /// registered its retained documents (`register_binding`); its policy
    /// reaches readers with the collection this commit publishes.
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
                deactivate_other_versions(&systemstore, &version).await?;
                systemstore
                    .set(
                        &CollectionNameKey::new(&version.name).bytes(),
                        version_id.as_bytes(),
                    )
                    .await?;
            }
        }

        let lens_collection = version
            .previous_version
            .as_ref()
            .is_some_and(|source| source.transform.is_some())
            .then(|| version.collection_id.clone());

        if version.is_active {
            let registered_name = version.name.clone();
            let cached_collection =
                Collection::load_index_actions(version, &txn.systemstore()?).await?;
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

/// Retire the collection's other active versions: one collection serves one
/// version, and an active version the patch added takes its place. A changed
/// version the same patch stored inactive leaves the previous one active.
/// The scan decides what is retired, so it is validated.
async fn deactivate_other_versions(
    systemstore: &datastore::NamespaceView,
    version: &CollectionVersion,
) -> Result<()> {
    let opts = IterOptions::new()
        .with_prefix(CollectionVersionKey::collection_prefix(
            &version.collection_id,
        ))
        .with_validation(true);
    let mut iter = systemstore.iterator(opts).await?;
    let mut other_ids = Vec::new();
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        let key = String::from_utf8_lossy(&pair.key);
        if let Some(other_id) = key.rsplit('/').next() {
            if other_id != version.version_id {
                other_ids.push(other_id.to_owned());
            }
        }
    }
    iter.close().await.map_err(Error::Storage)?;
    for other_id in other_ids {
        let key = CollectionKey::new(&other_id).bytes();
        let Some(bytes) = systemstore.get(&key).await? else {
            continue;
        };
        let Ok(mut other) = serde_json::from_slice::<CollectionVersion>(&bytes) else {
            continue;
        };
        if !other.is_active {
            continue;
        }
        other.is_active = false;
        let data = serde_json::to_vec(&other).map_err(|e| {
            Error::collection_schema_json(
                format!("failed to serialize schema version '{other_id}'"),
                e,
            )
        })?;
        systemstore.set(&key, &data).await?;
        // The name the retired version served under moves with the
        // collection: a pointer left on an inactive version would shadow the
        // added one after a reload.
        if other.name != version.name {
            let name_key = CollectionNameKey::new(&other.name).bytes();
            if systemstore.get(&name_key).await?.as_deref() == Some(other_id.as_bytes()) {
                systemstore.delete(&name_key).await?;
            }
        }
    }
    Ok(())
}

fn report_added(version: &CollectionVersion) {
    tracing::info!(
        collection = %version.name,
        version = %version.version_id,
        is_active = version.is_active,
        "Stored collection version added by patch"
    );
}
