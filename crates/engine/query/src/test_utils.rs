//! Test utilities for the query crate.
//!
//! This module provides mock implementations for testing query execution.

use async_trait::async_trait;
use document::Document;
use kovan::Atom;
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::error::{Result, TransactionError};
use crate::fetcher::{DocFetcher, FetchByIdsResult};
use crate::txn::{SharedTurn, TransactionContext, TransactionHandle, TransactionRegistry, TxnJob};

/// A collection defining `fields` as last-write-wins scalars.
pub fn test_collection(fields: &[&str]) -> schema::CollectionVersion {
    fields
        .iter()
        .enumerate()
        .fold(
            schema::CollectionBuilder::new("Test", "bafytest"),
            |builder, (i, name)| {
                builder.field(schema::FieldDescription::new(
                    i.to_string(),
                    *name,
                    schema::FieldKind::Scalar(schema::ScalarKind::None),
                    schema::CType::LwwRegister,
                ))
            },
        )
        .build()
}

/// An empty document of a collection defining `fields`.
pub fn test_doc(fields: &[&str]) -> Document {
    Document::new(test_collection(fields))
}

/// A document built from `json`, against a collection defining its keys.
pub fn doc_from_json(json: &str) -> Document {
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    let names: Vec<&str> = value
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    Document::from_json_str(json, test_collection(&names)).unwrap()
}

/// Mock fetcher for testing that stores documents in memory.
pub struct MockFetcher {
    docs: HopscotchMap<String, Arc<Atom<Vec<Document>>>, RandomState>,
    /// Old DocIDs and the documents they name, as a migration keeps them.
    aliases: HopscotchMap<String, String, RandomState>,
    /// Commit CIDs and the documents they are of.
    commits: HopscotchMap<String, String, RandomState>,
}

impl MockFetcher {
    /// Create a new empty mock fetcher.
    pub fn new() -> Self {
        Self {
            docs: HopscotchMap::with_hasher(RandomState::default()),
            aliases: HopscotchMap::with_hasher(RandomState::default()),
            commits: HopscotchMap::with_hasher(RandomState::default()),
        }
    }

    /// Keep `old` as an alias of document `doc_id`.
    pub fn keep_alias(&self, old: &str, doc_id: &str) {
        self.aliases.insert(old.to_owned(), doc_id.to_owned());
    }

    /// Keep `cid` as a commit of document `doc_id`. The mock holds no copy of
    /// a document it was not given, so a read at that commit finds its history
    /// pruned.
    pub fn keep_commit(&self, cid: &str, doc_id: &str) {
        self.commits.insert(cid.to_owned(), doc_id.to_owned());
    }

    /// Add a document to a collection.
    pub fn add_doc(&self, collection: &str, doc: Document) {
        self.docs
            .get_or_insert(collection.to_string(), Arc::new(Atom::new(Vec::new())))
            .rcu(|docs| {
                let mut docs = docs.clone();
                docs.push(doc.clone());
                docs
            });
    }

    fn collection_docs(&self, collection: &str) -> Vec<Document> {
        self.docs
            .get(collection)
            .map(|docs| docs.load_clone())
            .unwrap_or_default()
    }
}

impl Default for MockFetcher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for MockFetcher {
    /// A mock has no storage, so a document's short id is its 1-based position
    /// in the collection, mirroring how the real allocator hands them out.
    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
        let all = self
            .get_all_with_deleted(collection_name, show_deleted)
            .await?;
        let picked = doc_short_ids
            .iter()
            .filter_map(|id| all.get(id.checked_sub(1)? as usize).cloned())
            .collect();
        Ok(Box::new(crate::doc_stream::VecStream::new(picked)))
    }
    async fn canonical_doc_ids(&self, doc_ids: &[String]) -> Result<Option<Vec<String>>> {
        if !doc_ids.iter().any(|id| self.aliases.contains_key(id)) {
            return Ok(None);
        }
        Ok(Some(
            doc_ids
                .iter()
                .map(|id| self.aliases.get(id).unwrap_or_else(|| id.clone()))
                .collect(),
        ))
    }

    async fn get_all(&self, collection_name: &str) -> Result<Vec<Document>> {
        Ok(self.collection_docs(collection_name))
    }

    async fn get_documents_at_cid(
        &self,
        collection: &Arc<schema::CollectionVersion>,
        cid: &str,
        _expected_doc_id: Option<&str>,
        _caller_identity: Option<&identity::Did>,
    ) -> Result<Vec<Document>> {
        let Some(doc_id) = self.commits.get(cid) else {
            return Err(crate::error::QueryError::execution(
                "the mock has no such commit",
            ));
        };
        let mut docs = self.collection_docs(&collection.name);
        docs.retain(|doc| doc.id().is_some_and(|id| id.to_string() == doc_id));
        if docs.is_empty() {
            return Err(crate::error::QueryError::HistoryPruned {
                doc_id,
                cid: cid.to_owned(),
            });
        }
        Ok(docs)
    }

    /// In-memory mock: there is no storage to stream from.
    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
        Ok(Box::new(crate::doc_stream::VecStream::new(
            self.get_all_with_deleted(collection_name, show_deleted)
                .await?,
        )))
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> Result<FetchByIdsResult> {
        let all = self.collection_docs(collection_name);

        let mut found = Vec::new();
        let mut missing = Vec::new();

        for id in doc_ids {
            let doc = all.iter().find(|d| {
                d.id()
                    .map(|doc_id| doc_id.to_string() == *id)
                    .unwrap_or(false)
            });
            match doc {
                Some(d) => found.push(d.clone()),
                None => missing.push(id.clone()),
            }
        }

        Ok(FetchByIdsResult::partial(found, missing))
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> Result<Vec<Document>> {
        let all = self.collection_docs(collection_name);

        let matching: Vec<Document> = all
            .into_iter()
            .filter(|doc| {
                doc.get(field_name)
                    .and_then(|v| v.as_str())
                    .map(|v| v == value)
                    .unwrap_or(false)
            })
            .collect();

        Ok(matching)
    }
}

/// Mock transaction context for testing.
pub struct MockTxnContext {
    id: String,
    readonly: bool,
    fetcher: Arc<dyn DocFetcher>,
}

impl MockTxnContext {
    /// Create a new mock transaction context.
    pub fn new(id: String, readonly: bool, fetcher: Arc<dyn DocFetcher>) -> Self {
        Self {
            id,
            readonly,
            fetcher,
        }
    }
}

impl TransactionContext for MockTxnContext {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_readonly(&self) -> bool {
        self.readonly
    }

    fn doc_fetcher(&self) -> Arc<dyn DocFetcher> {
        self.fetcher.clone()
    }
}

/// Mock transaction registry for testing.
pub struct MockTxnRegistry {
    counter: AtomicU64,
    transactions: HopscotchMap<String, Arc<dyn TransactionContext>, RandomState>,
    fetcher: Arc<MockFetcher>,
}

impl MockTxnRegistry {
    /// Create a new mock registry with the given fetcher for transaction-scoped access.
    pub fn new(fetcher: MockFetcher) -> Self {
        Self {
            counter: AtomicU64::new(0),
            transactions: HopscotchMap::with_hasher(RandomState::default()),
            fetcher: Arc::new(fetcher),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl TransactionRegistry for MockTxnRegistry {
    fn abandon(&self, handle: &TransactionHandle) {
        self.transactions.remove(handle.as_str());
    }

    async fn begin(&self, readonly: bool) -> crate::Result<TransactionHandle> {
        let id = self.counter.fetch_add(1, Ordering::SeqCst);
        let txn_id = format!("txn-{}", id);

        let ctx = Arc::new(MockTxnContext::new(
            txn_id.clone(),
            readonly,
            self.fetcher.clone(),
        ));

        self.transactions.insert(txn_id.clone(), ctx);
        Ok(TransactionHandle::new(txn_id))
    }

    /// Runs the job inline on the caller's task: a mock has no owner to
    /// queue on, so it does not order concurrent requests.
    async fn run_erased(
        &self,
        handle: &TransactionHandle,
        _timeout: Option<std::time::Duration>,
        job: TxnJob<crate::txn::TxnOutput>,
    ) -> crate::Result<crate::txn::TxnOutput> {
        let ctx = self.transactions.get(handle.as_str()).ok_or_else(|| {
            TransactionError::not_found(format!("transaction '{}' not found", handle))
        })?;
        Ok(job(&mut SharedTurn(ctx)).await)
    }

    async fn read_erased(
        &self,
        _timeout: Option<std::time::Duration>,
        job: TxnJob<crate::txn::TxnOutput>,
    ) -> crate::Result<crate::txn::TxnOutput> {
        let id = self.counter.fetch_add(1, Ordering::SeqCst);
        let ctx: Arc<dyn TransactionContext> = Arc::new(MockTxnContext::new(
            format!("read-{}", id),
            true,
            self.fetcher.clone(),
        ));
        Ok(job(&mut SharedTurn(ctx)).await)
    }

    async fn commit(&self, handle: &TransactionHandle) -> crate::Result<()> {
        match self.transactions.remove(handle.as_str()) {
            Some(_) => Ok(()),
            None => Err(
                TransactionError::not_found(format!("transaction '{}' not found", handle)).into(),
            ),
        }
    }

    async fn discard(&self, handle: &TransactionHandle) -> crate::Result<()> {
        match self.transactions.remove(handle.as_str()) {
            Some(_) => Ok(()),
            None => Err(
                TransactionError::not_found(format!("transaction '{}' not found", handle)).into(),
            ),
        }
    }
}
