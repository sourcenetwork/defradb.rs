//! CollectionProvider implementations for the database.
//!
//! This module implements the `CollectionProvider` trait from the query crate,
//! enabling on-demand collection resolution from the database at query time.
//!
//! Two providers are available:
//! - `DbCollectionProvider`: reads from the process-wide collection cache
//! - `TxnCollectionProvider`: reads definitions from the transaction snapshot;
//!   writable transactions can also fall back to the process-wide cache

use async_trait::async_trait;
use query::error::{QueryError, Result as QueryResult};
use query::fetcher::{CollectionProvider, SchemaEpoch, ViewStamp};
use schema::{CollectionVersion, PolicyDescription};
use std::sync::Arc;
use storage::corekv::Store;

use crate::collection;
use crate::database::DB;
use crate::txn::{DbTxn, LentTxn};

/// Wrapper around `Arc<DB>` that implements `CollectionProvider`.
///
/// This enables the QueryRunner to resolve collections from the database
/// at query time, ensuring newly added schemas are immediately available.
pub struct DbCollectionProvider<S>
where
    S: Store + 'static,
{
    db: Arc<DB<S>>,
}

impl<S> DbCollectionProvider<S>
where
    S: Store + 'static,
{
    /// Create a new database collection provider.
    pub fn new(db: Arc<DB<S>>) -> Self {
        Self { db }
    }

    /// Create a new provider wrapped in an Arc.
    pub fn new_arc(db: Arc<DB<S>>) -> Arc<Self> {
        Arc::new(Self::new(db))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<S> CollectionProvider for DbCollectionProvider<S>
where
    S: Store + 'static,
{
    async fn get_collection(&self, name: &str) -> QueryResult<Option<Arc<CollectionVersion>>> {
        Ok(self.db.query_schema(name))
    }

    async fn list_collections(&self) -> QueryResult<Vec<String>> {
        self.db
            .list_collections()
            .map_err(|e| QueryError::execution(e.to_string()))
    }

    /// The process-wide collection cache's epoch; every swap of the cache
    /// advances it, and it starts at zero on every process start. It is a
    /// `SchemaEpoch::Process`, so it never matches the persisted version a
    /// `TxnCollectionProvider` reports, which is a `SchemaEpoch::Committed`.
    fn schema_epoch(&self) -> Option<SchemaEpoch> {
        Some(SchemaEpoch::Process(self.db.schema_epoch()))
    }

    async fn get_collection_by_collection_id(
        &self,
        collection_id: &str,
    ) -> QueryResult<Option<Arc<CollectionVersion>>> {
        Ok(self
            .db
            .collections
            .peek(|map| map.by_id(collection_id).map(|c| c.schema_for_queries())))
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> QueryResult<Option<Arc<CollectionVersion>>> {
        match self.db.get_collection_by_version_id_full(version_id).await {
            Ok(Some(coll)) => Ok(Some(coll.schema_for_queries())),
            Ok(None) => Ok(None),
            Err(e) => Err(QueryError::execution(e.to_string())),
        }
    }

    async fn effective_policy_for_version(
        &self,
        version: &CollectionVersion,
    ) -> QueryResult<Option<PolicyDescription>> {
        self.db
            .effective_policy_for_version(version)
            .map_err(|e| QueryError::execution(e.to_string()))
    }
}

/// Transaction-aware collection provider.
///
/// Reads from the transaction's systemstore, including uncommitted definitions.
pub struct TxnCollectionProvider<S>
where
    S: Store + 'static,
{
    db: Arc<DB<S>>,
    /// The transaction lent to it; whoever lent it keeps it.
    shared_txn: std::sync::Weak<DbTxn<S>>,
    /// The committed view this transaction answers from, resolved once per
    /// provider. A read-only transaction's snapshot never moves, so the view
    /// is fixed for its whole life: every statement after the first is one
    /// pointer clone. `None` is settled for a transaction that is not
    /// read-only or pinned a version, which own their view.
    view: regolith::sync::OnceCell<Option<Arc<collection::views::SchemaView>>>,
}

impl<S> TxnCollectionProvider<S>
where
    S: Store + 'static,
{
    /// Create a new transaction-aware collection provider.
    pub fn new(db: Arc<DB<S>>, shared_txn: &LentTxn<S>) -> Self {
        Self {
            db,
            shared_txn: Arc::downgrade(shared_txn),
            view: regolith::sync::OnceCell::new(),
        }
    }

    fn txn(&self) -> QueryResult<LentTxn<S>> {
        self.shared_txn
            .upgrade()
            .ok_or_else(|| QueryError::execution("transaction already consumed"))
    }

    /// The committed view a read-only `txn` answers from, resolved once per
    /// provider. A read-only transaction sees exactly the committed
    /// definitions of its snapshot, and every catalog write advanced the
    /// committed schema version in the transaction that made it, so one
    /// version names its whole view. `None` for a transaction that is not
    /// read-only or pinned a version: those answer their own view.
    async fn committed_view(
        &self,
        txn: &LentTxn<S>,
    ) -> QueryResult<Option<Arc<collection::views::SchemaView>>> {
        if let Some(view) = self.view.get() {
            return Ok(view.clone());
        }
        let view = self.resolve_view(txn).await?;
        // Settlement is idempotent: a read-only snapshot cannot answer two
        // views, so the value another lookup stored is this one.
        self.view.set(view.clone()).ok();
        Ok(view)
    }

    async fn resolve_view(
        &self,
        txn: &LentTxn<S>,
    ) -> QueryResult<Option<Arc<collection::views::SchemaView>>> {
        if !txn.is_readonly().map_err(snapshot_error)? || txn.pinned_version().is_some() {
            return Ok(None);
        }
        let Some(version) = txn.schema_version().await.map_err(snapshot_error)? else {
            return Ok(None);
        };
        self.db
            .schema_views
            .collections(txn, version)
            .await
            .map(Some)
            .map_err(snapshot_error)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<S> CollectionProvider for TxnCollectionProvider<S>
where
    S: Store + 'static,
{
    async fn get_collection(&self, name: &str) -> QueryResult<Option<Arc<CollectionVersion>>> {
        let txn = self.txn()?;
        if txn.is_readonly().map_err(snapshot_error)? {
            // A read-only transaction answers the committed view of the version
            // its snapshot sees, which is one shared cache read once it is
            // warm: no name read, no definition decode and no index status
            // load per collection per statement.
            if let Some(view) = self.committed_view(&txn).await? {
                return Ok(view.get(name));
            }
            let systemstore = txn.systemstore().map_err(snapshot_error)?;
            return Ok(
                collection::loader::query_collection(&txn, &systemstore, name)
                    .await?
                    .map(|collection| collection.schema_for_queries()),
            );
        }
        // A version the request pinned answers for its name, active or not,
        // so validation and planning see the fields the request works with.
        if let Some(pinned) = txn.pinned_collection(name) {
            return Ok(Some(pinned.schema_for_queries()));
        }
        let systemstore = txn.systemstore().map_err(snapshot_error)?;
        let shared = txn.shared_collection(name);
        if let Some(schema) = collection::loader::load_query_schema_from_systemstore(
            &systemstore,
            name,
            shared.as_ref(),
        )
        .await?
        {
            return Ok(Some(schema));
        }

        Ok(self.db.query_schema(name))
    }

    /// The committed schema version a read-only transaction's snapshot sees,
    /// once this provider has resolved its view.
    ///
    /// The value is the persisted `SCHEMA_VERSION_KEY`, a
    /// `SchemaEpoch::Committed`, which never keys the same head slot as the
    /// process-wide epoch `DbCollectionProvider` reports. `request_schema`
    /// reads it before listing, and the runner gives each statement a fresh
    /// provider, so a statement's schema lookup that runs before anything
    /// resolved the view finds no epoch and is served by the build kept for
    /// its collections: the shared view's. A transaction that is not
    /// read-only or has written a catalog key reports no epoch and builds its
    /// own view.
    fn schema_epoch(&self) -> Option<SchemaEpoch> {
        // The version this provider's own snapshot resolved, never the one the
        // cache now holds: an older read-only snapshot must not be served the
        // newer view's build. Until the view is resolved there is nothing to
        // name, and the caller materializes as it did before.
        self.view
            .get()?
            .as_ref()
            .map(|view| SchemaEpoch::Committed(view.version()))
    }

    /// The transaction's own stamp and the committed epoch: the view reads
    /// the transaction's snapshot and writes, its pin, and the committed
    /// collections a writable transaction falls back to.
    fn view_stamp(&self) -> Option<ViewStamp> {
        let txn = self.shared_txn.upgrade()?;
        Some(ViewStamp::new(txn.view_stamp()?, self.db.schema_epoch()))
    }

    async fn list_collections(&self) -> QueryResult<Vec<String>> {
        let txn = self.txn()?;
        if let Some(view) = self.committed_view(&txn).await? {
            return Ok(view.names());
        }
        let mut names: rapidhash::RapidHashSet<String> =
            if txn.is_readonly().map_err(snapshot_error)? {
                Default::default()
            } else {
                self.db
                    .list_collections()
                    .map_err(snapshot_error)?
                    .into_iter()
                    .collect()
            };

        {
            let systemstore = self
                .txn()?
                .systemstore()
                .map_err(|e| QueryError::execution(e.to_string()))?;

            let prefix = storage::keys::systemstore::CollectionNameKey::name_prefix();
            let opts = storage::corekv::IterOptions::new().with_prefix(prefix.clone());
            let mut iter = systemstore
                .iterator(opts)
                .await
                .map_err(|e| QueryError::execution(e.to_string()))?;

            let prefix_str =
                String::from_utf8(prefix).map_err(|e| QueryError::execution(e.to_string()))?;

            while let Some(pair) = iter
                .next()
                .await
                .map_err(|e| QueryError::execution(e.to_string()))?
            {
                if let Ok(key_str) = String::from_utf8(pair.key.to_vec()) {
                    if let Some(name) = key_str.strip_prefix(&prefix_str) {
                        names.insert(name.to_string());
                    }
                }
            }

            iter.close()
                .await
                .map_err(|e| QueryError::execution(e.to_string()))?;
        }

        Ok(names.into_iter().collect())
    }

    async fn get_collection_by_collection_id(
        &self,
        collection_id: &str,
    ) -> QueryResult<Option<Arc<CollectionVersion>>> {
        let txn = self.txn()?;
        if txn.is_readonly().map_err(snapshot_error)? {
            if let Some(view) = self.committed_view(&txn).await? {
                for name in view.names() {
                    if let Some(schema) = view.get(&name) {
                        if schema.collection_id == collection_id {
                            return Ok(Some(schema));
                        }
                    }
                }
                return Ok(None);
            }
        }
        let systemstore = txn.systemstore().map_err(snapshot_error)?;
        let prefix =
            storage::keys::systemstore::CollectionVersionKey::collection_prefix(collection_id);
        let opts = storage::corekv::IterOptions::new().with_prefix(prefix);
        let mut iter = systemstore.iterator(opts).await.map_err(snapshot_error)?;
        let mut fallback: Option<Arc<CollectionVersion>> = None;
        while let Some(pair) = iter.next().await.map_err(snapshot_error)? {
            let key_str = String::from_utf8_lossy(&pair.key);
            let Some(version_id) = key_str.rsplit('/').next() else {
                continue;
            };
            let shared = txn.shared_collection_by_version_id(version_id);
            if let Some(schema) = collection::loader::load_query_schema_by_version_id(
                &systemstore,
                version_id,
                shared.as_ref(),
            )
            .await?
            {
                if schema.is_active {
                    iter.close().await.map_err(snapshot_error)?;
                    return Ok(Some(schema));
                }
                if fallback.is_none() {
                    fallback = Some(schema);
                }
            }
        }
        iter.close().await.map_err(snapshot_error)?;
        if fallback.is_some() {
            return Ok(fallback);
        }
        if !txn.is_readonly().map_err(snapshot_error)? {
            return Ok(self
                .db
                .collections
                .peek(|map| map.by_id(collection_id).map(|c| c.schema_for_queries())));
        }
        Ok(None)
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> QueryResult<Option<Arc<CollectionVersion>>> {
        let txn = self.txn()?;
        // Not from the shared view: it is built from the collection name
        // keys, and a version a migration created has none until it is made
        // active, so a lookup by version id must read the store.
        let systemstore = txn.systemstore().map_err(snapshot_error)?;
        let shared = txn.shared_collection_by_version_id(version_id);
        collection::loader::load_query_schema_by_version_id(
            &systemstore,
            version_id,
            shared.as_ref(),
        )
        .await
    }

    /// The policy that governs `version` at this transaction's snapshot.
    ///
    /// Resolved from the transaction's own systemstore, so the policy a read
    /// decides by is the one its rows are read at: a read whose snapshot
    /// predates a `@policy` binding must not decide by the newer policy.
    /// The process-wide binding map is deliberately not consulted here. It
    /// exists to cover the window between a binding's commit and the
    /// collection cache publishing the new active version, and a transaction
    /// reads the committed definition directly, so that window does not
    /// exist for it; consulting it would only reintroduce the skew.
    async fn effective_policy_for_version(
        &self,
        version: &CollectionVersion,
    ) -> QueryResult<Option<PolicyDescription>> {
        let txn = self.txn()?;
        let systemstore = txn.systemstore().map_err(snapshot_error)?;
        let active_policy =
            crate::get_collections_by_collection_id(&systemstore, &version.collection_id)
                .await
                .map_err(snapshot_error)?
                .into_iter()
                .find(|candidate| candidate.is_active)
                .and_then(|active| active.policy.clone());
        Ok(active_policy.or_else(|| version.policy.clone()))
    }
}

fn snapshot_error(error: impl std::fmt::Display) -> QueryError {
    QueryError::execution(error.to_string())
}

#[cfg(test)]
#[path = "provider_schema_reuse_tests.rs"]
mod schema_reuse_tests;

#[cfg(test)]
#[path = "provider_view_stamp_tests.rs"]
mod view_stamp_tests;

#[cfg(test)]
#[path = "provider_policy_snapshot_tests.rs"]
mod policy_snapshot_tests;
