//! Collection listing, activation and deletion inside a transaction.

use super::*;
use crate::collection::ops::version::remaining_schema_head;
use rapidhash::HashSetExt;
use storage::corekv::OnCommit;

impl DbTransactionRegistry {
    /// [`Self::get_collections_in_txn_as`] in [`RequestContext::ambient`].
    pub async fn get_collections_in_txn(
        &self,
        txn_id: &str,
    ) -> Result<Vec<schema::CollectionVersion>> {
        self.get_collections_in_txn_as(&RequestContext::ambient(), txn_id)
            .await
    }

    /// Get all collection versions visible within a transaction.
    ///
    /// This reads from the transaction's systemstore, which includes both
    /// committed data and any uncommitted writes made within this transaction
    /// (e.g., placeholders from `set_migration_in_txn`).
    pub async fn get_collections_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
    ) -> Result<Vec<schema::CollectionVersion>> {
        let db = self.db.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;

                let systemstore = txn.systemstore()?;
                let prefix = storage::keys::systemstore::CollectionKey::collection_prefix();
                let opts = storage::corekv::IterOptions::new().with_prefix(prefix);
                let mut iter = systemstore.iterator(opts).await.map_err(Error::from)?;

                let mut versions = Vec::new();
                while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
                    match serde_json::from_slice::<schema::CollectionVersion>(&pair.value) {
                        Ok(mut col) => {
                            crate::collection::populate_collection_root_id(&systemstore, &mut col)
                                .await?;
                            if db.is_collection_forbidden(&col.collection_id)?
                                && !txn.was_collection_created(&col.collection_id)
                            {
                                continue;
                            }
                            versions.push(col);
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "Failed to deserialize collection version during txn scan"
                            );
                        }
                    }
                }
                iter.close().await.map_err(Error::Storage)?;

                Ok(versions)
            })
        })
        .await
    }

    /// Select collection versions visible in `txn_id` for `selector`, checking
    /// `get-collection` on each targeted collection inside the same
    /// transaction turn.
    pub async fn select_collections_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        selector: &schema::CollectionSelector,
    ) -> Result<Vec<schema::CollectionVersion>> {
        let db = self.db.clone();
        let request = context.clone();
        let selector = selector.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                let versions = {
                    let systemstore = txn.systemstore()?;
                    let prefix = storage::keys::systemstore::CollectionKey::collection_prefix();
                    let opts = storage::corekv::IterOptions::new().with_prefix(prefix);
                    let mut iter = systemstore.iterator(opts).await.map_err(Error::from)?;

                    let mut versions = Vec::new();
                    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
                        match serde_json::from_slice::<schema::CollectionVersion>(&pair.value) {
                            Ok(mut col) => {
                                crate::collection::populate_collection_root_id(
                                    &systemstore,
                                    &mut col,
                                )
                                .await?;
                                if db.is_collection_forbidden(&col.collection_id)?
                                    && !txn.was_collection_created(&col.collection_id)
                                {
                                    continue;
                                }
                                versions.push(col);
                            }
                            Err(e) => {
                                tracing::warn!(
                                    error = %e,
                                    "Failed to deserialize collection version during txn scan"
                                );
                            }
                        }
                    }
                    iter.close().await.map_err(Error::Storage)?;
                    versions
                };
                for target in crate::collection::ops::selector_access_targets(&selector, &versions)
                {
                    db.check_collection_or_node_access_in_txn(
                        &request,
                        txn.acpstore()?,
                        target.as_deref(),
                        acp::nac::NodePermission::CollectionGet,
                    )
                    .await?;
                }
                crate::collection::ops::select(versions, &selector)
            })
        })
        .await
    }

    /// [`Self::set_collection_active_in_txn_as`] in [`RequestContext::ambient`].
    pub async fn set_collection_active_in_txn(
        &self,
        txn_id: &str,
        version_id: &str,
        is_active: bool,
    ) -> Result<schema::CollectionVersion> {
        self.set_collection_active_in_txn_as(
            &RequestContext::ambient(),
            txn_id,
            version_id,
            is_active,
        )
        .await
    }

    pub async fn set_collection_active_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        version_id: &str,
        is_active: bool,
    ) -> Result<schema::CollectionVersion> {
        let db = self.db.clone();
        let request = context.clone();
        let version_id = version_id.to_owned();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let version_id = version_id.as_str();
                let caches = owned.caches();
                if is_active {
                    owned.begin_operation_statement()?;
                    let result = async {
                        let txn = owned.alone()?;
                        let target = db
                            .stage_active_collection_version(txn, &request, version_id, None)
                            .await?;
                        let commit_token = txn.commit_token();
                        txn.on_commit(OnCommit::Async(Box::new(move || {
                            Box::pin(async move {
                                let commit = commit_token.load_clone();
                                if let Some(commit) = &commit {
                                    commit.landed();
                                }
                                db.settle_owed_reindexes_with_commit(commit.as_ref()).await
                            })
                        })))?;
                        Ok(target)
                    }.await;
                    owned.end_operation_statement(result.is_ok())?;
                    if result.is_ok() {
                        caches.invalidate();
                    }
                    return result;
                }
                let txn = owned.alone()?;
                let data = {
                    let systemstore = txn.systemstore()?;
                    let key = storage::keys::systemstore::CollectionKey::new(version_id);
                    systemstore
                        .get(&key.bytes())
                        .await
                        .map_err(Error::from)?
                };
                let Some(data) = data else {
                    db.check_node_access_in_txn(
                        &request,
                        txn.acpstore()?,
                        acp::nac::NodePermission::CollectionPatch,
                    )
                    .await?;
                    return Err(Error::CollectionVersionNotFound(version_id.to_string()));
                };
                let mut target: schema::CollectionVersion =
                    serde_json::from_slice(&data).map_err(|error| {
                        Error::collection_schema_json(
                            format!("failed to deserialize schema version '{}'", version_id),
                            error,
                        )
                    })?;
                let target_cid = (!target.is_placeholder && !target.collection_id.is_empty())
                    .then_some(target.collection_id.as_str());
                db.check_collection_or_node_access_in_txn(
                    &request,
                    txn.acpstore()?,
                    target_cid,
                    acp::nac::NodePermission::CollectionPatch,
                )
                .await?;
                // The deletes below stage systemstore, blockstore and
                // acpstore writes; a failure part way rolls back to here so
                // none of them stay in the caller's transaction.
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let systemstore = txn.systemstore()?;
                let key = storage::keys::systemstore::CollectionKey::new(version_id);
                crate::collection::populate_collection_root_id(&systemstore, &mut target).await?;
                crate::chunk::ensure_admin_changeable(&target)?;
                let was_active = target.is_active;

                // The exact CollectionKey read above is a commit dependency. Document
                // writes read that same key, so a concurrent schema change conflicts.

                if was_active && !is_active && target.is_materialized {
                    let datastore = txn.datastore()?;
                    let prefix = if target.query.is_some() {
                        storage::keys::datastore::ViewCacheKey::collection_prefix(target.root_id)
                    } else {
                        format!("/d/{}/", target.collection_id).into_bytes()
                    };
                    let mut docs = datastore
                        .iterator(IterOptions::new().with_prefix(prefix))
                        .await
                        .map_err(Error::from)?;
                    let has_data = docs.next().await.map_err(Error::Storage)?.is_some();
                    docs.close().await.map_err(Error::Storage)?;
                    if has_data {
                        return Err(Error::InvalidPatch(
                            "cannot delete a collection that has documents, first delete the documents and then delete the version"
                                .to_string(),
                        ));
                    }
                }

                target.is_active = is_active;
                systemstore
                    .set(
                        &key.bytes(),
                        &serde_json::to_vec(&target).map_err(|error| {
                            Error::collection_schema_json(
                                format!("failed to serialize schema version '{}'", version_id),
                                error,
                            )
                        })?,
                    )
                    .await
                    .map_err(Error::from)?;

                let name_key = storage::keys::systemstore::CollectionNameKey::new(&target.name);
                if was_active {
                    systemstore.delete(&name_key.bytes()).await?;
                    txn.uncache_collection(&target.name);
                }
                drop(systemstore);

                if was_active {
                    let name = target.name.clone();
                    txn.on_commit(OnCommit::Ordered(Box::new(move || {
                        db.collections.rcu(|old| {
                            let mut cache = old.clone();
                            cache.remove(&name);
                            cache
                        });
                    })))?;
                    caches.invalidate();
                }

                // Kept on success so the deactivation persists, as the delete
                // path keeps the batch it stages; a failure part way has
                // already rolled back when its `?` returned.
                finish_statement(owned, Ok(target))
            })
        })
        .await
    }

    /// [`Self::delete_collections_in_txn_as`] in [`RequestContext::ambient`].
    pub async fn delete_collections_in_txn(
        &self,
        txn_id: &str,
        targets: Vec<String>,
        active_only: bool,
    ) -> Result<()> {
        self.delete_collections_in_txn_as(&RequestContext::ambient(), txn_id, targets, active_only)
            .await
    }

    pub async fn delete_collections_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        targets: Vec<String>,
        active_only: bool,
    ) -> Result<()> {
        if targets.is_empty() {
            let db = self.db.clone();
            let request = context.clone();
            return self
                .in_txn(context, txn_id, move |owned| {
                    Box::pin(async move {
                        let txn = owned.alone()?;
                        db.check_node_access_in_txn(
                            &request,
                            txn.acpstore()?,
                            acp::nac::NodePermission::CollectionPatch,
                        )
                        .await?;
                        Err(Error::InvalidPatch(
                            "collection name required: pass at least one name to delete".into(),
                        ))
                    })
                })
                .await;
        }
        let db = self.db.clone();
        let request = context.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                // The check and the deletes below both read and stage the
                // caller's transaction; a failure, or a refusal, rolls back
                // to here so none of it stays. The savepoint is taken before
                // any store view exists, because a retained view keeps the
                // engine's transaction borrowed.
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let systemstore = txn.systemstore()?;
                // This scan decides which collections lose their last version,
                // so it is validated: a version a concurrent P2P definition
                // merge commits into the prefix after this read makes the
                // delete conflict instead of clearing the relations of a
                // collection whose new version survives. Any write under the
                // prefix can abort the delete, which its caller may retry.
                let mut iter = systemstore
                    .iterator(
                        IterOptions::new()
                            .with_validation(true)
                            .with_prefix(storage::keys::systemstore::CollectionKey::collection_prefix()),
                    )
                    .await
                    .map_err(Error::from)?;
                let pairs = iter.collect_all().await.map_err(Error::Storage)?;
                // Released before the statement savepoint is released at the
                // end of this closure, which needs the engine's transaction
                // back to itself.
                iter.close().await.map_err(Error::Storage)?;
                drop(iter);

                let mut versions = Vec::new();
                for pair in pairs {
                    let mut version: schema::CollectionVersion = serde_json::from_slice(&pair.value)
                        .map_err(|error| {
                            Error::collection_schema_json("failed to deserialize collection", error)
                        })?;
                    crate::collection::populate_collection_root_id(&systemstore, &mut version).await?;
                    versions.push(version);
                }

                let mut deleting = rapidhash::RapidHashSet::new();
                let mut checked_collections = rapidhash::RapidHashSet::new();
                let mut missing_target: Option<String> = None;
                for target in &targets {
                    let selected: Option<Vec<&schema::CollectionVersion>> = if let Some(version) =
                        versions.iter().find(|version| version.version_id == *target)
                    {
                        Some(vec![version])
                    } else {
                        versions
                            .iter()
                            .find(|version| version.name == *target && version.is_active)
                            .map(|active| {
                                if active_only {
                                    vec![active]
                                } else {
                                    versions
                                        .iter()
                                        .filter(|version| {
                                            version.collection_id == active.collection_id
                                        })
                                        .collect()
                                }
                            })
                    };
                    let target_cid = selected
                        .as_ref()
                        .and_then(|s| s.first())
                        .filter(|v| !v.is_placeholder && !v.collection_id.is_empty())
                        .map(|v| v.collection_id.clone());
                    if checked_collections.insert(target_cid.clone()) {
                        db.check_collection_or_node_access_in_txn(
                            &request,
                            txn.acpstore()?,
                            target_cid.as_deref(),
                            acp::nac::NodePermission::CollectionPatch,
                        )
                        .await?;
                    }
                    let Some(selected) = selected else {
                        missing_target.get_or_insert_with(|| target.clone());
                        continue;
                    };
                    deleting.extend(
                        selected
                            .into_iter()
                            .map(|version| version.version_id.clone()),
                    );
                }
                if let Some(missing) = missing_target {
                    return Err(Error::CollectionNotFound(missing));
                }

                for version in &versions {
                    if deleting.contains(&version.version_id) {
                        continue;
                    }
                    if version
                        .previous_version
                        .as_ref()
                        .is_some_and(|previous| deleting.contains(&previous.source_collection_id))
                    {
                        return Err(Error::InvalidPatch(
                            "cannot delete a version that is used by a newer version, first delete the new version"
                                .to_string(),
                        ));
                    }
                }

                let removed_collection_ids: rapidhash::RapidHashSet<String> = versions
                    .iter()
                    .filter(|version| deleting.contains(&version.version_id))
                    .filter(|version| {
                        versions.iter().all(|other| {
                            other.collection_id != version.collection_id
                                || deleting.contains(&other.version_id)
                        })
                    })
                    .map(|version| version.collection_id.clone())
                    .collect();
                if versions.iter().any(|version| {
                    !deleting.contains(&version.version_id)
                        && version.fields.iter().any(|field| {
                            field
                                .kind
                                .relation_collection_id()
                                .is_some_and(|id| removed_collection_ids.contains(id))
                        })
                }) {
                    return Err(Error::InvalidPatch(
                        "cannot remove a collection while another field references it".to_string(),
                    ));
                }
                crate::chunk::user_writes::ensure_removed_with_parent(&versions, |version| {
                    deleting.contains(&version.version_id)
                })?;

                // Deletion writes every selected CollectionKey and active name key;
                // document writers read those same keys before staging their writes.

                let datastore = txn.datastore()?;
                for version in versions
                    .iter()
                    .filter(|version| deleting.contains(&version.version_id))
                {
                    if version.is_active && version.is_materialized {
                        let prefix = if version.query.is_some() {
                            storage::keys::datastore::ViewCacheKey::collection_prefix(version.root_id)
                        } else {
                            format!("/d/{}/", version.collection_id).into_bytes()
                        };
                        let mut docs = datastore
                            .iterator(IterOptions::new().with_prefix(prefix))
                            .await
                            .map_err(Error::from)?;
                        let has_data = docs.next().await.map_err(Error::Storage)?.is_some();
                        docs.close().await.map_err(Error::Storage)?;
                        if has_data {
                            return Err(Error::InvalidPatch(
                                "cannot delete a collection that has documents, first delete the documents and then delete the version"
                                    .to_string(),
                            ));
                        }
                    }
                }
                drop(datastore);

                let mut removed_names = rapidhash::RapidHashSet::new();
                for version in versions
                    .iter()
                    .filter(|version| deleting.contains(&version.version_id))
                {
                    systemstore
                        .delete(
                            &storage::keys::systemstore::CollectionKey::new(&version.version_id).bytes(),
                        )
                        .await
                        .map_err(Error::from)?;
                    systemstore
                        .delete(
                            &storage::keys::systemstore::CollectionVersionKey::new(
                                &version.collection_id,
                                &version.version_id,
                            )
                            .bytes(),
                        )
                        .await
                        .map_err(Error::from)?;
                    if version.is_active {
                        systemstore
                            .delete(
                                &storage::keys::systemstore::CollectionNameKey::new(&version.name).bytes(),
                            )
                            .await
                            .map_err(Error::from)?;
                        removed_names.insert(version.name.clone());
                        txn.uncache_collection(&version.name);
                    }
                }
                drop(systemstore);

                if versions
                    .iter()
                    .any(|version| version.is_generated() && deleting.contains(&version.version_id))
                {
                    crate::chunk::embed::gone::ask_on_commit(txn, &db.remote_owed.requests)?;
                }

                let blockstore = txn.blockstore()?;
                for version in versions
                    .iter()
                    .filter(|version| deleting.contains(&version.version_id))
                {
                    if let Ok(cid) = cid::Cid::try_from(version.version_id.as_str()) {
                        blockstore
                            .delete(&cid.to_bytes())
                            .await
                            .map_err(Error::from)?;
                    }
                    for field in &version.fields {
                        if let Ok(cid) = cid::Cid::try_from(field.id.as_str()) {
                            blockstore
                                .delete(&cid.to_bytes())
                                .await
                                .map_err(Error::from)?;
                        }
                    }
                }
                drop(blockstore);

                let deleting_versions: rapidhash::RapidHashSet<&str> =
                    deleting.iter().map(String::as_str).collect();
                let deleting_collection_ids: rapidhash::RapidHashSet<&str> = versions
                    .iter()
                    .filter(|version| deleting.contains(&version.version_id))
                    .map(|version| version.collection_id.as_str())
                    .collect();
                for collection_id in deleting_collection_ids {
                    let current_head = txn
                        .schema_head(collection_id)
                        .map(|(heads, _)| heads.clone())
                        .or_else(|| {
                            db.schema_heads
                                .get(collection_id)
                                .map(|(heads, _)| heads.clone())
                        });
                    let (_, remaining_head) = remaining_schema_head(
                        &versions,
                        collection_id,
                        &deleting_versions,
                        current_head.as_deref(),
                    );
                    if let Some((cid, height)) = remaining_head {
                        txn.stage_schema_head(collection_id, cid, height);
                        let schema_heads = std::sync::Arc::clone(&db.schema_heads);
                        let head_collection_id = collection_id.to_owned();
                        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                            schema_heads.insert(head_collection_id, (vec![cid], height));
                        })))?;
                    } else {
                        txn.clear_schema_head(collection_id);
                        let schema_heads = std::sync::Arc::clone(&db.schema_heads);
                        let head_collection_id = collection_id.to_owned();
                        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                            schema_heads.remove(&head_collection_id);
                        })))?;
                    }
                }

                // Every relation on a collection that loses its last version
                // goes with it, in this transaction, once for the batch.
                if !removed_collection_ids.is_empty() {
                    let ids: Vec<String> = removed_collection_ids.iter().cloned().collect();
                    db.clear_collection_relations_in_txn(txn.acpstore()?, &ids)
                        .await?;
                }

                let db = db.clone();
                txn.on_commit(OnCommit::Ordered(Box::new(move || {
                        db.collections.rcu(|old| {
                            let mut cache = old.clone();
                            for name in &removed_names {
                                cache.remove(name);
                            }
                            cache
                        });
                        for collection_id in &removed_collection_ids {
                            db.forbid_collection_id(collection_id);
                        }
                    })))?;

                finish_statement(owned, Ok(()))
            })
        })
        .await
    }
}
