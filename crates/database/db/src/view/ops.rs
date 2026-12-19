//! Materialized view cache operations.
//!
//! This module contains operations for refreshing and managing
//! materialized view caches.

use crate::database::action::{ActionExecutionLease, ViewActionOutcome, ViewCleanupCheckpoint};
use crate::error::{Error, Result};
use crate::txn::LentTxn;
use rapidhash::RapidHashSet;
#[cfg(not(target_arch = "wasm32"))]
use rapidhash::{HashMapExt, RapidHashMap};
use schema::CollectionSelector;
use schema::CollectionVersion;
use std::sync::Arc;
use std::time::Duration;
use storage::corekv::Key;
use storage::corekv::OnCommit;
#[cfg(not(target_arch = "wasm32"))]
use web_time::Instant;

use super::cache_replace::replace_cache_rows;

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

async fn registered_version_ids(txn: &LentTxn) -> Result<RapidHashSet<String>> {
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
        let (targets, actions) = self.register_refresh_actions(context, &options).await?;
        let checkpoint = self
            .checkpoint_view_action_attempt(&actions, true, ViewCleanupCheckpoint::None)
            .await;
        let actions = Arc::new(actions);
        let attempt_actions = actions.clone();
        let targets = Arc::new(targets);
        let attempt_targets = targets.clone();
        let db = self.clone();
        let context = context.cloned();
        let result = async move {
            checkpoint?;
            self.transact_db_with_txn(move |txn| {
                let db = db.clone();
                let context = context.clone();
                let actions = attempt_actions.clone();
                let targets = attempt_targets.clone();
                Box::pin(async move {
                    if let Some(context) = &context {
                        db.check_node_access_in_txn(
                            context,
                            txn.acpstore()?,
                            acp::nac::NodePermission::ViewRefresh,
                        )
                        .await?;
                    }
                    db.refresh_views_with_txn(txn, &targets, &actions, db.lens_store().clone())
                        .await?;
                    for action in actions.iter() {
                        db.stage_action_completion(&txn.systemstore()?, action)
                            .await?;
                    }
                    if !actions.is_empty() {
                        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                            for action in actions.iter() {
                                db.publish_completed_action(action);
                            }
                        })))?;
                    }
                    Ok(())
                })
            })
            .await
        }
        .await;
        let actions = Arc::into_inner(actions).expect("view refresh attempt released its actions");
        if actions.is_empty() {
            return result;
        }
        if let Err(error) = &result {
            match self
                .reconcile_view_actions(&actions, &error.to_string())
                .await
            {
                Ok(ViewActionOutcome::Busy) => {}
                Ok(_) => self.finish_view_action_batch(&actions, false).await,
                Err(action_error) => {
                    tracing::error!(error = %action_error, "view refresh action outcome could not be reconciled")
                }
            }
        } else {
            self.finish_view_action_batch(&actions, false).await;
        }
        result
    }

    async fn register_refresh_actions(
        self: &Arc<Self>,
        context: Option<&defra_core::RequestContext>,
        options: &CollectionSelector,
    ) -> Result<(Vec<CollectionVersion>, Vec<ActionExecutionLease>)> {
        let batch = self.allocate_view_action_batch().await?;
        let db = self.clone();
        let context = context.cloned();
        let options = options.clone();
        let (targets, actions) = self
            .transact_db_with_txn(move |txn| {
                let db = db.clone();
                let context = context.clone();
                let options = options.clone();
                Box::pin(async move {
                    if let Some(context) = &context {
                        db.check_node_access_in_txn(
                            context,
                            txn.acpstore()?,
                            acp::nac::NodePermission::ViewRefresh,
                        )
                        .await?;
                    }
                    let collections = db.refresh_collections(txn, &options).await?;
                    let targets: Vec<CollectionVersion> = refresh_targets(&collections, &options)?
                        .into_iter()
                        .cloned()
                        .collect();
                    let systemstore = txn.systemstore()?;
                    let mut actions = Vec::new();
                    for view in &targets {
                        actions.push(db.stage_view_refresh(&systemstore, view).await?);
                    }
                    if !actions.is_empty() {
                        db.stage_view_action_batch(&systemstore, batch, &mut actions)
                            .await?;
                    }
                    Ok::<_, Error>((targets, actions))
                })
            })
            .await?;
        self.publish_refresh_actions(&actions).await;
        Ok((targets, actions))
    }

    pub(crate) async fn register_refresh_actions_for(
        self: &Arc<Self>,
        ids: &[String],
    ) -> Result<Vec<ActionExecutionLease>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }

        let batch = self.allocate_view_action_batch().await?;
        let ids = Arc::new(ids.to_vec());
        let db = self.clone();
        let actions = self
            .transact_db(move |txn| {
                let db = db.clone();
                let ids = ids.clone();
                Box::pin(async move {
                    let systemstore = txn.systemstore()?;
                    let mut actions = Vec::new();
                    for id in ids.iter() {
                        actions.push(
                            db.stage_view_action(
                                &systemstore,
                                id,
                                crate::Action::REFRESH_DATASTORE,
                                "",
                            )
                            .await?,
                        );
                    }
                    db.stage_view_action_batch(&systemstore, batch, &mut actions)
                        .await?;
                    Ok(actions)
                })
            })
            .await?;
        self.publish_refresh_actions(&actions).await;
        Ok(actions)
    }

    async fn publish_refresh_actions(&self, actions: &[ActionExecutionLease]) {
        for action in actions {
            self.publish_started_action(action);
        }
        if let Some(gate) = &self.options().action_start_gate {
            for action in actions {
                gate.enter(action.collection_id(), action.action()).await;
            }
        }
    }

    pub(crate) async fn refresh_views_with_txn(
        &self,
        txn: &LentTxn,
        targets: &[CollectionVersion],
        claimed: &[ActionExecutionLease],
        lenses: Arc<dyn lens::TransformStore>,
    ) -> Result<()> {
        let collections = self.get_all_collection_versions_with_txn(txn).await?;
        let registered = registered_version_ids(txn).await?;
        for view in targets {
            let action = claimed
                .iter()
                .find(|action| action.collection_id() == view.collection_id.as_str())
                .expect("claimed view has its action");
            // Build against the definition selected at registration, then
            // fence publication: a query error from a displaced refresh is
            // reported as itself, while a successful build by a retired one
            // names the selected version.
            self.build_view_cache(txn, view, &collections, &registered, lenses.clone())
                .await?;
            if !action
                .owns_view_refresh(&txn.systemstore()?, view.root_id, &view.version_id)
                .await?
            {
                return Err(Error::CollectionVersionNotFound(view.version_id.clone()));
            }
        }
        Ok(())
    }

    pub(crate) async fn refresh_views_with_actions(
        &self,
        txn: &LentTxn,
        options: &CollectionSelector,
        lenses: Arc<dyn lens::TransformStore>,
    ) -> Result<()> {
        let collections = self.refresh_collections(txn, options).await?;
        let targets = refresh_targets(&collections, options)?;
        let registered = if targets.is_empty() {
            Default::default()
        } else {
            registered_version_ids(txn).await?
        };
        for view in targets {
            // The action reports the statement's outcome, independently of
            // whether the caller later commits or discards the rebuilt cache.
            let committed = {
                let snapshot = self.new_txn(true).await?;
                let stored = snapshot
                    .systemstore()?
                    .get(&storage::keys::systemstore::CollectionKey::new(&view.version_id).bytes())
                    .await?;
                snapshot.discard()?;
                stored.is_some()
            };
            let action = if committed {
                self.register_view_refresh(view).await?
            } else {
                self.register_staged_view_action(
                    &view.collection_id,
                    crate::Action::REFRESH_DATASTORE,
                )
                .await?
            };
            let result = match self
                .build_view_cache(txn, view, &collections, &registered, lenses.clone())
                .await
            {
                Ok(()) => {
                    if action
                        .owns_view_refresh(&txn.systemstore()?, view.root_id, &view.version_id)
                        .await?
                    {
                        Ok(())
                    } else {
                        Err(Error::CollectionVersionNotFound(view.version_id.clone()))
                    }
                }
                Err(error) => Err(error),
            };
            match result {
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
        txn: &LentTxn,
        options: &CollectionSelector,
    ) -> Result<Vec<CollectionVersion>> {
        let mut collections = self.get_all_collection_versions_with_txn(txn).await?;
        if !options.needs_all_versions() {
            collections.retain(|collection| collection.is_active);
        }
        Ok(collections)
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
    /// This executes the view's underlying query and replaces the cached rows
    /// with its results in `txn`, so a failing query leaves the previous rows.
    /// We temporarily set is_materialized=false to execute the live query.
    async fn build_view_cache(
        &self,
        txn: &crate::txn::LentTxn,
        collection: &CollectionVersion,
        collections: &[CollectionVersion],
        registered: &RapidHashSet<String>,
        lenses: Arc<dyn lens::TransformStore>,
    ) -> Result<()> {
        let query_source = match &collection.query {
            Some(qs) => qs,
            None => return Ok(()),
        };

        // A patch derived from an inactive sibling can leave the displaced
        // definition marked active. Only versions bound to a registered name
        // are active for queries; the registered sibling decides the schema.
        let modified_collections: Vec<CollectionVersion> = collections
            .iter()
            .filter(|col| col.is_active && registered.contains(&col.version_id))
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

        let rows: Vec<Vec<u8>> = results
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

        replace_cache_rows(&txn.datastore()?, collection.root_id, &rows)
            .await
            .map_err(Error::Datastore)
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
