//! Migration registration methods on DB.

use lens::{LensConfig, TransformId};
use schema::CollectionSource;
use storage::corekv::{Key, OnCommit};
use storage::keys::systemstore::{CollectionKey, CollectionVersionKey};
use tracing::instrument;

use super::committed_lenses::PreparedLens;
use super::helpers::{create_orphan_placeholder, create_placeholder_with_source};
use crate::error::{Error, Result};
use crate::txn::DbTxn;
use crate::DB;

pub(crate) struct SetMigrationInTxnOutcome {
    pub(crate) transform_id: TransformId,
    pub(crate) updated_destination: schema::CollectionVersion,
    pub(crate) config: LensConfig,
}

impl DB {
    /// Set a migration between two schema versions.
    ///
    /// This registers a lens transform that will be applied to documents
    /// when migrating from the source schema version to the destination.
    ///
    /// # Arguments
    ///
    /// * `config` - The lens configuration containing source/destination versions and transform
    ///
    /// # Returns
    ///
    /// The transform ID that was registered.
    #[instrument(skip(self, config), fields(
        source = %config.source_collection_version_id,
        dest = %config.destination_collection_version_id
    ))]
    /// [`Self::set_migration_as`] for `identity`, or for the identity acting in [`defra_core::RequestContext::ambient`] when there is none.
    pub async fn set_migration(
        &self,
        config: LensConfig,
        identity: Option<&identity::Did>,
    ) -> Result<TransformId> {
        self.set_migration_as(&crate::access::nac::ambient_as(identity), config)
            .await
    }

    pub async fn set_migration_as(
        &self,
        context: &defra_core::RequestContext,
        config: LensConfig,
    ) -> Result<TransformId> {
        let check_txn = self.new_txn(true).await?;
        let precheck = self
            .check_migration_access_in_txn(
                context,
                &check_txn,
                &config.source_collection_version_id,
                &config.destination_collection_version_id,
            )
            .await;
        let _ = check_txn.discard();
        precheck?;
        let txn = self.new_txn(false).await?;
        let staged = self.stage_migration_in_txn_as(context, &txn, config).await;
        let transform_id = match staged {
            Ok(transform_id) => transform_id,
            Err(error) => {
                let _ = txn.discard();
                return Err(error);
            }
        };
        txn.commit().await?;
        self.bump_migration_generation();
        self.settle_owed_reindexes_after_commit().await;

        Ok(transform_id)
    }

    /// [`Self::set_migration_as`]'s check and write, both in `txn`, so they
    /// commit together: `set-migration` is decided in the transaction that
    /// writes the migration, and the caller adds its own check to the same
    /// transaction (`crate::backup::car_import`). The caller commits, then
    /// bumps the migration generation and settles what is owed, as
    /// [`Self::set_migration_as`] does.
    pub(crate) async fn stage_migration_in_txn_as(
        &self,
        context: &defra_core::RequestContext,
        txn: &DbTxn,
        config: LensConfig,
    ) -> Result<TransformId> {
        self.check_migration_access_in_txn(
            context,
            txn,
            &config.source_collection_version_id,
            &config.destination_collection_version_id,
        )
        .await?;
        let lens = self.prepare_lens(config).await?;
        let SetMigrationInTxnOutcome {
            transform_id,
            updated_destination: dst_col,
            ..
        } = self
            .stage_migration(txn, self.lens_store().as_ref(), lens)
            .await?;
        let collection_name = dst_col.name.clone();
        let dest_version_id = dst_col.version_id.clone();

        let collection_id = dst_col.collection_id.clone();
        let cached_collection = if collection_name.is_empty() {
            None
        } else {
            Some(
                crate::collection::Collection::load_index_actions(dst_col, &txn.systemstore()?)
                    .await?,
            )
        };
        let collections = std::sync::Arc::clone(&self.collections);
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            collections.rcu(|old| {
                let mut cache = old.clone();
                if let Some(cached_collection) = &cached_collection {
                    let matches_dest = cache
                        .get(collection_name.as_str())
                        .is_some_and(|cached| cached.schema().version_id == dest_version_id);
                    if matches_dest {
                        cache.put_named(
                            collection_name.as_str(),
                            cached_collection.with_current_index_actions(
                                old.by_id(cached_collection.collection_id()),
                                &[],
                            ),
                        );
                    }
                }
                // The destination may be an earlier version than the cached
                // one: a transform anywhere in the history puts a lens in it.
                cache.note_lens(&collection_id);
                cache
            });
        })))?;
        Ok(transform_id)
    }

    /// Set a migration within an existing transaction context.
    ///
    /// This performs the same operations as `set_migration` but uses the provided
    /// transaction instead of creating a new one. The caller is responsible for
    /// committing or rolling back the transaction.
    ///
    /// This is used for transaction-aware migration configuration via the FFI.
    #[instrument(skip(self, txn, config), fields(
        source = %config.source_collection_version_id,
        dest = %config.destination_collection_version_id
    ))]
    /// [`Self::set_migration_in_txn_as`] for `identity`, or for the identity acting in [`defra_core::RequestContext::ambient`] when there is none.
    pub async fn set_migration_in_txn(
        &self,
        txn: &DbTxn,
        config: LensConfig,
        identity: Option<&identity::Did>,
    ) -> Result<TransformId> {
        self.set_migration_in_txn_as(&crate::access::nac::ambient_as(identity), txn, config)
            .await
    }

    pub async fn set_migration_in_txn_as(
        &self,
        context: &defra_core::RequestContext,
        txn: &DbTxn,
        config: LensConfig,
    ) -> Result<TransformId> {
        let outcome = self
            .set_migration_in_txn_with_store(txn, context, self.lens_store().clone(), config)
            .await?;
        // The registry's caller publishes the lens with the collection it
        // caches; one that commits this transaction itself has nothing else
        // to tell the committed collections of it.
        let collections = std::sync::Arc::clone(&self.collections);
        let collection_id = outcome.updated_destination.collection_id.clone();
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            collections.rcu(|old| {
                let mut cache = old.clone();
                // The destination may be an earlier version than the cached
                // one, and a transform anywhere in the history is one a
                // trained index may no longer write nodes without their
                // vector for.
                cache.note_lens(&collection_id);
                cache
            });
        })))?;
        Ok(outcome.transform_id)
    }

    #[instrument(skip(self, txn, context, lens_store, config), fields(
        source = %config.source_collection_version_id,
        dest = %config.destination_collection_version_id
    ))]
    pub(crate) async fn set_migration_in_txn_with_store(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        lens_store: std::sync::Arc<dyn lens::TransformStore>,
        config: LensConfig,
    ) -> Result<SetMigrationInTxnOutcome> {
        self.check_migration_access_in_txn(
            context,
            txn,
            &config.source_collection_version_id,
            &config.destination_collection_version_id,
        )
        .await?;
        let lens = self.prepare_lens(config).await?;
        let outcome = self.stage_migration(txn, lens_store.as_ref(), lens).await?;
        // Collections the transaction cached before the lens are read again
        // from what it wrote.
        crate::definition::patch::forget_cached_collections(txn);
        Ok(outcome)
    }

    /// Check `set-migration` in `txn` against the collection of `source_version_id`
    /// first and then `dest_version_id` (`defra.acp.nac_collection_scope.set_migration`).
    ///
    /// A version unknown locally (or a placeholder) has no collection arm, so
    /// it is decided on the node object: when only one side is known, that
    /// side is checked on its collection and the unknown side needs
    /// `set-migration` node-wide; when neither is known, `set-migration` is
    /// checked on the node object alone.
    async fn check_migration_access_in_txn(
        &self,
        context: &defra_core::RequestContext,
        txn: &DbTxn,
        source_version_id: &str,
        dest_version_id: &str,
    ) -> Result<()> {
        let (src_cid, dst_cid) = {
            let systemstore = txn.systemstore()?;
            let src = known_collection_id_for_version(&systemstore, source_version_id).await?;
            let dst = known_collection_id_for_version(&systemstore, dest_version_id).await?;
            (src, dst)
        };
        match (src_cid.as_deref(), dst_cid.as_deref()) {
            (Some(src), Some(dst)) => {
                self.check_collection_access_in_txn(
                    context,
                    txn.acpstore()?,
                    src,
                    acp::nac::NodePermission::MigrationSet,
                )
                .await?;
                if dst != src {
                    self.check_collection_access_in_txn(
                        context,
                        txn.acpstore()?,
                        dst,
                        acp::nac::NodePermission::MigrationSet,
                    )
                    .await?;
                }
                Ok(())
            }
            // Fail closed: a version no build has produced has no collection
            // behind it, so the known side is still checked and the unknown
            // side needs `set-migration` node-wide. Checking only the known
            // side would let a collection's owner reach a collection it holds
            // nothing on (`defra.acp.nac_collection_scope.set_migration`).
            (Some(cid), None) | (None, Some(cid)) => {
                self.check_collection_access_in_txn(
                    context,
                    txn.acpstore()?,
                    cid,
                    acp::nac::NodePermission::MigrationSet,
                )
                .await?;
                self.check_node_access_in_txn(
                    context,
                    txn.acpstore()?,
                    acp::nac::NodePermission::MigrationSet,
                )
                .await
            }
            (None, None) => {
                self.check_node_access_in_txn(
                    context,
                    txn.acpstore()?,
                    acp::nac::NodePermission::MigrationSet,
                )
                .await
            }
        }
    }

    async fn stage_migration(
        &self,
        txn: &DbTxn,
        lens_store: &dyn lens::TransformStore,
        lens: PreparedLens,
    ) -> Result<SetMigrationInTxnOutcome> {
        let dest_version_id = lens.config.destination_collection_version_id.clone();
        let source_version_id = lens.config.source_collection_version_id.clone();

        let (source_col, mut dst_col) = {
            let systemstore = txn.systemstore()?;

            let src_key = CollectionKey::new(&source_version_id);
            let src_data = systemstore
                .get(&src_key.bytes())
                .await
                .map_err(Error::from)?;
            let mut source_col: schema::CollectionVersion = match src_data {
                Some(data) => serde_json::from_slice(&data).map_err(|e| {
                    Error::collection_schema_json(
                        format!(
                            "failed to deserialize source schema '{}'",
                            source_version_id
                        ),
                        e,
                    )
                })?,
                None => {
                    let mut placeholder = create_orphan_placeholder(&source_version_id, "", "");
                    placeholder.root_id = self
                        .ensure_persisted_collection_short_id(
                            &systemstore,
                            &placeholder.collection_id,
                        )
                        .await?;
                    let data = serde_json::to_vec(&placeholder).map_err(|e| {
                        Error::collection_schema_json(
                            format!(
                                "failed to serialize source placeholder '{}'",
                                source_version_id
                            ),
                            e,
                        )
                    })?;
                    systemstore
                        .set(&src_key.bytes(), &data)
                        .await
                        .map_err(Error::from)?;
                    placeholder
                }
            };

            crate::chunk::ensure_admin_changeable(&source_col)?;
            let dst_key = CollectionKey::new(&dest_version_id);
            let dst_data = systemstore
                .get(&dst_key.bytes())
                .await
                .map_err(Error::from)?;
            let mut dst_col: schema::CollectionVersion = match dst_data {
                Some(data) => serde_json::from_slice(&data).map_err(|e| {
                    Error::collection_schema_json(
                        format!(
                            "failed to deserialize destination schema '{}'",
                            dest_version_id
                        ),
                        e,
                    )
                })?,
                None => {
                    let mut placeholder = create_placeholder_with_source(
                        &dest_version_id,
                        &source_col.name,
                        &source_col.collection_id,
                    );
                    placeholder.root_id = self
                        .ensure_persisted_collection_short_id(
                            &systemstore,
                            &placeholder.collection_id,
                        )
                        .await?;
                    let data = serde_json::to_vec(&placeholder).map_err(|e| {
                        Error::collection_schema_json(
                            format!(
                                "failed to serialize destination placeholder '{}'",
                                dest_version_id
                            ),
                            e,
                        )
                    })?;
                    systemstore
                        .set(&dst_key.bytes(), &data)
                        .await
                        .map_err(Error::from)?;
                    placeholder
                }
            };
            crate::chunk::ensure_admin_changeable(&dst_col)?;

            if !source_col.collection_id.is_empty() {
                source_col.root_id = self
                    .ensure_persisted_collection_short_id(&systemstore, &source_col.collection_id)
                    .await?;
            }
            if !dst_col.collection_id.is_empty() {
                dst_col.root_id = self
                    .ensure_persisted_collection_short_id(&systemstore, &dst_col.collection_id)
                    .await?;
            }

            (source_col, dst_col)
        };

        if let Some(prev) = &dst_col.previous_version {
            if prev.source_collection_id != source_col.version_id {
                return Err(Error::InvalidPatch(format!(
                    "cannot migrate between non-adjacent collection versions. \
                     Destination '{}' already has previous version '{}', but migration source is '{}'",
                    dest_version_id, prev.source_collection_id, source_version_id
                )));
            }
        }

        // A later registration replaces the lens its destination's edge holds,
        // so it is held to the same rule as the patch that made the edge: an
        // empty lens converts nothing, and a rename's or kind change's values
        // would stop moving.
        if lens.config.lenses.is_empty() {
            use schema::definition_validation::{
                existing_field_mutations, ExistingFieldMutationRefusal,
            };
            for mutation in existing_field_mutations(&source_col, &dst_col)
                .iter()
                .filter(|mutation| mutation.requires_lens())
            {
                let field = mutation.field_name().to_string();
                if mutation.changes_kind() {
                    return Err(Error::InvalidPatch(
                        ExistingFieldMutationRefusal::KindLensEmpty { field }.to_string(),
                    ));
                }
                if mutation.renames() {
                    return Err(Error::InvalidPatch(
                        ExistingFieldMutationRefusal::RenameLensEmpty { field }.to_string(),
                    ));
                }
            }
        }

        let transform_id = lens.id.clone();
        lens_store
            .add_with_id(transform_id.clone(), lens.config.clone())
            .await
            .map_err(Error::from)?;

        dst_col.previous_version = Some(CollectionSource {
            source_collection_id: source_col.version_id.clone(),
            transform: Some(transform_id.to_string()),
        });

        tracing::debug!(
            dest_version_id = %dest_version_id,
            source_version_id = %source_version_id,
            is_placeholder = dst_col.is_placeholder,
            transform_id = %transform_id,
            "Storing destination version with transform"
        );

        let dst_key = CollectionKey::new(&dest_version_id);
        let dst_data = serde_json::to_vec(&dst_col).map_err(|e| {
            Error::collection_schema_json(
                format!(
                    "failed to serialize destination schema '{}'",
                    dest_version_id
                ),
                e,
            )
        })?;

        {
            let systemstore = txn.systemstore()?;
            systemstore
                .set(&dst_key.bytes(), &dst_data)
                .await
                .map_err(Error::from)?;

            if !source_col.collection_id.is_empty() {
                let src_version_key =
                    CollectionVersionKey::new(&source_col.collection_id, &source_version_id);
                systemstore
                    .set(&src_version_key.bytes(), b"1")
                    .await
                    .map_err(Error::from)?;
            }
            if !dst_col.collection_id.is_empty() {
                let dst_version_key =
                    CollectionVersionKey::new(&dst_col.collection_id, &dest_version_id);
                systemstore
                    .set(&dst_version_key.bytes(), b"1")
                    .await
                    .map_err(Error::from)?;
            }

            lens.write(&txn.blockstore()?, &systemstore).await?;
            if !dst_col.name.is_empty() {
                super::owe_reindex(
                    &systemstore,
                    &self.collections,
                    &dst_col.collection_id,
                    Some(&dest_version_id),
                )
                .await?;
                let mut rooted = dst_col.clone();
                crate::collection::populate_collection_root_id(&systemstore, &mut rooted).await?;
                crate::sync_query::restart_backfills(
                    &systemstore,
                    &txn.datastore()?,
                    rooted.resolved_root_id(),
                    Some(&self.owed.requests),
                )
                .await?;
            }
        }

        Ok(SetMigrationInTxnOutcome {
            transform_id,
            updated_destination: dst_col,
            config: lens.config,
        })
    }
}

/// The stable collection ID that owns `version_id` locally, or `None` when
/// `version_id` is unknown or only a placeholder.
async fn known_collection_id_for_version(
    systemstore: &datastore::NamespaceView,
    version_id: &str,
) -> Result<Option<String>> {
    if version_id.is_empty() {
        return Ok(None);
    }
    let key = CollectionKey::new(version_id);
    let Some(data) = systemstore.get(&key.bytes()).await.map_err(Error::from)? else {
        return Ok(None);
    };
    let version: schema::CollectionVersion = serde_json::from_slice(&data).map_err(|e| {
        Error::collection_schema_json(
            format!("failed to deserialize schema version '{version_id}'"),
            e,
        )
    })?;
    Ok(
        (!version.is_placeholder && !version.collection_id.is_empty())
            .then_some(version.collection_id),
    )
}
