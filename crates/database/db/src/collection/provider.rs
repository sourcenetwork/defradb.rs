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
use query::fetcher::{CollectionProvider, ViewStamp};
use schema::{CollectionVersion, PolicyDescription};
use std::sync::Arc;
use storage::corekv::{Key, Store};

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

    /// The committed collection set's epoch; every swap of the process-wide
    /// cache advances it. `TxnCollectionProvider` deliberately keeps the
    /// `None` default: a transaction may see uncommitted schema changes that
    /// no committed epoch describes.
    fn schema_epoch(&self) -> Option<u64> {
        Some(self.db.schema_epoch())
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
        }
    }

    fn txn(&self) -> QueryResult<LentTxn<S>> {
        self.shared_txn
            .upgrade()
            .ok_or_else(|| QueryError::execution("transaction already consumed"))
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
            let systemstore = txn.systemstore().map_err(snapshot_error)?;
            return Ok(
                collection::loader::query_collection(&txn, &systemstore, name)
                    .await?
                    .map(|collection| collection.schema_for_queries()),
            );
        }
        // A version the request pinned answers for its name, active or not,
        // so validation and planning see the fields the request works with.
        if let Some(pinned) = self.txn()?.pinned_collection(name) {
            return Ok(Some(pinned.schema_for_queries()));
        }
        {
            let systemstore = self
                .txn()?
                .systemstore()
                .map_err(|e| QueryError::execution(e.to_string()))?;

            let name_key = storage::keys::systemstore::CollectionNameKey::new(name);
            let maybe_version_id = systemstore
                .get(&name_key.bytes())
                .await
                .map_err(|e| QueryError::execution(e.to_string()))?;

            if let Some(data) = maybe_version_id {
                let version_id = match std::str::from_utf8(&data) {
                    Ok(vid) if !vid.starts_with('{') => vid.to_string(),
                    _ => {
                        let mut schema: CollectionVersion = serde_json::from_slice(&data)
                            .map_err(|e| QueryError::execution(e.to_string()))?;
                        collection::populate_collection_root_id(&systemstore, &mut schema)
                            .await
                            .map_err(|e| QueryError::execution(e.to_string()))?;
                        let statuses = collection::IndexStatuses::load_for(&systemstore, &schema)
                            .await
                            .map_err(|e| QueryError::execution(e.to_string()))?;
                        return Ok(Some(
                            collection::Collection::with_index_actions(
                                schema,
                                &statuses,
                                systemstore.crdts().clone(),
                            )
                            .schema_for_queries(),
                        ));
                    }
                };

                let collection_key = storage::keys::systemstore::CollectionKey::new(&version_id);
                if let Some(data) = systemstore
                    .get(&collection_key.bytes())
                    .await
                    .map_err(|e| QueryError::execution(e.to_string()))?
                {
                    let mut schema: CollectionVersion = serde_json::from_slice(&data)
                        .map_err(|e| QueryError::execution(e.to_string()))?;
                    collection::populate_collection_root_id(&systemstore, &mut schema)
                        .await
                        .map_err(|e| QueryError::execution(e.to_string()))?;
                    let statuses = collection::IndexStatuses::load_for(&systemstore, &schema)
                        .await
                        .map_err(|e| QueryError::execution(e.to_string()))?;
                    return Ok(Some(
                        collection::Collection::with_index_actions(
                            schema,
                            &statuses,
                            systemstore.crdts().clone(),
                        )
                        .schema_for_queries(),
                    ));
                }
            }
        }

        Ok(self.db.query_schema(name))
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

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> QueryResult<Option<Arc<CollectionVersion>>> {
        let txn = self.txn()?;
        let systemstore = txn.systemstore().map_err(snapshot_error)?;
        let key = storage::keys::systemstore::CollectionKey::new(version_id);
        let Some(data) = systemstore
            .get(&key.bytes())
            .await
            .map_err(snapshot_error)?
        else {
            return Ok(None);
        };
        let mut version = serde_json::from_slice(&data).map_err(snapshot_error)?;
        collection::populate_collection_root_id(&systemstore, &mut version)
            .await
            .map_err(snapshot_error)?;
        let collection = collection::Collection::load_index_actions(version, &systemstore)
            .await
            .map_err(snapshot_error)?;
        Ok(Some(collection.schema_for_queries()))
    }

    async fn effective_policy_for_version(
        &self,
        version: &CollectionVersion,
    ) -> QueryResult<Option<PolicyDescription>> {
        self.db
            .effective_policy_for_version(version)
            .map_err(snapshot_error)
    }
}

fn snapshot_error(error: impl std::fmt::Display) -> QueryError {
    QueryError::execution(error.to_string())
}

#[cfg(test)]
#[path = "provider_view_stamp_tests.rs"]
mod view_stamp_tests;
