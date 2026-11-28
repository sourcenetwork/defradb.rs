//! CollectionProvider implementations for the database.
//!
//! This module implements the `CollectionProvider` trait from the query crate,
//! enabling on-demand collection resolution from the database at query time.
//!
//! Two providers are available:
//! - `DbCollectionProvider`: reads from the process-wide collection cache
//! - `TxnCollectionProvider`: reads from a transaction's systemstore first,
//!   falling back to the process-wide cache for schemas not yet in the transaction

use async_trait::async_trait;
use query::error::{QueryError, Result as QueryResult};
use query::fetcher::CollectionProvider;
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
pub struct DbCollectionProvider<S: Store + 'static> {
    db: Arc<DB<S>>,
}

impl<S: Store + 'static> DbCollectionProvider<S> {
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
impl<S: Store + 'static> CollectionProvider for DbCollectionProvider<S> {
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
/// Reads from the transaction's systemstore first (which includes uncommitted
/// writes like newly added schemas), then falls back to the process-wide cache.
pub struct TxnCollectionProvider<S: Store + 'static> {
    db: Arc<DB<S>>,
    /// The transaction lent to it; whoever lent it keeps it.
    shared_txn: std::sync::Weak<DbTxn<S>>,
}

impl<S: Store + 'static> TxnCollectionProvider<S> {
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
impl<S: Store + 'static> CollectionProvider for TxnCollectionProvider<S> {
    async fn get_collection(&self, name: &str) -> QueryResult<Option<Arc<CollectionVersion>>> {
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

    async fn list_collections(&self) -> QueryResult<Vec<String>> {
        let mut names: rapidhash::RapidHashSet<String> = self
            .db
            .list_collections()
            .map_err(|e| QueryError::execution(e.to_string()))?
            .into_iter()
            .collect();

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
        // Committed history (active + inactive) is sufficient for the ACP-gated
        // `_commits` path; the DB full lookup scans all stored versions.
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
