//! Collection listing, activation and deletion inside a transaction.

use super::*;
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
                                db.settle_owed_reindexes_with_commit(commit.as_ref()).await;
                                let owed = db.clone();
                                db.beside_commit(commit, "db::view_build_start", async move {
                                    owed.build_owed_views().await;
                                })
                                .await;
                            })
                        })))?;
                        Ok(target)
                    }
                    .await;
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
                    systemstore.get(&key.bytes()).await.map_err(Error::from)?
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

                let registered_name = if was_active {
                    Some(
                        crate::collection::ops::registered_name_for_collection(
                            &systemstore,
                            &target.collection_id,
                        )
                        .await?
                        .unwrap_or_else(|| target.name.clone()),
                    )
                } else {
                    None
                };

                if was_active && !is_active {
                    db.ensure_collection_empty(txn, &target).await?;
                    crate::database::action::retire_view_refresh(&systemstore, &target).await?;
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

                if let Some(registered_name) = &registered_name {
                    let name_key =
                        storage::keys::systemstore::CollectionNameKey::new(registered_name);
                    systemstore.delete(&name_key.bytes()).await?;
                    txn.forget_collection(registered_name, &target.collection_id);
                }
                drop(systemstore);

                if was_active {
                    let deactivated = target.clone();
                    txn.on_commit(OnCommit::Ordered(Box::new(move || {
                        db.collections.rcu(|old| {
                            let mut cache = old.clone();
                            cache.remove_id(&deactivated.collection_id);
                            cache
                        });
                        db.view_switches
                            .end_latest(&deactivated, ::views::AbandonReason::Deactivated);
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
                    .iterator(IterOptions::new().with_validation(true).with_prefix(
                        storage::keys::systemstore::CollectionKey::collection_prefix(),
                    ))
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
                    let mut version: schema::CollectionVersion =
                        serde_json::from_slice(&pair.value).map_err(|error| {
                            Error::collection_schema_json("failed to deserialize collection", error)
                        })?;
                    crate::collection::populate_collection_root_id(&systemstore, &mut version)
                        .await?;
                    versions.push(version);
                }

                let mut deleting = rapidhash::RapidHashSet::new();
                let mut checked_collections = rapidhash::RapidHashSet::new();
                let mut missing_target: Option<String> = None;
                for target in &targets {
                    let selected: Option<Vec<&schema::CollectionVersion>> = if let Some(version) =
                        versions
                            .iter()
                            .find(|version| version.version_id == *target)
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
                        .filter(|v| !v.collection_id.is_empty())
                        .filter(|v| {
                            !v.is_placeholder
                                || versions.iter().any(|real| {
                                    !real.is_placeholder && real.collection_id == v.collection_id
                                })
                        })
                        .map(|v| v.collection_id.as_str());
                    if checked_collections.insert(target_cid) {
                        db.check_collection_or_node_access_in_txn(
                            &request,
                            txn.acpstore()?,
                            target_cid,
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

                drop(systemstore);
                // Use the same removal set and validated row scans as a patch
                // or autocommit deletion, including generated chunk collections.
                db.delete_selected_versions(
                    txn,
                    &request,
                    deleting.into_iter().collect(),
                    &versions,
                    &[],
                )
                .await?;
                finish_statement(owned, Ok(()))
            })
        })
        .await
    }
}
