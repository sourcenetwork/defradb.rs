//! Document mutator for transaction-scoped mutations.

use async_trait::async_trait;
use bytes::Bytes;
use cid::Cid;
use document::{DocID, Document};
use query::mutator::{CreateResult, DeleteResult, DocMutator, UpdateResult};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use storage::corekv::OnCommit;

use crate::block::builder::write_delete_block_with_inputs;
use crate::block::builder::DocRef;
use crate::collection::loader::{
    get_collection_with_index_manager_query, get_collection_with_lazy_load_query,
};
use crate::collection::Collection;
use crate::database::DB;
use crate::event::emission::{register_update_event_callback, FollowedParent};
use crate::txn::held::Held;
use crate::txn::{DbTxn, LentTxn};
use crate::write::autocommit::helpers::write_branchable_collection_block;
use crate::write::create as pipeline;
use crate::write::update as update_pipeline;
use crate::write::WriteStores;
use defra_core::RequestContext;

fn document_json_value(doc: &Document) -> Option<serde_json::Value> {
    Some(serde_json::Value::Object(
        doc.to_map().ok()?.into_iter().collect(),
    ))
}

/// Document mutator that uses a database transaction.
///
/// This mutator holds a reference to an active transaction and uses the
/// transaction's collection cache with lazy loading.
///
/// # Ownership Model
///
/// The mutator holds a transaction lent to it ([`LentTxn`]): it shares the
/// transaction through `&self`, with no lock, with the other handles of one
/// request (a fetcher made with the same transaction, a collection
/// provider). [`take_txn`](Self::take_txn) gives it back once they are gone.
///
/// # Collection Access
///
/// Collections are loaded lazily from the SystemStore on first access within
/// the transaction. Once loaded, the collection metadata is cached for the
/// duration of the transaction. Note: This provides transaction-level caching,
/// not true snapshot isolation - if collections are accessed at different times,
/// they reflect the store state at the time of first access.
///
/// # Remote inputs
///
/// A write's remote inputs (embeddings, KMS keys, remote signatures) are never
/// fetched inside the transaction: they come from the mutator's memo of
/// prepared inputs (see [`DocMutator::with_prepared_inputs`]).
/// A miss ends the write with [`query::error::QueryError::NeedsInput`]; the
/// caller rolls the statement back to its savepoint, fetches the input with
/// [`DocMutator::resolve_prepared_input`], records it in the memo and runs the
/// statement again. A create keeps the short ID its first run drew, so the
/// inputs keyed by it are found on the next run.
pub struct DbDocMutator {
    db: Arc<DB>,
    txn: Held,
    broadcaster: Option<Arc<dyn crate::event::emission::TxnBroadcaster>>,
    prepared_inputs: query::prepared::PreparedInputMemo,
    /// Creates this attempt has made: the ordinal that names a create's
    /// short ID in the memo.
    creates: AtomicU64,
}

impl DbDocMutator {
    /// Create a new transaction-scoped document mutator.
    ///
    /// Collections will be loaded lazily from the transaction's cache.
    pub fn new(db: Arc<DB>, txn: DbTxn) -> Self {
        Self::holding(db, Held::new(Arc::new(txn)), None)
    }

    /// Create a mutator that shares a transaction and (optionally) forwards
    /// committed writes to a `TxnBroadcaster`. When `broadcaster` is `Some`,
    /// each per-mutation `on_commit(OnCommit::Async(..))` callback both publishes to the
    /// local event bus and asks the broadcaster to push to P2P peers.
    pub fn from_shared_txn_with_broadcaster(
        db: Arc<DB>,
        txn: LentTxn,
        broadcaster: Option<Arc<dyn crate::event::emission::TxnBroadcaster>>,
    ) -> Self {
        Self::holding(db, Held::new(txn), broadcaster)
    }

    /// A mutator over a transaction lent to it, which its lender keeps and
    /// takes back: [`take_txn`](Self::take_txn) finds nothing.
    pub(crate) fn lent_with_broadcaster(
        db: Arc<DB>,
        txn: &LentTxn,
        broadcaster: Option<Arc<dyn crate::event::emission::TxnBroadcaster>>,
    ) -> Self {
        Self::holding(db, Held::borrowed(txn), broadcaster)
    }

    fn holding(
        db: Arc<DB>,
        txn: Held,
        broadcaster: Option<Arc<dyn crate::event::emission::TxnBroadcaster>>,
    ) -> Self {
        Self {
            db,
            txn,
            broadcaster,
            prepared_inputs: query::prepared::PreparedInputMemo::default(),
            creates: AtomicU64::new(0),
        }
    }

    pub(crate) fn with_prepared_inputs_value(
        mut self,
        inputs: query::prepared::PreparedInputMemo,
    ) -> Self {
        self.prepared_inputs = inputs;
        self
    }

    /// Take the transaction out of the mutator (for commit/discard). `None`
    /// once it was taken, or while another handle still holds it.
    pub async fn take_txn(&self) -> Option<DbTxn> {
        self.txn.take()
    }

    /// Check if the transaction has been consumed (via `take_txn()`).
    pub async fn is_consumed(&self) -> bool {
        self.txn.is_taken()
    }

    /// The transaction, for an operation or another handle to share.
    pub(crate) fn shared_txn(&self) -> query::error::Result<LentTxn> {
        self.txn
            .get()
            .ok_or_else(|| query::error::QueryError::execution("transaction is no longer active"))
    }

    /// The storage identity of the create numbered `ordinal` in its statement.
    /// The short ID is kept in the memo, so a run after a missing input gives
    /// each create the ID the first run gave it.
    async fn create_identity(
        &self,
        collection: &Collection,
        ordinal: u64,
    ) -> query::error::Result<DocRef> {
        pipeline::memo_identity(&self.db, collection, &self.prepared_inputs, ordinal).await
    }

    // This mutator's broadcaster already publishes derived writes, so the
    // result carries none to publish again.
    fn chunk_writes<'a>(
        &'a self,
        txn: &'a crate::txn::DbTxn,
        context: &'a RequestContext,
    ) -> crate::chunk::sync::ChunkWrites<'a> {
        crate::chunk::sync::ChunkWrites {
            db: &self.db,
            txn,
            context,
            prepared_inputs: Some(&self.prepared_inputs),
            broadcaster: self.broadcaster.as_ref(),
            follows: None,
        }
    }

    async fn ensure_collection_can_write(
        &self,
        collection_name: &str,
        collection: &Collection,
    ) -> query::error::Result<()> {
        let txn = &*self.shared_txn()?;
        txn.validate_collection_for_write(collection)
            .await
            .map_err(crate::error::commit_query_error)?;

        let was_created_in_txn = txn.was_collection_created(collection.collection_id());

        if was_created_in_txn {
            return Ok(());
        }

        let is_active = self
            .db
            .find_collection_by_id(collection.collection_id())
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .is_some();

        if is_active {
            Ok(())
        } else {
            Err(query::error::QueryError::collection_not_found(
                collection_name,
            ))
        }
    }
}

impl DbDocMutator {
    #[allow(clippy::too_many_arguments)]
    async fn register_update_callback(
        &self,
        collection_name: String,
        collection_id: String,
        doc_id: String,
        doc_cid: Cid,
        doc_block: Bytes,
        document_json: Option<serde_json::Value>,
        collection_block: Option<(Cid, Bytes)>,
        context: &RequestContext,
    ) -> query::error::Result<()> {
        let txn = &*self.shared_txn()?;
        register_update_event_callback(
            txn,
            self.db.event_bus(),
            // A dagless write has no block for a peer.
            self.broadcaster.as_ref().filter(|_| !doc_block.is_empty()),
            self.db.local_commit_release(),
            collection_name,
            collection_id,
            doc_id,
            doc_cid,
            doc_block,
            document_json,
            collection_block,
            context.creator().map(str::to_owned),
            None,
            context.origin().map(str::to_owned),
        )
        .map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to register tx update callback: {}",
                e
            ))
        })
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocMutator for DbDocMutator {
    fn crdts(&self) -> crdt::Crdts {
        self.db.crdts().clone()
    }

    fn supports_projected_updates(&self) -> bool {
        true
    }

    fn with_prepared_inputs(
        &self,
        inputs: query::prepared::PreparedInputMemo,
    ) -> Option<Arc<dyn DocMutator>> {
        Some(Arc::new(Self {
            db: Arc::clone(&self.db),
            txn: self.txn.get().map_or_else(Held::none, Held::new),
            broadcaster: self.broadcaster.clone(),
            prepared_inputs: inputs,
            creates: AtomicU64::new(0),
        }))
    }

    async fn resolve_prepared_input(
        &self,
        request: &query::prepared::PreparedInputRequest,
    ) -> query::error::Result<Arc<[u8]>> {
        self.resolve_prepared_input_as(&RequestContext::ambient(), request)
            .await
    }

    async fn resolve_prepared_input_as(
        &self,
        context: &RequestContext,
        request: &query::prepared::PreparedInputRequest,
    ) -> query::error::Result<Arc<[u8]>> {
        crate::write::prepare::resolve_input(&self.db, context, request).await
    }

    async fn resolve_prepared_inputs(
        &self,
        requests: Vec<query::prepared::PreparedInputRequest>,
    ) -> query::error::Result<Vec<Arc<[u8]>>> {
        self.resolve_prepared_inputs_as(&RequestContext::ambient(), requests)
            .await
    }

    async fn resolve_prepared_inputs_as(
        &self,
        context: &RequestContext,
        requests: Vec<query::prepared::PreparedInputRequest>,
    ) -> query::error::Result<Vec<Arc<[u8]>>> {
        crate::write::prepare::resolve_inputs_with_projection(
            &self.db,
            context,
            &self.prepared_inputs,
            requests,
        )
        .await
    }

    fn set_document_acp(&self, provider: Arc<dyn acp::DocumentACP>) {
        self.db.set_document_acp(provider);
    }

    async fn register_ordered_async_hook(
        &self,
        callback: storage::corekv::CommitHook,
    ) -> query::error::Result<()> {
        let txn = &*self.shared_txn()?;
        txn.on_commit(OnCommit::OrderedAsync(callback))
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn owe_acp_registration(
        &self,
        registration: acp::CommitRegistration,
    ) -> query::error::Result<()> {
        let txn = &*self.shared_txn()?;
        txn.owe_acp_registration(registration)
            .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    async fn create(
        &self,
        collection_name: &str,
        doc: Document,
    ) -> query::error::Result<CreateResult> {
        self.create_as(&RequestContext::ambient(), collection_name, doc)
            .await
    }

    async fn create_as(
        &self,
        context: &RequestContext,
        collection_name: &str,
        mut doc: Document,
    ) -> query::error::Result<CreateResult> {
        // Numbered before anything can miss, so a create keeps its number when one before it misses.
        let ordinal = self.creates.fetch_add(1, Ordering::Relaxed);
        let (collection, datastore, systemstore, index_manager) =
            match get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name)
                .await
            {
                Ok(found) => found,
                Err(error) => {
                    let view = self
                        .shared_txn()?
                        .acpstore()
                        .map_err(crate::error::commit_query_error)?;
                    self.db
                        .check_node_access_in_txn(
                            context,
                            view,
                            acp::nac::NodePermission::DocumentUpdate,
                        )
                        .await
                        .map_err(crate::error::commit_query_error)?;
                    return Err(error);
                }
            };
        let datastore =
            crate::txn::bind_projection(datastore, context, Some(&self.prepared_inputs));
        self.db
            .check_collection_access_in_txn(
                context,
                systemstore.sibling(storage::namespace::Namespace::Acpstore),
                collection.collection_id(),
                acp::nac::NodePermission::DocumentUpdate,
            )
            .await
            .map_err(crate::error::commit_query_error)?;
        self.ensure_collection_can_write(collection_name, &collection)
            .await?;
        crate::chunk::user_writes::ensure_user_writable(collection.schema())?;
        let chunk_plans = crate::chunk::sync::plan_chunks(
            collection.schema(),
            &doc,
            None,
            context.encryption(),
            self.db.options().cutters(),
        )?;

        let inputs = Some(&self.prepared_inputs);
        pipeline::embed(&self.db, &collection, &mut doc, inputs).await?;
        crate::write::blob_claim::claim_blobs(
            &self.db,
            &collection,
            &mut doc,
            context,
            None,
            Some(&self.prepared_inputs),
        )
        .await?;
        let sealed = crate::write::blob_cut::sealed_on_create(&collection, &doc, context);
        let seals = crate::write::blob_cut::Seals::of(Some(&self.prepared_inputs), ordinal);
        crate::write::blob_cut::cut_blobs(&self.db, &collection, &mut doc, &sealed, seals, None)
            .await?;
        // The short ID comes from the memo, so a statement run again keeps
        // it. Keys are never minted here: the builder asks the memo for them.
        let identity = self.create_identity(&collection, ordinal).await?;
        pipeline::seed_identity(&self.db, &mut doc, identity);
        let computed = pipeline::compute(
            &collection,
            &doc,
            identity,
            context,
            inputs,
            self.db.states_no_owner(collection.schema(), context),
        )?;

        let created = {
            let txn = &*self.shared_txn()?;
            // What the create records as owed names the transaction by its
            // handle, whether or not the request did.
            let recorded_in = match (context.txn(), txn.handle_id()) {
                (None, Some(id)) => context.clone().with_txn(Some(defra_core::TxnId {
                    start: 0,
                    route: id,
                })),
                _ => context.clone(),
            };
            let blockstore = txn.blockstore().map_err(|e| {
                query::error::QueryError::execution(format!("failed to get blockstore: {}", e))
            })?;
            let headstore = txn.headstore().map_err(|e| {
                query::error::QueryError::execution(format!("failed to get headstore: {}", e))
            })?;
            let staged_downsamples = txn.created_downsamples();
            pipeline::persist(
                &self.db,
                &WriteStores {
                    datastore: &datastore,
                    systemstore: &systemstore,
                    blockstore: &blockstore,
                    headstore: &headstore,
                    staged_downsamples: &staged_downsamples,
                },
                collection_name,
                &collection,
                &index_manager,
                &doc,
                &computed,
                &recorded_in,
                inputs,
            )
            .await?
        };
        let mut doc = created.doc;
        doc.clear_write_preparation();

        let document_json = document_json_value(&doc);
        let parent = FollowedParent {
            collection_id: collection.collection_id().to_string(),
            document: document_json.clone().map(Arc::new),
        };
        self.register_update_callback(
            collection_name.to_string(),
            collection.collection_id().to_string(),
            created.doc_id.to_string(),
            created.cid,
            created.block.clone(),
            document_json,
            created.collection_block,
            context,
        )
        .await?;
        let derived = {
            let txn = self.shared_txn()?;
            self.chunk_writes(&txn, context)
                .following(parent)
                .sync_chunks(&created.doc_id.to_string(), &created.block, chunk_plans)
                .await?
        };

        let mut result = CreateResult::new(created.doc_id, doc);
        result.derived = derived;
        Ok(result)
    }

    async fn update(
        &self,
        collection_name: &str,
        doc: Document,
        modified_fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        self.update_as(
            &RequestContext::ambient(),
            collection_name,
            doc,
            modified_fields,
        )
        .await
    }

    async fn update_as(
        &self,
        context: &RequestContext,
        collection_name: &str,
        mut doc: Document,
        mut modified_fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        let (collection, datastore, systemstore, index_manager) =
            match get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name)
                .await
            {
                Ok(found) => found,
                Err(error) => {
                    let view = self
                        .shared_txn()?
                        .acpstore()
                        .map_err(crate::error::commit_query_error)?;
                    self.db
                        .check_node_access_in_txn(
                            context,
                            view,
                            acp::nac::NodePermission::DocumentUpdate,
                        )
                        .await
                        .map_err(crate::error::commit_query_error)?;
                    return Err(error);
                }
            };
        let datastore =
            crate::txn::bind_projection(datastore, context, Some(&self.prepared_inputs));
        self.db
            .check_collection_access_in_txn(
                context,
                systemstore.sibling(storage::namespace::Namespace::Acpstore),
                collection.collection_id(),
                acp::nac::NodePermission::DocumentUpdate,
            )
            .await
            .map_err(crate::error::commit_query_error)?;
        self.ensure_collection_can_write(collection_name, &collection)
            .await?;
        crate::chunk::user_writes::ensure_user_writable(collection.schema())?;
        let mut chunk_plans = crate::chunk::sync::plan_chunks(
            collection.schema(),
            &doc,
            Some(&modified_fields),
            context.encryption(),
            self.db.options().cutters(),
        )?;

        let update_doc_id = doc
            .id()
            .cloned()
            .ok_or_else(|| query::error::QueryError::execution("update requires a document ID"))?;
        let (doc_short_id, canonical_doc_id) = collection
            .require_doc_identity(&systemstore, &update_doc_id)
            .await
            .map_err(|e| match e {
                crate::error::Error::DocumentNotFound(id) => {
                    query::error::QueryError::document_not_found(id)
                }
                other => query::error::QueryError::execution(other.to_string()),
            })?;
        doc.set_id(canonical_doc_id.clone());

        let staged_downsamples = self.shared_txn()?.created_downsamples();
        if context.encryption().is_none()
            && !self
                .db
                .is_downsample_source_with(&collection, &staged_downsamples)
                .map_err(|error| query::error::QueryError::execution(error.to_string()))?
            && collection
                .retain_changed_fields(
                    &datastore,
                    &systemstore,
                    doc_short_id,
                    &mut doc,
                    &mut modified_fields,
                    query::update_parts::Run::First,
                )
                .await
                .map_err(crate::error::commit_query_error)?
        {
            crate::document_projection::project_document(
                &datastore,
                collection_name,
                &canonical_doc_id.to_string(),
            )
            .await
            .map_err(|error| crate::error::index_write_query_error("update", error))?;
            return Ok(UpdateResult::new(doc, 0));
        }

        let (blockstore, headstore) = {
            let txn = &*self.shared_txn()?;
            let blockstore = txn.blockstore().map_err(|e| {
                query::error::QueryError::execution(format!("failed to get blockstore: {}", e))
            })?;
            let headstore = txn.headstore().map_err(|e| {
                query::error::QueryError::execution(format!("failed to get headstore: {}", e))
            })?;
            (blockstore, headstore)
        };
        let stores = WriteStores {
            datastore: &datastore,
            systemstore: &systemstore,
            blockstore: &blockstore,
            headstore: &headstore,
            staged_downsamples: &staged_downsamples,
        };
        crate::write::blob_claim::claim_blobs(
            &self.db,
            &collection,
            &mut doc,
            context,
            Some(&modified_fields),
            Some(&self.prepared_inputs),
        )
        .await?;
        let sealed = crate::write::blob_cut::sealed_on_update(
            &collection,
            &doc,
            context,
            &blockstore,
            &headstore,
            crate::block::builder::DocRef::new(collection.resolved_root_id(), doc_short_id),
            &modified_fields,
        )
        .await?;
        let seals = crate::write::blob_cut::Seals::of(Some(&self.prepared_inputs), 0);
        crate::write::blob_cut::cut_blobs(
            &self.db,
            &collection,
            &mut doc,
            &sealed,
            seals,
            Some(&systemstore),
        )
        .await?;
        let doc_id_text = canonical_doc_id.to_string();
        let target = update_pipeline::Target {
            collection_name,
            collection: &collection,
            doc_short_id,
            doc_id: &doc_id_text,
        };
        let heads = crate::write::autocommit::helpers::load_update_heads(
            &collection,
            &datastore,
            doc_short_id,
        )
        .await?;
        crate::chunk::sync::keep_written(&mut chunk_plans, &modified_fields);
        crate::chunk::sync::inherit_encryption(
            &mut chunk_plans,
            &collection.schema().name,
            &blockstore,
            &heads,
        )
        .await?;
        update_pipeline::write_local(
            &self.db,
            &stores,
            &target,
            &mut doc,
            &index_manager,
            &mut modified_fields,
            &heads,
            query::update_parts::Run::First,
            &self.prepared_inputs,
        )
        .await?;
        let cut_roots = doc.cut_roots().to_vec();
        let update_pipeline::Updated {
            cid: doc_cid,
            block: doc_block,
            collection_block: col_block_data,
        } = update_pipeline::write_blocks(
            &self.db,
            &stores,
            &target,
            &mut doc,
            &modified_fields,
            heads,
            context,
            Some(&self.prepared_inputs),
            &cut_roots,
        )
        .await?;

        let document_json = document_json_value(&doc);
        let parent = FollowedParent {
            collection_id: collection.collection_id().to_string(),
            document: document_json.clone().map(Arc::new),
        };
        if let Some(doc_id) = doc.id().cloned() {
            self.register_update_callback(
                collection_name.to_string(),
                collection.collection_id().to_string(),
                doc_id.to_string(),
                doc_cid,
                doc_block.clone(),
                document_json,
                col_block_data,
                context,
            )
            .await?;
        }

        {
            let txn = self.shared_txn()?;
            self.chunk_writes(&txn, context)
                .following(parent)
                .sync_chunks(&canonical_doc_id.to_string(), &doc_block, chunk_plans)
                .await?;
        }

        let fields_modified = modified_fields.len();
        Ok(UpdateResult::new(doc, fields_modified))
    }

    async fn delete(
        &self,
        collection_name: &str,
        doc_id: &DocID,
    ) -> query::error::Result<DeleteResult> {
        self.delete_as(&RequestContext::ambient(), collection_name, doc_id)
            .await
    }

    async fn delete_as(
        &self,
        context: &RequestContext,
        collection_name: &str,
        doc_id: &DocID,
    ) -> query::error::Result<DeleteResult> {
        let (collection, datastore, systemstore, index_manager) =
            match get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name)
                .await
            {
                Ok(found) => found,
                Err(error) => {
                    let view = self
                        .shared_txn()?
                        .acpstore()
                        .map_err(crate::error::commit_query_error)?;
                    self.db
                        .check_node_access_in_txn(
                            context,
                            view,
                            acp::nac::NodePermission::DocumentDelete,
                        )
                        .await
                        .map_err(crate::error::commit_query_error)?;
                    return Err(error);
                }
            };
        let datastore =
            crate::txn::bind_projection(datastore, context, Some(&self.prepared_inputs));
        self.db
            .check_collection_access_in_txn(
                context,
                systemstore.sibling(storage::namespace::Namespace::Acpstore),
                collection.collection_id(),
                acp::nac::NodePermission::DocumentDelete,
            )
            .await
            .map_err(crate::error::commit_query_error)?;
        self.ensure_collection_can_write(collection_name, &collection)
            .await?;
        crate::chunk::user_writes::ensure_user_writable(collection.schema())?;

        let Some((doc_short_id, canonical_doc_id)) = collection
            .resolve_doc_identity(&systemstore, doc_id)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?
        else {
            return Ok(DeleteResult::new(doc_id.clone(), false));
        };

        let pre_delete_document_json = collection
            .get_with_datastore(&datastore, doc_short_id, &canonical_doc_id)
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!("pre-delete document read failed: {e}"))
            })?
            .and_then(|doc| document_json_value(&doc));

        let existed = collection
            .delete_with_indexes(&datastore, &canonical_doc_id, doc_short_id, &index_manager)
            .await
            .map_err(|error| crate::error::index_write_query_error("delete", error))?;

        if !existed {
            return Ok(DeleteResult::new(canonical_doc_id, existed));
        }
        {
            let txn = &*self.shared_txn()?;
            // What the delete records as owed names the transaction by its
            // handle, whether or not the request did.
            let recorded_in = match (context.txn(), txn.handle_id()) {
                (None, Some(id)) => context.clone().with_txn(Some(defra_core::TxnId {
                    start: 0,
                    route: id,
                })),
                _ => context.clone(),
            };
            crate::write::autocommit::helpers::archive_deleted_doc(
                self.db.document_acp(),
                &systemstore,
                &collection,
                &canonical_doc_id,
                &recorded_in,
                txn.owed_staged(),
            )
            .await?;
        }

        let (doc_cid, doc_block, col_block_data) = {
            let txn = &*self.shared_txn()?;

            let blockstore = txn.blockstore().map_err(|e| {
                query::error::QueryError::execution(format!("failed to get blockstore: {}", e))
            })?;
            let headstore = txn.headstore().map_err(|e| {
                query::error::QueryError::execution(format!("failed to get headstore: {}", e))
            })?;

            let collection_version_id = collection.version_id();
            let sign_config = context.signing();

            let block_result = if collection.schema().is_dagless {
                crate::write::dagless::changed(&canonical_doc_id.to_string(), 0)?
            } else {
                let block_result = write_delete_block_with_inputs(
                    &blockstore,
                    &headstore,
                    &canonical_doc_id.to_string(),
                    DocRef::new(collection.resolved_root_id(), doc_short_id),
                    collection_version_id,
                    sign_config,
                    context.batch_session(),
                    Some(&self.prepared_inputs),
                    None,
                    Some(&self.db.owed.requests),
                )
                .await
                .map_err(|error| {
                    error.into_query_error_in(&format!(
                        "failed to write delete block for transaction delete on collection {collection_name}"
                    ))
                })?;
                crate::docid::map::set_block_doc_id_mapping(
                    &systemstore,
                    &block_result.cid.to_string(),
                    &canonical_doc_id.to_string(),
                )
                .await
                .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
                block_result
            };

            let col_block_data = write_branchable_collection_block(
                &self.db,
                collection_name,
                &collection,
                &blockstore,
                &headstore,
                block_result.cid,
                doc_short_id,
                context,
                Some(&self.prepared_inputs),
            )
            .await?;

            (block_result.cid, block_result.block, col_block_data)
        };

        self.register_update_callback(
            collection_name.to_string(),
            collection.collection_id().to_string(),
            canonical_doc_id.to_string(),
            doc_cid,
            doc_block,
            pre_delete_document_json.clone(),
            col_block_data,
            context,
        )
        .await?;
        {
            let txn = self.shared_txn()?;
            self.chunk_writes(&txn, context)
                .following(FollowedParent {
                    collection_id: collection.collection_id().to_string(),
                    document: pre_delete_document_json.map(Arc::new),
                })
                .delete_all(collection.schema(), &canonical_doc_id.to_string())
                .await?;
        }

        Ok(DeleteResult::new(canonical_doc_id, existed))
    }

    async fn exists(&self, collection_name: &str, doc_id: &DocID) -> query::error::Result<bool> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        collection
            .exists_by_doc_id(&datastore, &systemstore, doc_id)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("exists error: {}", e)))
    }

    async fn get_for_update(
        &self,
        collection_name: &str,
        doc_id: &DocID,
    ) -> query::error::Result<Option<Document>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        collection
            .get_by_doc_id(&datastore, &systemstore, doc_id)
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!("get_for_update error: {}", e))
            })
    }

    async fn is_deleted(
        &self,
        collection_name: &str,
        doc_id: &DocID,
    ) -> query::error::Result<bool> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        collection
            .is_deleted_by_doc_id(&datastore, &systemstore, doc_id)
            .await
            .map_err(|e| query::error::QueryError::execution(format!("is_deleted error: {}", e)))
    }
}
