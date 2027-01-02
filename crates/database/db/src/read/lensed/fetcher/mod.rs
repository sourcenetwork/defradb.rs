//! Lensed document fetcher that applies schema migrations.
//!
//! This fetcher wraps an inner fetcher and applies lens transforms to documents
//! that are stored with older schema versions.
//!
//! # Migration Flow
//!
//! When a document is fetched:
//! 1. The fetcher loads the document with its stored schema version
//! 2. If the document's version differs from the target collection version
//!    and migrations are registered, the document is transformed
//! 3. Migrated values are cached in the datastore to avoid re-migration
//!
//! # Lazy Migration
//!
//! Documents are migrated on first read, not when schemas are updated.
//! This allows schema updates without rewriting all existing documents.
//! The migrated values and new version are cached in the datastore.

mod candidates;
mod fetch;
pub mod migration;
mod scan;
pub mod stream;

use rapidhash::{RapidHashMap, RapidHashSet};
use std::sync::Arc;

use async_trait::async_trait;
use document::Document;
use lens::{TargetedHistoryLink, TransformStore};
use query::function_fields::FunctionFields;
use query::runner::{BlobSource, DocFetcher, FetchByIdsResult};

use crate::collection::provider::TxnCollectionProvider;
use crate::database::DB;
use crate::txn::held::Held;
use crate::txn::{DbTxn, LentTxn};

use super::generation_cache::GenerationCache;

/// A collection's versions and whether any of them has a migration.
type VersionFacts = (Arc<[schema::CollectionVersion]>, bool);

/// A collection version's targeted history, by version id.
type History = RapidHashMap<String, TargetedHistoryLink>;

/// What a transaction's fetchers derive from its schema: version facts by
/// collection id (cached for read-only transactions only, a writable one
/// always reloads its own schema writes) and targeted histories by
/// `"{collection_id}:{version_id}"`. Every request on the transaction shares
/// them, and each cache has generations of its own, which a schema change in
/// the transaction advances ([`invalidate`](Self::invalidate)).
#[derive(Clone, Default)]
pub(crate) struct FetcherCaches {
    version: Arc<GenerationCache<VersionFacts>>,
    history: Arc<GenerationCache<History>>,
}

impl FetcherCaches {
    /// Drops every value derived so far; one computed before this call is
    /// never cached after it.
    pub(crate) fn invalidate(&self) {
        self.history.invalidate();
        self.version.invalidate();
    }
}

/// Document fetcher that applies lens migrations to documents.
///
/// When documents are fetched from older schema versions, they are
/// transformed to the current (target) schema version using registered
/// lens migrations.
pub struct LensedDocFetcher {
    db: Arc<DB>,
    txn: Held,
    #[allow(dead_code)]
    lens_store: Arc<dyn TransformStore>,
    /// What the fetcher derived from its transaction's schema, shared with
    /// its stream clones and with the transaction's later requests.
    caches: FetcherCaches,
    /// Optional field projection used by mutation rebases whose dependencies
    /// are known. General query fetches leave this unset.
    projection: Option<rapidhash::RapidHashSet<String>>,
    prepared_inputs: Option<query::prepared::PreparedInputMemo>,
    /// The function fields the documents it returns carry: those of the
    /// request it reads for, none for a fetcher no request scoped.
    function_fields: FunctionFields,
}

impl LensedDocFetcher {
    /// Seed the per-version history cache directly.
    pub async fn insert_history(&self, key: String, history: History) {
        let generation = self.caches.history.generation();
        self.caches
            .history
            .publish(generation, &key, &Arc::new(history));
    }

    /// Create a new lensed document fetcher.
    ///
    /// # Arguments
    ///
    /// * `txn` - The database transaction
    /// * `lens_store` - The lens transform store for applying migrations
    #[allow(dead_code)]
    pub fn new(db: Arc<DB>, txn: DbTxn, lens_store: Arc<dyn TransformStore>) -> Self {
        Self::with_held(
            db,
            Held::new(Arc::new(txn)),
            lens_store,
            FetcherCaches::default(),
        )
    }

    /// A fetcher over a transaction lent to it, with what its earlier
    /// requests derived: whoever lent the transaction keeps it.
    pub(crate) fn lent(
        db: Arc<DB>,
        txn: &LentTxn,
        lens_store: Arc<dyn TransformStore>,
        caches: FetcherCaches,
    ) -> Self {
        Self::with_held(db, Held::borrowed(txn), lens_store, caches)
    }

    fn with_held(
        db: Arc<DB>,
        txn: Held,
        lens_store: Arc<dyn TransformStore>,
        caches: FetcherCaches,
    ) -> Self {
        Self {
            db,
            txn,
            lens_store,
            caches,
            projection: None,
            prepared_inputs: None,
            function_fields: FunctionFields::None,
        }
    }

    /// Resolve remote read keys through the request capsule outside retry attempts.
    pub(crate) fn with_prepared_inputs(
        mut self,
        inputs: Option<query::prepared::PreparedInputMemo>,
    ) -> Self {
        self.prepared_inputs = inputs;
        self
    }

    /// Create a fetcher for a mutation whose read dependencies are known.
    pub fn new_projected(
        db: Arc<DB>,
        txn: DbTxn,
        lens_store: Arc<dyn TransformStore>,
        fields: rapidhash::RapidHashSet<String>,
    ) -> Self {
        let mut fetcher = Self::new(db, txn, lens_store);
        fetcher.projection = Some(fields);
        fetcher
    }

    /// Build a lightweight fetcher sharing this one's transaction and caches,
    /// for use by a `DocStream` that outlives a single `&self` call.
    pub(super) fn stream_clone(&self) -> Self {
        Self {
            db: self.db.clone(),
            txn: self.txn.get().map_or_else(Held::none, Held::new),
            lens_store: self.lens_store.clone(),
            caches: self.caches.clone(),
            projection: self.projection.clone(),
            prepared_inputs: self.prepared_inputs.clone(),
            function_fields: self.function_fields.clone(),
        }
    }

    /// Lets go of this handle's hold on the transaction: operations through it
    /// find none from then on.
    pub(super) fn release_txn(&mut self) {
        self.txn = Held::none();
    }

    /// Take the transaction out of the fetcher (for commit/discard). `None`
    /// once it was taken, or while another handle (a stream it opened) still
    /// holds it.
    pub async fn take_txn(&self) -> Option<DbTxn> {
        self.txn.take()
    }

    /// Check if the transaction has been consumed.
    pub async fn is_consumed(&self) -> bool {
        self.txn.is_taken()
    }

    /// The transaction, for an operation or another handle to share.
    pub(crate) fn shared_txn(&self) -> query::error::Result<LentTxn> {
        self.txn
            .get()
            .ok_or_else(|| query::error::QueryError::execution("transaction already consumed"))
    }

    /// Drops what the fetcher derived from its transaction's schema, after a
    /// schema change in the transaction; a value computed before this call is
    /// never cached after it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn invalidate_migration_cache(&self) {
        self.caches.invalidate();
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for LensedDocFetcher {
    fn computing<'a>(&'a self, fields: &FunctionFields) -> Option<Box<dyn DocFetcher + 'a>> {
        let mut scoped = self.stream_clone();
        scoped.function_fields = fields.clone();
        Some(Box::new(scoped))
    }

    async fn compute_function_fields(
        &self,
        collection_name: &str,
        document: Document,
    ) -> query::error::Result<Document> {
        let (collection, _, _) = crate::collection::loader::get_collection_with_lazy_load_query(
            &*self.shared_txn()?,
            collection_name,
        )
        .await?;
        super::functions::apply_function_fields_authorized(
            document,
            collection.schema(),
            &self.lens_store,
            &self.function_fields,
        )
        .await
    }

    async fn blob_bytes(
        &self,
        source: BlobSource,
        offset: u64,
        len: u64,
    ) -> query::error::Result<Vec<u8>> {
        query::fetcher::read_blob_bytes(self.db.piece_store(), source, offset, len).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn change_node_admin_relationship(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
        actor: &identity::Did,
        target: acp::Subject,
        policy_id: &str,
        resource: &str,
        doc_id: &str,
        relation: &str,
        delete: bool,
    ) -> query::Result<bool> {
        let txn = &*self
            .shared_txn()
            .map_err(|error| acp::Error::Storage(error.to_string()))?;
        let view = txn
            .acpstore()
            .map_err(|error| acp::Error::Storage(error.to_string()))?;
        provider
            .change_node_admin_relationship(
                view, actor, target, policy_id, resource, doc_id, relation, delete,
            )
            .await
            .map_err(query::error::QueryError::from)
    }

    async fn check_verified_node_permissions(
        &self,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> query::error::Result<Option<acp::nac::NodeDecision>> {
        let Some(nac) = self.db.nac_manager() else {
            return Ok(Some(acp::nac::NodeDecision::Granted));
        };
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        let bound = nac
            .decide_bound_in_txn(view, identity, permissions, false)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        if bound.is_none() && !nac.is_enabled().await {
            return Ok(Some(acp::nac::NodeDecision::Granted));
        }
        Ok(bound)
    }

    async fn check_node_permissions(
        &self,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> query::error::Result<Option<acp::nac::NodeDecision>> {
        if self.db.nac_manager().is_none() {
            return Ok(None);
        }
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        self.db
            .decide_node_permissions_in_txn(view, Some(identity), permissions)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn check_bound_node_permissions(
        &self,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
        require_active: bool,
    ) -> query::error::Result<Option<acp::nac::NodeDecision>> {
        let Some(nac) = self.db.nac_manager() else {
            return Ok(None);
        };
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        nac.decide_bound_in_txn(view, identity, permissions, require_active)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn check_verified_collection_permissions(
        &self,
        collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> query::error::Result<Option<acp::nac::NodeDecision>> {
        let Some(nac) = self.db.nac_manager() else {
            return Ok(Some(acp::nac::NodeDecision::Granted));
        };
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        let bound = nac
            .decide_collection_bound_in_txn(view, collection_id, identity, permissions, false)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        if bound.is_none() && !nac.is_enabled().await {
            return Ok(Some(acp::nac::NodeDecision::Granted));
        }
        Ok(bound)
    }

    fn nac_enabled(&self) -> bool {
        self.db.nac_manager().is_some()
    }

    async fn check_collection_permissions(
        &self,
        collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
    ) -> query::error::Result<Option<acp::nac::NodeDecision>> {
        if self.db.nac_manager().is_none() {
            return Ok(None);
        }
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        self.db
            .decide_collection_permissions_in_txn(view, collection_id, Some(identity), permissions)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn check_bound_collection_permissions(
        &self,
        collection_id: &str,
        identity: &identity::Did,
        permissions: &[acp::nac::NodePermission],
        require_active: bool,
    ) -> query::error::Result<Option<acp::nac::NodeDecision>> {
        let Some(nac) = self.db.nac_manager() else {
            return Ok(None);
        };
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        nac.decide_collection_bound_in_txn(
            view,
            collection_id,
            identity,
            permissions,
            require_active,
        )
        .await
        .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn change_source_node_permission(
        &self,
        requestor: &identity::Did,
        permission: acp::nac::NodePermission,
        parent_source: Option<&str>,
        subject_kind: &str,
        subject: &str,
        delete: bool,
    ) -> query::error::Result<Option<bool>> {
        let Some(nac) = self.db.nac_manager() else {
            return Ok(None);
        };
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::QueryError::execution(error.to_string()))?;
        nac.change_source_permission_in_txn(
            view,
            requestor,
            &crate::nac::SourcePermissionChange {
                permission,
                parent_source,
                subject_kind,
                subject,
                delete,
            },
        )
        .await
        .map_err(|error| match error {
            crate::Error::Nac(crate::nac::Error::PermissionDenied) => {
                query::QueryError::permission_denied(error.to_string())
            }
            other => query::QueryError::execution(other.to_string()),
        })
    }

    async fn source_node_permission_matches(
        &self,
        permission: acp::nac::NodePermission,
        parent_source: Option<&str>,
        subject_kind: &str,
        subject: &str,
        delete: bool,
    ) -> query::error::Result<Option<bool>> {
        let Some(nac) = self.db.nac_manager() else {
            return Ok(None);
        };
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::QueryError::execution(error.to_string()))?;
        nac.source_permission_matches_in_txn(
            view,
            &crate::nac::SourcePermissionChange {
                permission,
                parent_source,
                subject_kind,
                subject,
                delete,
            },
        )
        .await
        .map_err(|error| query::QueryError::execution(error.to_string()))
    }

    async fn project_host_source_change(
        &self,
        actor: &defra_core::RequestContext,
        inputs: &query::prepared::PreparedInputMemo,
    ) -> query::error::Result<()> {
        let txn = &*self.shared_txn()?;
        let view = txn
            .datastore()
            .map_err(|error| query::QueryError::execution(error.to_string()))?;
        let view = crate::txn::bind_projection(view, actor, Some(inputs));
        crate::document_projection::project_host_source_change(&view)
            .await
            .map_err(|error| match error {
                crate::Error::Storage(storage::corekv::Error::ProjectionAcpInput(request)) => {
                    query::QueryError::NeedsInput(query::prepared::PreparedInputRequest::new(
                        query::prepared::PreparedInputKind::ProjectionAcp,
                        request.into_bytes(),
                    ))
                }
                crate::Error::Storage(
                    source @ storage::corekv::Error::ProjectionPermissionDenied,
                ) => query::QueryError::permission_denied(source.to_string()),
                crate::Error::Storage(source) => query::QueryError::execution(source.to_string()),
                other => query::QueryError::execution(other.to_string()),
            })
    }

    async fn dac_bypass(&self, identity: &identity::Did) -> query::error::Result<bool> {
        // With NAC off every permission reads as held, and Go does not let
        // that bypass DAC.
        let Some(nac) = self.db.nac_manager() else {
            return Ok(false);
        };
        if !nac.is_enabled().await {
            return Ok(false);
        }
        // The node's own identity holds every node permission, but Go's DAC
        // bypass (`canDACBypass`) is granted, never implied by it.
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        nac.decide_in_txn(view, identity, &[acp::nac::NodePermission::DacBypass])
            .await
            .map(acp::nac::NodeDecision::is_granted)
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn transaction_acp(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
    ) -> query::error::Result<Option<Arc<dyn acp::DocumentACP>>> {
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        Ok(provider.bind_transaction(view))
    }

    async fn transaction_outbox(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
    ) -> query::error::Result<Option<acp::TransactionOutbox>> {
        let txn = &*self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        Ok(provider.transaction_outbox(&view, txn.owed_staged()))
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn transaction_collection_provider(
        &self,
    ) -> query::error::Result<Option<Arc<dyn query::CollectionProvider>>> {
        Ok(Some(Arc::new(TxnCollectionProvider::new(
            self.db.clone(),
            &self.shared_txn()?,
        ))))
    }

    async fn transaction_collection(
        &self,
        name: &str,
    ) -> query::error::Result<Option<Arc<schema::CollectionVersion>>> {
        let txn = self.shared_txn()?;
        if let Some(pinned) = txn.pinned_collection(name) {
            return Ok(Some(pinned.schema_for_queries()));
        }
        let systemstore = txn
            .systemstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        let collection =
            crate::collection::loader::load_collection_from_systemstore_query(&systemstore, name)
                .await?;
        Ok(collection.map(|collection| collection.schema_for_queries()))
    }

    async fn transaction_dac_policy(&self, id: &str) -> query::error::Result<Option<acp::Policy>> {
        use acp::ZanzibarStore;
        let txn = self.shared_txn()?;
        let view = txn
            .acpstore()
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        acp::zanzibar::store::TransactionZanzibarStore::new(view)
            .get_policy(id)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn scoped_acp(
        &self,
        provider: Arc<dyn acp::DocumentACP>,
    ) -> query::error::Result<Arc<dyn acp::DocumentACP>> {
        Ok(self
            .transaction_acp(provider.clone())
            .await?
            .unwrap_or(provider))
    }

    async fn get_all(&self, collection_name: &str) -> query::error::Result<Vec<Document>> {
        self.get_all_impl(collection_name, None).await
    }

    async fn get_all_projected(
        &self,
        collection_name: &str,
        fields: &rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<Vec<Document>> {
        self.get_all_impl(collection_name, Some(fields)).await
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> query::error::Result<Vec<(Document, bool)>> {
        self.get_all_with_deleted_impl(collection_name, show_deleted)
            .await
    }

    async fn estimate_document_scan(
        &self,
        collection_name: &str,
        show_deleted: bool,
        cap: u64,
    ) -> query::error::Result<Option<u64>> {
        let (collection, datastore, _) =
            crate::collection::loader::get_collection_with_lazy_load_query(
                &*self.shared_txn()?,
                collection_name,
            )
            .await?;
        collection
            .count_documents_with_datastore(&datastore, show_deleted, cap)
            .await
            .map(Some)
            .map_err(|e| crate::error::storage_query_error(e, "storage error"))
    }

    async fn is_collection_cid(&self, cid: &str) -> query::error::Result<Option<bool>> {
        crate::read::versioned::VersionedFetcher::new(self.shared_txn()?)
            .is_collection_cid(cid)
            .await
            .map(Some)
            .map_err(|e| query::error::QueryError::execution(e.to_string()))
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn query::doc_stream::DocStream>> {
        self.stream_all_with_deleted_impl(collection_name, show_deleted)
            .await
    }

    async fn stream_index_scan(
        &self,
        collection_name: &str,
        params: &query::planner::index_selection::IndexScanParams,
        show_deleted: bool,
    ) -> query::error::Result<Option<Box<dyn query::doc_stream::DocStream>>> {
        self.stream_index_scan_impl(collection_name, params, show_deleted)
            .await
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> query::error::Result<Box<dyn query::doc_stream::DocStream>> {
        self.stream_by_doc_short_ids_impl(collection_name, doc_short_ids, show_deleted)
            .await
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<FetchByIdsResult> {
        self.get_by_ids_impl(collection_name, doc_ids).await
    }

    async fn get_by_ids_projected(
        &self,
        collection_name: &str,
        doc_ids: &[String],
        fields: &rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<Option<FetchByIdsResult>> {
        self.get_by_ids_projected_impl(collection_name, doc_ids, fields)
            .await
    }

    async fn get_candidates_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<Option<Vec<Document>>> {
        self.get_candidates_by_ids_impl(collection_name, doc_ids)
            .await
            .map(Some)
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> query::error::Result<Vec<Document>> {
        self.get_by_field_value_impl(collection_name, field_name, value)
            .await
    }

    async fn get_document_arrivals(
        &self,
        options: &query::fetcher::DocumentArrivalOptions,
        reader: &query::fetcher::DocumentReader<'_>,
    ) -> query::error::Result<query::fetcher::DocumentArrivalPage> {
        crate::event::arrivals::read(Some(&self.db), &*self.shared_txn()?, options, reader)
            .await
            .map_err(crate::event::updates::query_error)
    }

    async fn get_document_updates(
        &self,
        options: &query::fetcher::DocumentUpdateOptions,
        reader: &query::fetcher::DocumentReader<'_>,
    ) -> query::error::Result<query::fetcher::DocumentUpdatePage> {
        crate::event::updates::read(Some(&self.db), &*self.shared_txn()?, options, reader)
            .await
            .map_err(crate::event::updates::query_error)
    }

    async fn get_json_conflicts(
        &self,
        options: &query::fetcher::JsonConflictOptions,
    ) -> query::error::Result<Vec<query::fetcher::JsonConflict>> {
        let txn = &*self.shared_txn()?;
        crate::read::json_conflicts::read(txn, options)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))
    }

    async fn get_commits(
        &self,
        options: &query::fetcher::CommitsQueryOptions,
    ) -> query::error::Result<Vec<document::CommitRow>> {
        use crate::read::commits::{CommitsFetcher, CommitsQueryOptions as DbCommitsOptions};

        let db_options = DbCommitsOptions {
            doc_id: options.doc_id.clone(),
            cid: options.cid.clone(),
            depth: options.depth,
            height_start: options.height_start,
            height_end: options.height_end,
            field_name: options.field_name.clone(),
        };

        let commits_fetcher = CommitsFetcher::new(self.shared_txn()?);
        commits_fetcher
            .fetch_commits(&db_options)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("commits fetch error: {}", e)))
    }

    async fn search_fulltext_scored_within(
        &self,
        collection_name: &str,
        field_name: &str,
        query: &str,
        candidates: Option<&[u64]>,
    ) -> query::error::Result<rapidhash::RapidHashMap<String, f64>> {
        crate::read::fulltext::search(
            &*self.shared_txn()?,
            collection_name,
            field_name,
            query,
            candidates,
        )
        .await
    }

    async fn get_by_index_scan(
        &self,
        collection_name: &str,
        params: &query::planner::index_selection::IndexScanParams,
    ) -> query::error::Result<query::fetcher::IndexScanResult> {
        self.get_by_index_scan_impl(collection_name, params).await
    }

    async fn get_by_index_prefix_with_values(
        &self,
        collection_name: &str,
        index_name: &str,
        prefix_values: &[document::NormalValue],
    ) -> query::error::Result<Option<Vec<query::fetcher::IndexScanEntry>>> {
        let (collection, datastore, systemstore) =
            crate::collection::loader::get_collection_with_lazy_load_query(
                &*self.shared_txn()?,
                collection_name,
            )
            .await?;
        super::index_prefix::read_index_prefix(
            &collection,
            &datastore,
            &systemstore,
            &self.lens_store,
            index_name,
            prefix_values,
        )
        .await
    }

    fn supports_index_queries(&self) -> bool {
        true
    }

    async fn index_prefix_entries(
        &self,
        collection_name: &str,
        index_name: &str,
        prefixes: &[Vec<document::NormalValue>],
    ) -> query::error::Result<Option<Vec<Vec<query::fetcher::IndexEntryValues>>>> {
        self.index_prefix_entries_impl(collection_name, index_name, prefixes)
            .await
    }

    async fn index_candidate_short_ids(
        &self,
        collection_name: &str,
        params: &query::planner::index_selection::IndexScanParams,
    ) -> query::error::Result<Option<Vec<u64>>> {
        self.index_candidate_short_ids_impl(collection_name, params)
            .await
    }

    async fn index_entries_outside(
        &self,
        collection_name: &str,
        index_name: &str,
        known: &RapidHashSet<u64>,
        limit: usize,
    ) -> query::error::Result<Option<Vec<query::fetcher::IndexEntryValues>>> {
        self.index_entries_outside_impl(collection_name, index_name, known, limit)
            .await
    }

    async fn estimate_index_scan(
        &self,
        collection_name: &str,
        params: &query::planner::index_selection::IndexScanParams,
        cap: u64,
    ) -> query::error::Result<Option<u64>> {
        self.estimate_index_scan_inner(collection_name, params, cap)
            .await
    }

    async fn vector_search(
        &self,
        collection_name: &str,
        index_id: u32,
        query_vector: &[f64],
        k: usize,
        effort: Option<usize>,
    ) -> query::error::Result<query::fetcher::VectorCandidates> {
        let (collection, datastore, _) =
            crate::collection::loader::get_collection_with_lazy_load_query(
                &*self.shared_txn()?,
                collection_name,
            )
            .await?;
        let codes = self.shared_txn()?.vector_codes().clone();

        crate::read::vector::search_vector_index(
            &collection,
            &datastore,
            &codes,
            index_id,
            query_vector,
            k,
            effort,
        )
        .await
    }

    fn supports_vector_search(&self) -> bool {
        true
    }

    fn set_scans_validated(&self, validated: bool) {
        if let Some(datastore) = self.shared_txn().ok().and_then(|txn| txn.datastore().ok()) {
            datastore.set_scans_validated(validated);
        }
    }

    fn scans_validated(&self) -> bool {
        self.shared_txn()
            .ok()
            .and_then(|txn| txn.datastore().ok())
            .is_some_and(|datastore| datastore.scans_validated())
    }

    async fn get_document_at_cid(
        &self,
        cid: &str,
        expected_doc_id: Option<&str>,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        caller_identity: Option<&identity::Did>,
    ) -> query::error::Result<Document> {
        use crate::read::versioned::VersionedFetcher;

        let versioned_fetcher = VersionedFetcher::with_kms(
            Some(self.shared_txn()?),
            self.db.kms(),
            caller_identity.cloned(),
        )
        .with_prepared_inputs(self.prepared_inputs.clone());
        let document = versioned_fetcher
            .get_document_at_cid(cid, expected_doc_id, collection.clone())
            .await
            .map_err(|error| match error {
                crate::error::Error::Query(error) => error,
                crate::error::Error::HistoryPruned { doc_id, cid } => {
                    query::error::QueryError::HistoryPruned { doc_id, cid }
                }
                error => query::error::QueryError::execution(error.to_string()),
            })?;
        // A CID read reconstructs a document the caller may not be allowed to
        // read, and no permission check has run yet: the query path admits the
        // caller's documents first and computes their function fields, so a
        // document nobody may read is never transformed.
        Ok(document)
    }

    async fn get_document_at_anchor(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        doc_id: &str,
        anchor: query::fetcher::HistoricalAnchor<'_>,
        reader: Option<&identity::Did>,
    ) -> query::error::Result<query::fetcher::AnchoredDocument> {
        let anchored = crate::read::versioned::VersionedFetcher::with_kms(
            Some(self.shared_txn()?),
            self.db.kms(),
            reader.cloned(),
        )
        .with_prepared_inputs(self.prepared_inputs.clone())
        .get_document_at_anchor(collection, doc_id, anchor)
        .await
        .map_err(crate::event::updates::query_error)?;
        // The document at an anchor is read from history, which stores only
        // stored fields. It is computed here because the caller already admitted
        // the document; a CID read hands its document back as stored and leaves
        // the computation to the query path, after its access check.
        match anchored {
            query::fetcher::AnchoredDocument::At(document) => {
                let document = super::functions::apply_function_fields_authorized(
                    *document,
                    collection,
                    &self.lens_store,
                    &self.function_fields,
                )
                .await?;
                Ok(query::fetcher::AnchoredDocument::At(Box::new(document)))
            }
            other => Ok(other),
        }
    }

    async fn get_documents_at_cid(
        &self,
        collection: &std::sync::Arc<schema::CollectionVersion>,
        cid: &str,
        expected_doc_id: Option<&str>,
        caller_identity: Option<&identity::Did>,
    ) -> query::error::Result<Vec<Document>> {
        use crate::read::versioned::VersionedFetcher;

        let versioned_fetcher = VersionedFetcher::with_kms(
            Some(self.shared_txn()?),
            self.db.kms(),
            caller_identity.cloned(),
        )
        .with_prepared_inputs(self.prepared_inputs.clone());
        let read = versioned_fetcher
            .get_documents_at_cid(
                cid,
                expected_doc_id,
                Some(collection.resolved_root_id()),
                collection.clone(),
            )
            .await
            .map_err(|error| match error {
                crate::error::Error::Query(error) => error,
                crate::error::Error::HistoryPruned { doc_id, cid } => {
                    query::error::QueryError::HistoryPruned { doc_id, cid }
                }
                error => query::error::QueryError::execution(error.to_string()),
            })?;
        // A CID read hands out the reconstructed documents untransformed: the
        // query path admits the caller's documents first and computes their
        // function fields, so a document nobody may read is never transformed.
        Ok(read)
    }

    async fn view_runs_live(&self, collection_id: u32) -> query::error::Result<bool> {
        crate::read::view_cache::runs_live(&*self.shared_txn()?, collection_id).await
    }

    async fn open_view_cache_stream(
        &self,
        collection_id: u32,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::ViewCacheStream>>> {
        let txn = self.shared_txn()?;
        let stream =
            crate::read::view_cache::DbViewCacheStream::open_lent(txn, collection_id).await?;
        Ok(Some(Box::new(stream)))
    }

    async fn open_raw_collection_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::RawDocStream>>> {
        if self.projection.is_some() {
            return Ok(None);
        }
        let txn = self.shared_txn()?;
        let (collection, _, _) =
            crate::collection::loader::get_collection_with_lazy_load_query(&txn, collection_name)
                .await?;
        if !crate::read::sagax_raw::raw_stream_matches(&collection, expected_version_id) {
            return Ok(None);
        }
        let (_, has_migrations) = self.load_versions_and_check_migrations(&collection).await?;
        // The raw stream hands out stored documents: it neither migrates them
        // nor computes their function fields, which this fetcher must do.
        if has_migrations || super::functions::declares_function_field(collection.schema()) {
            return Ok(None);
        }
        crate::read::sagax_raw::open_txn_raw_collection_stream(
            &txn,
            collection_name,
            expected_version_id,
            show_deleted,
            need_doc_id,
            limit_hint,
        )
        .await
    }

    async fn open_raw_index_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        params: &query::planner::index_selection::IndexScanParams,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> query::error::Result<Option<Box<dyn query::fetcher::RawDocStream>>> {
        if self.projection.is_some() {
            return Ok(None);
        }
        let txn = self.shared_txn()?;
        let (collection, _, _) =
            crate::collection::loader::get_collection_with_lazy_load_query(&txn, collection_name)
                .await?;
        if !crate::read::sagax_raw::raw_stream_matches(&collection, expected_version_id) {
            return Ok(None);
        }
        let (_, has_migrations) = self.load_versions_and_check_migrations(&collection).await?;
        // The raw stream hands out stored documents: it neither migrates them
        // nor computes their function fields, which this fetcher must do.
        if has_migrations || super::functions::declares_function_field(collection.schema()) {
            return Ok(None);
        }
        crate::read::sagax_raw::open_txn_raw_index_stream(
            &txn,
            collection_name,
            expected_version_id,
            params,
            crate::read::sagax_raw::RawIndexStreamOpts {
                show_deleted,
                need_doc_id,
                limit_hint,
                lens_store: Some(&self.lens_store),
                check_owed: true,
                dedup_limit: crate::read::sagax_raw::MAX_INDEX_DEDUP_IDS,
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_fetcher_declines_raw_streams() {
        workers::block_on(async {
            let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
            let db = Arc::new(DB::open_from_arc(store).await.unwrap());
            let version = db
                .add_collection(
                    &defra_core::RequestContext::ambient(),
                    r#"type ProjectedProbe { key: String @index n: Int }"#,
                )
                .await
                .unwrap()
                .remove(0);

            let params = query::planner::index_selection::IndexScanParams {
                index_name: "ProjectedProbe_key_ASC".to_owned(),
                scan_type: query::planner::index_selection::IndexScanType::ExactMatch {
                    values: vec![document::NormalValue::String("a".to_owned())],
                },
                limit: None,
                offset: 0,
                value_filter: None,
                cursor_seek: None,
            };

            let unprojected = LensedDocFetcher::new(
                Arc::clone(&db),
                db.new_txn(false).await.unwrap(),
                db.lens_store().clone(),
            );
            let mut col_stream = unprojected
                .open_raw_collection_stream(
                    "ProjectedProbe",
                    &version.version_id,
                    false,
                    false,
                    None,
                )
                .await
                .unwrap()
                .expect("unprojected fetcher should open raw collection stream");
            col_stream.close().await.unwrap();
            drop(col_stream);
            let mut idx_stream = unprojected
                .open_raw_index_stream(
                    "ProjectedProbe",
                    &version.version_id,
                    &params,
                    false,
                    false,
                    None,
                )
                .await
                .unwrap()
                .expect("unprojected fetcher should open raw index stream");
            idx_stream.close().await.unwrap();
            drop(idx_stream);
            unprojected.take_txn().await.unwrap().discard().unwrap();

            let projected = LensedDocFetcher::new_projected(
                Arc::clone(&db),
                db.new_txn(false).await.unwrap(),
                db.lens_store().clone(),
                RapidHashSet::from_iter(["key".to_owned()]),
            );
            assert!(
                projected
                    .open_raw_collection_stream(
                        "ProjectedProbe",
                        &version.version_id,
                        false,
                        false,
                        None,
                    )
                    .await
                    .unwrap()
                    .is_none(),
                "projected fetcher must decline raw collection stream"
            );
            assert!(
                projected
                    .open_raw_index_stream(
                        "ProjectedProbe",
                        &version.version_id,
                        &params,
                        false,
                        false,
                        None,
                    )
                    .await
                    .unwrap()
                    .is_none(),
                "projected fetcher must decline raw index stream"
            );
            projected.take_txn().await.unwrap().discard().unwrap();
        })
        .unwrap();
    }
}
