use super::*;
use crate::access::nac::CollectionTxnAuth;
use crate::collection::epoch::EpochedCollections;
use crate::database::BasicWrite;
use crate::index::vector::engine::diskann::CodeCaches;
use crate::txn::load_collection_definition;
use datastore::BasicTxn;
use rapidhash::HashSetExt;
use std::sync::Arc;
use storage::corekv::OnCommit;

struct DeleteCollection {
    name: String,
    auth: Option<CollectionTxnAuth>,
    collections: Arc<EpochedCollections>,
    codes: Arc<CodeCaches>,
    switches: Arc<views::switch_wait::SwitchWaits>,
    requests: crate::owed::Requests,
}

impl BasicWrite for DeleteCollection {
    async fn run(&mut self, txn: &BasicTxn) -> Result<()> {
        self.delete_collection_with_txn(txn).await
    }
}

impl DeleteCollection {
    async fn authorize(
        &self,
        txn: &BasicTxn,
        collection: Option<&CollectionVersion>,
    ) -> Result<()> {
        if let Some(auth) = &self.auth {
            let id = collection
                .map(|c| c.collection_id.as_str())
                .filter(|id| !id.is_empty());
            auth.check_target_in_txn(txn.acpstore(), id).await?;
        }
        Ok(())
    }

    /// Truncate or purge ordinary documents first. Truncate a materialized
    /// view to remove its cached rows.
    #[instrument(skip_all, fields(collection = %self.name), name = "db.delete_collection")]
    async fn delete_collection_with_txn(&self, txn: &BasicTxn) -> Result<()> {
        // Resolve and authorize the entire removal set before deleting anything,
        // including generated collections (`defra.acp.nac_collection_scope.batches`).
        let systemstore = txn.systemstore();
        let parent = load_collection_definition(&systemstore, &self.name).await?;
        self.authorize(txn, parent.as_ref()).await?;
        let parent = parent.ok_or_else(|| Error::CollectionNotFound(self.name.clone()))?;
        let mut chunks = Vec::with_capacity(parent.chunked_fields.len());
        for field in &parent.chunked_fields {
            let name = field.collection(&self.name);
            if let Some(chunk) = load_collection_definition(&systemstore, &name).await? {
                self.authorize(txn, Some(&chunk)).await?;
                chunks.push((name, chunk));
            }
        }

        // The parent and its generated collections share one outbox per attempt.
        let mut datastore = txn.datastore();
        if crate::document_projection::has_document_projector(&datastore) {
            datastore = datastore.with_projection_staged(acp::StagedCount::new().shared());
        }
        let mut deleted = Vec::with_capacity(1 + chunks.len());
        for (name, schema) in std::iter::once((self.name.clone(), parent)).chain(chunks) {
            self.delete_one_collection(txn, &datastore, &name, &schema)
                .await?;
            deleted.push((name, schema));
        }
        let collections = Arc::clone(&self.collections);
        let codes = Arc::clone(&self.codes);
        let switches = Arc::clone(&self.switches);
        txn.systemstore()
            .on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                collections.rcu(|old| {
                    let mut cache = old.clone();
                    for (_, schema) in &deleted {
                        cache.remove_id(&schema.collection_id);
                    }
                    cache
                });
                for (name, schema) in deleted {
                    codes.evict_collection(schema.resolved_root_id());
                    switches.end_latest(&schema, views::AbandonReason::Deleted);
                    tracing::info!(
                        collection_name = %name,
                        version_id = %schema.version_id,
                        collection_id = %schema.collection_id,
                        "Deleted collection"
                    );
                }
            })))
            .await?;
        Ok(())
    }

    async fn delete_one_collection(
        &self,
        txn: &BasicTxn,
        datastore: &NamespaceView,
        name: &str,
        schema: &CollectionVersion,
    ) -> Result<()> {
        let systemstore = txn.systemstore();
        if let Some(source) = &schema.chunk_of {
            if load_collection_definition(&systemstore, &source.collection)
                .await?
                .is_some()
            {
                crate::chunk::ensure_admin_changeable(schema)?;
            }
        }
        version::ensure_collection_empty(datastore, schema).await?;

        let collection_id = &schema.collection_id;
        systemstore
            .delete(&CollectionKey::new(&schema.version_id).bytes())
            .await?;
        systemstore
            .delete(&CollectionNameKey::new(name).bytes())
            .await?;

        // The last version of the collection goes with every relation on it,
        // in this transaction, so a collection added again under the same ID
        // has none. Deleting only the active version keeps them while another
        // version remains (`defra.acp.nac_collection_scope.delete`).
        //
        // This scan decides whether another version remains, so it is
        // validated: a concurrent patch that adds a version inside the range
        // aborts this delete rather than letting it clear relations the new
        // version still needs.
        let version_index_key =
            CollectionVersionKey::new(collection_id, &schema.version_id).bytes();
        let mut remaining = systemstore
            .iterator(
                IterOptions::new()
                    .with_validation(true)
                    .with_keys_only(true)
                    .with_prefix(CollectionVersionKey::collection_prefix(collection_id)),
            )
            .await
            .map_err(Error::from)?;
        let mut has_other_version = false;
        while let Some(pair) = remaining.next().await.map_err(Error::Storage)? {
            if pair.key != version_index_key {
                has_other_version = true;
                break;
            }
        }
        remaining.close().await.map_err(Error::Storage)?;
        if has_other_version {
            crate::database::action::retire_view_refresh(&systemstore, schema).await?;
        } else {
            version::retire_collection_root(&systemstore, collection_id).await?;
            if schema.is_local {
                super::local_history::clear_local_history(
                    &txn.headstore(),
                    &txn.blockstore(),
                    &systemstore,
                    schema,
                )
                .await?;
            }
            if let Some(auth) = &self.auth {
                auth.clear_relations_in_txn(txn.acpstore(), std::slice::from_ref(collection_id))
                    .await?;
            }
        }

        crate::document_projection::project_document(datastore, name, "").await?;
        systemstore.delete(&version_index_key).await?;
        if !has_other_version {
            crate::sync_query::forget_collection(
                &systemstore,
                schema.resolved_root_id(),
                Some(&self.requests),
            )
            .await?;
        }
        Ok(())
    }
}

pub(super) enum DeleteTargets {
    Names {
        names: Vec<String>,
        active_only: bool,
    },
    Versions(Vec<String>),
}

struct DeleteBatch {
    versions: version::DeleteVersions,
    targets: DeleteTargets,
}

impl BasicWrite for DeleteBatch {
    async fn run(&mut self, txn: &BasicTxn) -> Result<()> {
        let txn = version::DeleteTxn::autocommit(txn);
        let all_versions = version::read_all_collection_versions(&txn.systemstore).await?;
        let resolved;
        let ids = match &self.targets {
            DeleteTargets::Names { names, active_only } => {
                resolved = self
                    .resolve_names(&txn, &all_versions, names, *active_only)
                    .await?;
                &resolved
            }
            DeleteTargets::Versions(ids) => ids,
        };
        self.versions
            .delete_selected_versions(&txn, ids, &all_versions, &[])
            .await?;
        Ok(())
    }
}

impl DeleteBatch {
    /// Resolve registered names again on every attempt. Authorize the whole
    /// batch before reporting a missing name or deleting any version.
    async fn resolve_names(
        &self,
        txn: &version::DeleteTxn<'_>,
        all_versions: &[CollectionVersion],
        names: &[String],
        active_only: bool,
    ) -> Result<Vec<String>> {
        let mut version_ids = Vec::new();
        let mut checked_collections = rapidhash::RapidHashSet::new();
        let mut missing_name = None;
        for name in names {
            let mapped = txn
                .systemstore
                .get(&CollectionNameKey::new(name).bytes())
                .await?;
            // Legacy name keys contain the whole schema instead of its ID.
            let legacy;
            let id = match mapped
                .as_deref()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
            {
                Some(text) if text.starts_with('{') => {
                    legacy = serde_json::from_str::<CollectionVersion>(text).ok();
                    legacy.as_ref().map(|v| v.version_id.as_str())
                }
                other => other,
            };
            let active = id.and_then(|vid| {
                all_versions
                    .iter()
                    .find(|v| v.version_id == vid && !v.is_placeholder)
            });
            let target_id = active.map(|v| v.collection_id.as_str());
            if checked_collections.insert(target_id) {
                self.versions
                    .check_target(txn, target_id.filter(|id| !id.is_empty()))
                    .await?;
            } else if !active_only {
                continue;
            }
            let Some(active) = active else {
                missing_name.get_or_insert(name);
                continue;
            };
            if active_only {
                version_ids.push(active.version_id.clone());
            } else {
                version_ids.extend(
                    all_versions
                        .iter()
                        .filter(|v| v.collection_id == active.collection_id)
                        .map(|v| v.version_id.clone()),
                );
            }
        }
        if let Some(missing) = missing_name {
            return Err(Error::CollectionNotFound(missing.clone()));
        }
        Ok(version_ids)
    }
}

impl crate::database::DB {
    /// [`Self::delete_collection_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn delete_collection(&self, name: &str) -> Result<()> {
        self.delete_collection_as(&defra_core::RequestContext::ambient(), name)
            .await
    }

    /// Delete an empty collection and its generated `@chunk` collections.
    ///
    /// Truncate or purge ordinary documents first. For a materialized view,
    /// truncate the view to clear its cache; purging document IDs does not clear it.
    #[instrument(skip(self), fields(collection = %name), name = "db.delete_collection_auto")]
    pub async fn delete_collection_as(
        &self,
        context: &defra_core::RequestContext,
        name: &str,
    ) -> Result<()> {
        self.transact_basic(DeleteCollection {
            name: name.to_owned(),
            auth: self.collection_txn_auth(context, acp::nac::NodePermission::CollectionPatch),
            collections: Arc::clone(&self.collections),
            codes: Arc::clone(&self.vector_codes),
            switches: Arc::clone(&self.view_switches),
            requests: self.owed.requests.clone(),
        })
        .await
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
    /// delegated to `delete_selected_versions`.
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

        self.delete_batch(context, DeleteTargets::Names { names, active_only })
            .await
    }

    pub(super) async fn delete_batch(
        &self,
        context: &defra_core::RequestContext,
        targets: DeleteTargets,
    ) -> Result<()> {
        self.transact_basic(DeleteBatch {
            versions: self.version_deletion(context),
            targets,
        })
        .await
    }
}
