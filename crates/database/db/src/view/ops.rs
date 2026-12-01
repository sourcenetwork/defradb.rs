//! Materialized view cache operations.
//!
//! This module contains operations for refreshing and managing
//! materialized view caches.

use crate::database::action::ActionExecutionLease;
use crate::error::{Error, Result};
use crate::txn::LentTxn;
use datastore::NamespaceView;
#[cfg(not(target_arch = "wasm32"))]
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use schema::CollectionSelector;
use schema::CollectionVersion;
use std::sync::Arc;
use std::time::Duration;
use storage::corekv::{IterOptions, Key, Store};
use storage::keys::datastore::ViewCacheKey;
#[cfg(not(target_arch = "wasm32"))]
use web_time::Instant;

/// Whether this collection version is a view whose cache can be rebuilt.
///
/// Embedded-only views are excluded, unlike Go: they cannot be queried.
pub fn is_refreshable_view(collection: &CollectionVersion) -> bool {
    collection.query.is_some() && collection.is_materialized && !collection.is_embedded_only
}

/// The views of `collections` a refresh with `options` rebuilds, or why it
/// refuses. `collections` holds every version when `options` needs all of
/// them, the active ones otherwise.
pub(crate) fn refresh_targets<'c>(
    collections: &'c [CollectionVersion],
    options: &CollectionSelector,
) -> Result<Vec<&'c CollectionVersion>> {
    // A direct version lookup that matches nothing is a caller mistake, not
    // an empty refresh. Go propagates that not-found error
    // (`internal/db/collection.go:211`).
    if let (true, Some(version_id)) = (options.resolves_by_version_lookup(), &options.version_id) {
        if !collections.iter().any(|col| &col.version_id == version_id) {
            return Err(Error::Other(format!(
                "no active collection version {version_id}"
            )));
        }
    }
    if let Some(collection_id) = &options.collection_id {
        if !collections
            .iter()
            .any(|col| &col.collection_id == collection_id)
        {
            return Err(Error::Other(format!(
                "no active collection {collection_id}"
            )));
        }
    }

    let views: Vec<_> = collections
        .iter()
        .filter(|col| is_refreshable_view(col))
        .filter(|col| options.selects(col))
        .collect();

    // Go treats get_inactive as an inclusion selector. An active-only
    // result must therefore remain a valid no-op/success. Rust still
    // refuses an actually selected inactive view because build_view_cache
    // resolves its query against active schemas and would rebuild the
    // shared cache from the wrong definition.
    if let Some(view) = views.iter().find(|view| !view.is_active) {
        return Err(Error::Other(format!(
            "refreshing inactive collection version {} is not supported: the view cache is \
             rebuilt from the active schema, so it would not hold the requested version",
            view.version_id
        )));
    }
    Ok(views)
}

/// Scheduled refresh metadata for a downsampled materialized view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledViewRefresh {
    pub name: String,
    pub interval: Duration,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone)]
struct ScheduledViewState {
    interval: Duration,
    next_refresh: Instant,
}

fn legacy_downsample_refresh_interval(raw: &str) -> Option<Duration> {
    let trimmed = raw.trim();
    let secs = trimmed
        .strip_suffix('s')
        .unwrap_or(trimmed)
        .parse::<u64>()
        .ok()?;
    Some(Duration::from_secs(secs))
}

/// Delete all keys matching a prefix from a namespace view.
async fn delete_prefix(store: &NamespaceView, prefix: Vec<u8>) -> Result<()> {
    let opts = IterOptions::new().with_prefix(prefix).with_validation(true);
    let mut iter = store.iterator(opts).await.map_err(Error::Storage)?;
    let mut keys_to_delete = Vec::new();
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        keys_to_delete.push(pair.key.to_vec());
    }
    iter.close().await.map_err(Error::Storage)?;
    for key in keys_to_delete {
        store.delete(&key).await.map_err(Error::Storage)?;
    }
    Ok(())
}

impl<S: Store> crate::database::DB<S> {
    /// Refresh all materialized views matching the options.
    ///
    /// Clears and rebuilds the view cache for each materialized view the
    /// options select. Without options, every materialized view is refreshed.
    pub async fn refresh_views(self: &Arc<Self>, options: CollectionSelector) -> Result<()>
    where
        S: 'static,
    {
        self.refresh_views_as(None, options).await
    }

    pub(crate) async fn refresh_views_as(
        self: &Arc<Self>,
        context: Option<&defra_core::RequestContext>,
        options: CollectionSelector,
    ) -> Result<()>
    where
        S: 'static,
    {
        let actions = self.register_refresh_actions(&options).await?;
        let actions = Arc::new(actions);
        let claimed = Arc::new(
            actions
                .iter()
                .map(|action| action.collection_id().to_owned())
                .collect::<Vec<_>>(),
        );
        let attempt_actions = actions.clone();
        let attempt_claimed = claimed.clone();
        let db = self.clone();
        let context = context.cloned();
        let result = self
            .transact_db_with_txn(move |txn| {
                let db = db.clone();
                let context = context.clone();
                let options = options.clone();
                let actions = attempt_actions.clone();
                let claimed = attempt_claimed.clone();
                Box::pin(async move {
                    if let Some(context) = &context {
                        db.check_node_access_in_txn(
                            context,
                            txn.acpstore()?,
                            acp::nac::NodePermission::ViewRefresh,
                        )
                        .await?;
                    }
                    db.refresh_views_with_txn(txn, &options, &claimed, db.lens_store().clone())
                        .await?;
                    for action in actions.iter() {
                        db.stage_action_completion(&txn.systemstore()?, action)
                            .await?;
                    }
                    Ok(())
                })
            })
            .await;
        let actions = Arc::into_inner(actions).expect("view refresh attempt released its actions");
        for action in actions {
            if let Err(error) = &result {
                if let Err(action_error) = self.fail_action(action, &error.to_string()).await {
                    tracing::error!(
                        error = %action_error,
                        "Failed to record view refresh action error"
                    );
                }
            } else {
                self.publish_completed_action(&action);
            }
        }
        result
    }

    async fn register_refresh_actions(
        &self,
        options: &CollectionSelector,
    ) -> Result<Vec<ActionExecutionLease>> {
        let ids = self
            .get_all_active_collections_internal()?
            .into_iter()
            .filter(|view| is_refreshable_view(view) && options.selects(view))
            .map(|view| view.collection_id)
            .collect::<Vec<_>>();
        self.register_refresh_actions_for(&ids).await
    }

    pub(crate) async fn register_refresh_actions_for(
        &self,
        ids: &[String],
    ) -> Result<Vec<ActionExecutionLease>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }

        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        let mut actions = Vec::new();
        for id in ids {
            actions.push(
                self.stage_action(&systemstore, id, crate::Action::REFRESH_DATASTORE, "")
                    .await?,
            );
        }
        drop(systemstore);
        txn.commit().await?;
        for action in &actions {
            self.publish_started_action(action);
        }
        Ok(actions)
    }

    pub(crate) async fn refresh_views_with_txn(
        &self,
        txn: &LentTxn<S>,
        options: &CollectionSelector,
        claimed: &[String],
        lenses: Arc<dyn lens::TransformStore>,
    ) -> Result<()>
    where
        S: 'static,
    {
        let collections = self.refresh_collections(txn, options).await?;
        for view in refresh_targets(&collections, options)?
            .into_iter()
            .filter(|view| claimed.iter().any(|id| id == &view.collection_id))
        {
            self.replace_view_cache(txn, view, &collections, lenses.clone())
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn refresh_views_with_actions(
        &self,
        txn: &LentTxn<S>,
        options: &CollectionSelector,
        lenses: Arc<dyn lens::TransformStore>,
    ) -> Result<()>
    where
        S: 'static,
    {
        let collections = self.refresh_collections(txn, options).await?;
        for view in refresh_targets(&collections, options)? {
            // The action reports the statement's outcome, independently of
            // whether the caller later commits or discards the rebuilt cache.
            let action = self
                .register_action(&view.collection_id, crate::Action::REFRESH_DATASTORE)
                .await?;
            match self
                .replace_view_cache(txn, view, &collections, lenses.clone())
                .await
            {
                Ok(()) => self.complete_action(action).await?,
                Err(error) => {
                    if let Err(action_error) = self.fail_action(action, &error.to_string()).await {
                        tracing::error!(error = %action_error, "Failed to record view refresh action error");
                    }
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    async fn refresh_collections(
        &self,
        txn: &LentTxn<S>,
        options: &CollectionSelector,
    ) -> Result<Vec<CollectionVersion>> {
        let mut collections = self.get_all_collection_versions_with_txn(txn).await?;
        if !options.needs_all_versions() {
            collections.retain(|collection| collection.is_active);
        }
        Ok(collections)
    }

    async fn replace_view_cache(
        &self,
        txn: &LentTxn<S>,
        view: &CollectionVersion,
        collections: &[CollectionVersion],
        lenses: Arc<dyn lens::TransformStore>,
    ) -> Result<()>
    where
        S: 'static,
    {
        delete_prefix(
            &txn.datastore()?,
            ViewCacheKey::collection_prefix(view.root_id),
        )
        .await?;
        self.build_view_cache(txn, view, collections, lenses).await
    }

    /// Return all active downsampled materialized views with their refresh interval.
    pub fn scheduled_view_refreshes(&self) -> Result<Vec<ScheduledViewRefresh>> {
        let mut scheduled_views: Vec<_> = self
            .get_all_active_collections_internal()?
            .into_iter()
            .filter_map(|col| {
                col.downsample_interval
                    .as_deref()
                    .and_then(legacy_downsample_refresh_interval)
                    .and_then(|interval| {
                        if col.query.is_some() && col.is_materialized && !col.is_embedded_only {
                            Some(ScheduledViewRefresh {
                                name: col.name,
                                interval,
                            })
                        } else {
                            None
                        }
                    })
            })
            .collect();
        scheduled_views.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(scheduled_views)
    }

    /// Starts the background job, on the database's pool, that refreshes
    /// downsampled materialized views when their interval is due. It checks
    /// every 250 ms on its worker's deadline queue until it is aborted or its
    /// worker stops.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_scheduled_view_refresh_task(self: Arc<Self>) -> workers::Background
    where
        S: 'static,
    {
        let pool = self.pool().cloned();
        workers::spawn_background(pool.as_ref(), "db::view_refresh", move || async move {
            let mut schedules: RapidHashMap<String, ScheduledViewState> = RapidHashMap::new();

            loop {
                match workers::sleep(Duration::from_millis(250)) {
                    Ok(tick) => tick.await,
                    Err(error) => {
                        tracing::error!(
                            %error,
                            "the view refresh job stopped: it runs only on a worker"
                        );
                        return;
                    }
                }

                let scheduled_views = match self.scheduled_view_refreshes() {
                    Ok(views) => views,
                    Err(error) => {
                        tracing::warn!(
                            error = %error,
                            "Failed to load scheduled downsample views"
                        );
                        continue;
                    }
                };

                let now = Instant::now();
                let active_names: RapidHashSet<String> = scheduled_views
                    .iter()
                    .map(|view| view.name.clone())
                    .collect();
                let mut due_names = Vec::new();

                for view in scheduled_views {
                    match schedules.entry(view.name.clone()) {
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert(ScheduledViewState {
                                interval: view.interval,
                                next_refresh: now + view.interval,
                            });
                        }
                        std::collections::hash_map::Entry::Occupied(mut entry) => {
                            let state = entry.get_mut();
                            if state.interval != view.interval {
                                state.interval = view.interval;
                                state.next_refresh = now + view.interval;
                            }
                            if state.next_refresh <= now {
                                due_names.push(view.name.clone());
                                state.next_refresh = now + state.interval;
                            }
                        }
                    }
                }

                schedules.retain(|name, _| active_names.contains(name));

                for name in due_names {
                    if let Err(error) = self
                        .refresh_views(CollectionSelector::with_names(vec![name.clone()]))
                        .await
                    {
                        tracing::warn!(
                            view = %name,
                            error = %error,
                            "Failed to refresh scheduled downsample view"
                        );
                    }
                }
            }
        })
    }

    /// Build the view cache for a materialized view.
    ///
    /// This executes the view's underlying query and stores the results in the cache.
    /// We temporarily set is_materialized=false to execute the live query.
    async fn build_view_cache(
        &self,
        txn: &crate::txn::LentTxn<S>,
        collection: &CollectionVersion,
        collections: &[CollectionVersion],
        lenses: Arc<dyn lens::TransformStore>,
    ) -> Result<()>
    where
        S: 'static,
    {
        let query_source = match &collection.query {
            Some(qs) => qs,
            None => return Ok(()),
        };

        // Get all collections and create a modified version of this view
        // with is_materialized=false so the query will execute live
        let modified_collections: Vec<CollectionVersion> = collections
            .iter()
            .filter(|col| col.is_active)
            .cloned()
            .map(|mut col| {
                if col.name == collection.name {
                    col.is_materialized = false;
                }
                col
            })
            .collect();

        // Build the view query string
        let query_str = format!(
            "query {{ {} {{ {} }} }}",
            collection.name,
            super::selection::cache_selection(collection, &query_source.query)?
        );

        // Execute the view query
        let fetcher = crate::read::doc::DbDocFetcher::lent(txn);

        // Build query runner with modified collection (is_materialized=false)
        let query_runner =
            query::QueryRunner::new(fetcher, modified_collections).with_lens_store(lenses);

        let results = query_runner
            .execute_query(&query_str)
            .await
            .map_err(|e| Error::Other(format!("failed to execute view query: {}", e)))?;

        let datastore = txn.datastore()?;
        if let Some(items) = results.get(&collection.name).and_then(|v| v.as_array()) {
            for (idx, item) in items.iter().enumerate() {
                let key = ViewCacheKey::new(collection.root_id, idx as u64);
                let value = serde_json::to_vec(item)
                    .map_err(|e| Error::Other(format!("failed to serialize view item: {}", e)))?;
                datastore
                    .set(&key.bytes(), &value)
                    .await
                    .map_err(Error::Storage)?;
            }
        }
        Ok(())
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
