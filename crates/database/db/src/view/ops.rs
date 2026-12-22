//! Materialized view cache operations.
//!
//! This module contains operations for refreshing and managing
//! materialized view caches.

use crate::database::action::ActionExecutionLease;
use crate::error::{Error, Result};
use crate::txn::DbTxn;
use rapidhash::RapidHashSet;
use schema::CollectionSelector;
use schema::CollectionVersion;
use std::sync::Arc;
use storage::corekv::Key;

pub use views::is_refreshable_view;

pub(crate) fn refresh_targets<'c>(
    collections: &'c [CollectionVersion],
    options: &CollectionSelector,
) -> Result<Vec<&'c CollectionVersion>> {
    Ok(views::refresh_targets(collections, options)?)
}

/// A patch derived from an inactive sibling can leave the displaced
/// definition marked active. The registered name decides who owns the view.
pub(crate) async fn registered_view(
    systemstore: &datastore::NamespaceView,
    view: &CollectionVersion,
) -> Result<bool> {
    use storage::keys::systemstore::CollectionNameKey;

    if !view.is_active || !is_refreshable_view(view) {
        return Ok(false);
    }
    if let Some(binding) = systemstore
        .get(&CollectionNameKey::new(&view.name).bytes())
        .await?
    {
        if binding.as_ref() == view.version_id.as_bytes() {
            return Ok(true);
        }
    }
    // Synced definitions can have a different registered spelling, and
    // legacy name keys can contain an inline definition rather than an ID.
    Ok(
        crate::collection::ops::registered_collection_names(systemstore)
            .await?
            .values()
            .any(|version| version == &view.version_id),
    )
}

/// Refresh rows and actions must still belong to the selected definition on
/// the attempt that commits. A patch can change the version without moving the root.
pub(crate) async fn owns_refresh(
    systemstore: &datastore::NamespaceView,
    root: u32,
    version_id: &str,
    generation: u64,
) -> Result<bool> {
    let Some(view) =
        crate::definition::loader::get_collection_by_version_id(systemstore, version_id).await?
    else {
        return Ok(false);
    };
    Ok(view.root_id == root
        && registered_view(systemstore, &view).await?
        && crate::database::action::refresh_generation(systemstore, &view.collection_id).await?
            == generation)
}

pub(super) async fn registered_version_ids(txn: &DbTxn) -> Result<RapidHashSet<String>> {
    let systemstore = txn.systemstore()?;
    let registered = crate::collection::ops::registered_collection_names(&systemstore).await?;
    Ok(registered.values().cloned().collect())
}

impl crate::database::DB {
    /// Refresh all materialized views matching the options.
    ///
    /// Replaces the view cache of each materialized view the options select
    /// with its source query's current rows, in one transaction. Without options, every materialized view is refreshed.
    pub async fn refresh_views(self: &Arc<Self>, options: CollectionSelector) -> Result<()> {
        self.refresh_views_as(None, options).await
    }

    pub(crate) async fn refresh_views_as(
        self: &Arc<Self>,
        context: Option<&defra_core::RequestContext>,
        options: CollectionSelector,
    ) -> Result<()> {
        let targets = self.select_refresh_targets(context, &options).await?;
        let ids: Vec<String> = targets
            .iter()
            .map(|view| view.collection_id.clone())
            .collect();
        let marks = self.mark_view_switches(&ids);
        self.build_views(
            context.cloned(),
            targets.iter().map(super::builds::BuildAsk::of).collect(),
        )
        .await?;
        self.wait_view_switches(&ids, &marks).await
    }

    /// The views a refresh rebuilds, checked against the caller's
    /// `refresh-view` permission on one snapshot: a refused selection or
    /// permission claims no action (`defra.view.atomic_materialization.actions.refusal`).
    async fn select_refresh_targets(
        &self,
        context: Option<&defra_core::RequestContext>,
        options: &CollectionSelector,
    ) -> Result<Vec<CollectionVersion>> {
        let txn = self.new_txn(true).await?;
        let targets = async {
            if let Some(context) = context {
                self.check_node_access_in_txn(
                    context,
                    txn.acpstore()?,
                    acp::nac::NodePermission::ViewRefresh,
                )
                .await?;
            }
            let collections = self.refresh_collections(&txn, options).await?;
            Ok::<_, Error>(
                refresh_targets(&collections, options)?
                    .into_iter()
                    .cloned()
                    .collect(),
            )
        }
        .await;
        let _ = txn.discard();
        targets
    }

    pub(super) async fn publish_refresh_actions(&self, actions: &[ActionExecutionLease]) {
        for action in actions {
            self.publish_started_action(action);
        }
        if let Some(gate) = &self.options().action_start_gate {
            for action in actions {
                gate.enter(action.collection_id(), action.action()).await;
            }
        }
    }

    pub(crate) async fn refresh_collections(
        &self,
        txn: &crate::txn::DbTxn,
        options: &CollectionSelector,
    ) -> Result<Vec<CollectionVersion>> {
        let mut collections = self.get_all_collection_versions_with_txn(txn).await?;
        if !options.needs_all_versions() {
            collections.retain(|collection| collection.is_active);
        }
        Ok(collections)
    }

    /// Build the view cache for a materialized view.
    ///
    /// This executes the view's underlying query and replaces the cached rows
    /// with its results in `txn`, so a failing query leaves the previous rows.
    async fn build_view_cache(
        &self,
        txn: &crate::txn::LentTxn,
        collection: &CollectionVersion,
        collections: &[CollectionVersion],
        registered: &RapidHashSet<String>,
        lenses: Arc<dyn lens::TransformStore>,
    ) -> Result<()> {
        if collection.query.is_none() {
            return Ok(());
        }
        let fetcher = crate::read::doc::DbDocFetcher::lent(txn);
        let rows =
            views::run_view_query(fetcher, collection, collections, registered, lenses).await?;
        let generation = views::generation::Generation {
            id: self.allocate_view_generation().await?,
            version_id: collection.version_id.clone(),
        };
        let datastore = txn.datastore()?;
        views::replace_cache_rows(
            &txn.headstore()?,
            &datastore,
            collection.root_id,
            &collection.name,
            generation,
            &rows,
        )
        .await?;
        self.sweep_view_generations_on_commit(&datastore).await
    }

    /// Get all active collections as CollectionVersion objects (internal helper).
    pub(crate) fn get_all_active_collections_internal(&self) -> Result<Vec<CollectionVersion>> {
        Ok(self.collections.peek(|cache| {
            cache
                .values()
                .map(|collection| collection.schema())
                .filter(|schema| schema.is_active)
                .cloned()
                .collect()
        }))
    }
}
