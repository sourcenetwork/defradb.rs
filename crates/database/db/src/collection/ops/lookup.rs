use super::*;
use crate::collection::Cached;

impl crate::database::DB {
    /// List all collection names using the transaction's cache.
    ///
    /// This loads all collections from the store into the transaction cache
    /// if they haven't been loaded yet.
    pub async fn list_collections_with_txn(&self, txn: &mut DbTxn) -> Result<Vec<String>> {
        txn.load_all_collections().await?;
        Ok(txn.cached_collection_names())
    }

    /// List all collection names.
    ///
    /// Uses the process-wide cache. For transaction-scoped access, use `list_collections_with_txn`.
    pub fn list_collections(&self) -> Result<Vec<String>> {
        Ok(self
            .collections
            .peek(|cache| cache.names().cloned().collect()))
    }

    /// Cache `schema` under its name, reporting whether the cache took it.
    ///
    /// Used by the merge handler to make a collection synced over p2p visible
    /// to `list_collections` and `get_collection`. Such a collection can be
    /// inactive: a synced one starts inactive until it is activated.
    ///
    /// [`Cached::NameHeldByAnother`] means an entry naming a different
    /// collection already holds the name and was left alone, so the cache is
    /// unchanged.
    /// A `Collection` whose write/query index sets reflect the persisted
    /// action statuses. Every cache refresh path goes through this, so a
    /// cached entry never silently widens an ERRORED index back into writes
    /// or an in-progress one into queries.
    pub(crate) async fn collection_with_index_actions(
        &self,
        schema: CollectionVersion,
    ) -> Result<Collection> {
        let txn = self.new_txn(true).await?;
        let result = Collection::load_index_actions(schema, &txn.systemstore()?).await;
        let _ = txn.discard();
        result
    }

    /// Offer a previously committed definition to the runtime cache.
    /// Transactional merge paths register this publication on their ordered
    /// commit callback; this helper is retained for explicit cache refreshes.
    pub async fn add_collection_to_cache(&self, schema: CollectionVersion) -> Result<Cached> {
        let name = schema.name.clone();
        let collection = self.collection_with_index_actions(schema.clone()).await?;
        let offered = schema.collection_id.clone();
        let mut cached = Cached::Taken;
        self.collections.rcu(|old| {
            let mut cache = old.clone();
            cached = cache.offer(
                collection.with_current_index_actions(old.by_id(collection.collection_id()), &[]),
            );
            cache
        });
        if cached == Cached::NameHeldByAnother {
            tracing::warn!(
                collection_name = %name,
                held_by_name = "another collection id",
                %offered,
                "Refusing to displace a cached collection with a different collection ID"
            );
        }
        Ok(cached)
    }

    /// Get a collection by name using the transaction's cache.
    ///
    /// This performs lazy loading - the collection is loaded from the store
    /// on first access within the transaction.
    pub async fn get_collection_with_txn(
        &self,
        txn: &mut DbTxn,
        name: &str,
    ) -> Result<Option<Collection>> {
        txn.get_collection(name).await
    }

    /// Get a collection by name.
    ///
    /// Uses the process-wide cache. For transaction-scoped access, use `get_collection_with_txn`.
    pub fn get_collection(&self, name: &str) -> Result<Option<Collection>> {
        Ok(self.collections.peek(|cache| cache.get(name).cloned()))
    }

    /// The query-side schema of a collection: the definition with the
    /// queryable index set substituted.
    ///
    /// Reads under the cache guard and clones only the pointer, so a query
    /// path resolving a collection does not deep-copy the definition — which
    /// [`get_collection`](Self::get_collection) would, since it hands back an
    /// owned [`Collection`].
    pub fn query_schema(&self, name: &str) -> Option<std::sync::Arc<schema::CollectionVersion>> {
        self.collections
            .peek(|cache| cache.get(name).map(|coll| coll.schema_for_queries()))
    }

    /// Check if a collection exists using the transaction's cache.
    ///
    /// This performs lazy loading - the collection is loaded from the store
    /// on first access within the transaction.
    pub async fn has_collection_with_txn(&self, txn: &mut DbTxn, name: &str) -> Result<bool> {
        Ok(txn.get_collection(name).await?.is_some())
    }

    /// Check if a collection exists.
    ///
    /// Uses the process-wide cache. For transaction-scoped access, use `has_collection_with_txn`.
    pub fn has_collection(&self, name: &str) -> Result<bool> {
        Ok(self.collections.peek(|cache| cache.contains_name(name)))
    }

    /// Go's `GetCollectionByName` for the caller `context` names: the
    /// `get-collection` permission on the collection (or on the node when no
    /// collection carries `name`), then its definition.
    pub async fn get_collection_by_name_as(
        &self,
        context: &defra_core::RequestContext,
        name: &str,
    ) -> Result<Option<schema::CollectionVersion>> {
        let found = self.get_collection(name)?;
        self.check_collection_or_node_access_as(
            context,
            found.as_ref().map(|col| col.collection_id()),
            acp::nac::NodePermission::CollectionGet,
        )
        .await?;
        Ok(found.map(|found| found.schema().clone()))
    }

    /// Whether a collection named `name` exists, for the caller `context`
    /// names, which needs `get-collection` on the collection (or on the node
    /// when none carries `name`).
    pub async fn has_collection_as(
        &self,
        context: &defra_core::RequestContext,
        name: &str,
    ) -> Result<bool> {
        let found = self.get_collection(name)?;
        self.check_collection_or_node_access_as(
            context,
            found.as_ref().map(|col| col.collection_id()),
            acp::nac::NodePermission::CollectionGet,
        )
        .await?;
        Ok(found.is_some())
    }

    /// Find the active collection `name` names, reading the store when the
    /// cache does not hold it.
    ///
    /// The cache-first form is [`get_collection`](Self::get_collection); this
    /// one also answers for a collection this process has not touched yet,
    /// which is the case a subscription resolving its root collection at open
    /// hits.
    pub async fn find_collection_by_name_full(&self, name: &str) -> Result<Option<Collection>> {
        if let Some(collection) = self.get_collection(name)? {
            return Ok(Some(collection));
        }
        let (collection, discarded) = self.read_collection_by_name(name).await?;
        // A read-only transaction holds nothing to roll back; a failed
        // discard is traced, and the read it served stands.
        if let Err(error) = discarded {
            tracing::warn!(%error, %name, "discarding the collection lookup's read transaction failed");
        }
        Ok(collection)
    }

    /// Read the active collection `name` names from the store, in a read-only
    /// transaction, and say how discarding that transaction went.
    ///
    /// The system store view shares the transaction, so it is dropped before
    /// the discard; a view still open would leave the transaction in use.
    async fn read_collection_by_name(
        &self,
        name: &str,
    ) -> Result<(Option<Collection>, Result<()>)> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let collection =
            crate::collection::loader::query_collection(&txn, &systemstore, name).await;
        drop(systemstore);
        let discarded = txn.discard();
        Ok((collection.map_err(crate::Error::QueryBoundary)?, discarded))
    }

    /// Find a collection by its collection ID (collection version ID).
    ///
    /// This is useful for P2P sync where we receive blocks with collection_version_id
    /// and need to find the corresponding collection.
    ///
    /// Uses the process-wide cache.
    pub fn find_collection_by_id(&self, collection_id: &str) -> Result<Option<Collection>> {
        Ok(self
            .collections
            .peek(|cache| cache.by_id(collection_id).cloned()))
    }

    /// The policy that governs `version`'s collection at `txn`'s snapshot.
    ///
    /// Resolved from the transaction's own systemstore, not the collection
    /// cache. A binding is durable when its transaction commits and reaches the
    /// cache only when the commit publishes, so a reader that resolves through
    /// the cache between the two would serve the collection's retained
    /// history as public. A snapshot taken after the commit holds the binding
    /// whether or not the cache does yet; one taken before it holds none, and
    /// decides by the policy its rows are read at.
    pub async fn effective_policy_for_version_in_txn(
        &self,
        txn: &crate::txn::DbTxn,
        version: &schema::CollectionVersion,
    ) -> Result<Option<schema::PolicyDescription>> {
        let systemstore = txn.systemstore()?;
        let active_policy =
            crate::get_collections_by_collection_id(&systemstore, &version.collection_id)
                .await?
                .into_iter()
                .find(|candidate| candidate.is_active)
                .and_then(|active| active.policy);
        Ok(active_policy.or_else(|| version.policy.clone()))
    }

    /// The policy that governs `version`'s collection in the collection cache.
    ///
    /// The cache holds a binding only once its commit has published, so a
    /// reader that has a transaction resolves through
    /// [`Self::effective_policy_for_version_in_txn`] instead.
    ///
    /// A bound policy lives on the active version, while retained document
    /// blocks still name the policy-less version that created them. Resolve
    /// by stable collection ID so serving and verification enforce the active
    /// binding. An older policy is kept when the cache holds no newer one, so
    /// a missing active version never turns a protected lineage public.
    pub fn effective_policy_for_version(
        &self,
        version: &schema::CollectionVersion,
    ) -> Result<Option<schema::PolicyDescription>> {
        let active_policy = self
            .find_collection_by_id(&version.collection_id)?
            .and_then(|collection| collection.schema().policy.clone());
        Ok(active_policy.or_else(|| version.policy.clone()))
    }

    /// Find a collection by the root ID its documents' refs carry.
    pub fn find_collection_by_root_id(&self, root_id: u32) -> Option<Collection> {
        self.collections
            .peek(|cache| cache.by_root_id(root_id).cloned())
    }

    /// Whether any cached collection is a `@chunk` collection.
    pub fn has_chunk_collections(&self) -> bool {
        self.collections.peek(|cache| cache.has_chunk_collections())
    }

    pub(crate) fn unforbid_collection_id(&self, collection_id: &str) -> Result<()> {
        self.forbidden_collection_ids.remove(collection_id);
        Ok(())
    }

    pub(crate) fn is_collection_forbidden(&self, collection_id: &str) -> Result<bool> {
        Ok(self.forbidden_collection_ids.contains_key(collection_id))
    }

    /// Get a snapshot of all collections (for use by DbTransactionRegistry).
    ///
    /// Returns an immutable snapshot that provides snapshot isolation for transactions.
    pub fn collections_snapshot(&self) -> Result<CollectionSnapshot> {
        Ok(CollectionSnapshot::new(
            self.collections.load_clone().by_name(),
        ))
    }
}

#[cfg(test)]
mod tests {
    /// A store read for a name the cache does not hold releases its read
    /// transaction: nothing still holds it when it is discarded.
    #[test]
    fn a_store_read_by_name_discards_its_transaction_cleanly() {
        workers::block_on(async {
            let db = crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap();
            let (found, discarded) = db.read_collection_by_name("Missing").await.unwrap();
            assert!(found.is_none());
            discarded.unwrap();
        })
        .unwrap()
    }
}
