//! Materialized view cache operations.
//!
//! This module contains operations for refreshing and managing
//! materialized view caches.

use crate::error::{Error, Result};
#[cfg(not(target_arch = "wasm32"))]
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use schema::CollectionSelector;
use schema::CollectionVersion;
use std::sync::Arc;
use std::time::Duration;
use storage::corekv::transact;
#[cfg(not(target_arch = "wasm32"))]
use web_time::Instant;

use super::cache_replace::ReplaceViewCache;

/// Whether this collection version is a view whose cache can be rebuilt.
///
/// Embedded-only views are excluded, unlike Go: they cannot be queried.
pub fn is_refreshable_view(collection: &CollectionVersion) -> bool {
    collection.query.is_some() && collection.is_materialized && !collection.is_embedded_only
}

/// A patch derived from an inactive sibling can leave the displaced
/// definition marked active. The registered name decides who owns the view.
pub(crate) async fn registered_view(
    systemstore: &datastore::NamespaceView,
    view: &CollectionVersion,
) -> Result<bool> {
    use storage::corekv::Key;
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

impl crate::database::DB {
    /// Refresh all materialized views matching the options.
    ///
    /// Clears and rebuilds the view cache for each materialized view the
    /// options select. Without options, every materialized view is refreshed.
    pub async fn refresh_views(&self, options: CollectionSelector) -> Result<()> {
        let collections = if options.needs_all_versions() {
            self.get_all_collection_versions().await?
        } else {
            self.get_all_active_collections_internal()?
        };

        for view in refresh_targets(&collections, &options)? {
            let action_execution = self.register_view_refresh(view).await?;

            if let Err(error) = self
                .build_view_cache(view, action_execution.view_generation()?)
                .await
            {
                if let Err(action_error) =
                    self.fail_action(action_execution, &error.to_string()).await
                {
                    tracing::error!(
                        error = %action_error,
                        collection_id = %view.collection_id,
                        "Failed to record view refresh action error"
                    );
                }
                return Err(error);
            }

            self.complete_action(action_execution).await?;
        }

        Ok(())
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
    pub fn start_scheduled_view_refresh_task(self: Arc<Self>) -> crate::Background {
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
        .into()
    }

    /// Build the view cache for a materialized view.
    ///
    /// This executes the view's underlying query and stores the results in the cache.
    /// We temporarily set is_materialized=false to execute the live query.
    async fn build_view_cache(
        &self,
        collection: &CollectionVersion,
        generation: u64,
    ) -> Result<()> {
        let query_source = match &collection.query {
            Some(qs) => qs,
            None => return Ok(()),
        };

        // Get all collections and create a modified version of this view
        // with is_materialized=false so the query will execute live
        let collections = self.get_all_active_collections_internal()?;
        let modified_collections: Vec<CollectionVersion> = collections
            .into_iter()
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
        let txn = Arc::new(self.new_txn(true).await?);
        let fetcher = crate::read::doc::DbDocFetcher::lent(&txn);

        // Build query runner with modified collection (is_materialized=false)
        let query_runner = query::QueryRunner::new(fetcher, modified_collections)
            .with_lens_store(self.lens_store().clone());

        let results = query_runner
            .execute_query(&query_str)
            .await
            .map_err(|e| Error::Other(format!("failed to execute view query: {}", e)))?;

        // Drop the query runner to release its reference to the fetcher
        drop(query_runner);

        // Explicitly discard the read transaction before starting write transaction
        // This releases all references to the underlying read transaction
        if let Ok(read_txn) = crate::txn::reclaim(txn) {
            let _ = read_txn.force_discard();
        }

        let rows = results
            .get(&collection.name)
            .and_then(|value| value.as_array())
            .ok_or_else(|| {
                Error::Other(format!(
                    "invalid view query result: expected rows for {}",
                    collection.name
                ))
            })?
            .iter()
            .map(serde_json::to_vec)
            .collect::<serde_json::Result<_>>()
            .map_err(|error| Error::Other(format!("failed to serialize view item: {error}")))?;
        drop(results);

        let attempt = ReplaceViewCache {
            generation,
            collection_id: collection.root_id,
            version_id: collection.version_id.clone(),
            rows,
            crdts: self.crdts().clone(),
        };
        transact::<_, ()>(
            self.store().as_ref(),
            self.options().retry_options(),
            None,
            Box::new(attempt),
        )
        .await
        .map_err(|error| match error.downcast_abort::<Error>() {
            Ok(error) => error,
            Err(error) => Error::Storage(error.into_storage()),
        })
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
