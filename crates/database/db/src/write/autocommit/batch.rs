use async_trait::async_trait;
use bytes::Bytes;
use cid::Cid;
use document::{DocID, Document};
use query::mutator::{
    CreateResult, DeleteResult, DocMutator, MutationBatchController, UpdateResult,
};
use rapidhash::RapidHashSet;
use std::sync::Arc;
use storage::corekv::{OnCommit, Store};

use super::helpers::{ensure_collection_is_active, write_branchable_collection_block};
use crate::block::builder::write_delete_block_with_inputs;
use crate::block::builder::DocRef;
use crate::collection::loader::{
    get_collection_with_index_manager_query, get_collection_with_lazy_load_query,
};
use crate::database::DB;
use crate::event::emission::{
    register_purged_chunk_notices, register_update_event_callback, PurgedChunkNotice,
};
use crate::txn::held::Held;
use crate::txn::{DbTxn, LentTxn};
use crate::write::create as pipeline;
use crate::write::prepare::prepared_identity;
use crate::write::update as update_pipeline;
use crate::write::WriteStores;
use datastore::BasicTxn;
use defra_core::RequestContext;

pub struct BatchMutator {
    db: Arc<DB>,
    prepared_inputs: Option<query::prepared::PreparedInputMemo>,
    txn: Held,
    acp_registration_projection: Arc<query::txn::AcpRegistrationProjection>,
    /// The run of its request this mutator's attempt is.
    update_run: query::update_parts::Run,
    /// Creates this attempt has made: the ordinal that names a create.s
    /// short ID in the memo.
    creates: std::sync::atomic::AtomicU64,
}

impl BatchMutator {
    pub async fn new(db: Arc<DB>, txn: LentTxn) -> Self {
        let projection = txn.acp_registration_projection();
        Self::new_with_prepared_inputs(db, txn, None, projection)
    }

    pub(crate) fn new_retry_controller(
        db: Arc<DB>,
        prepared_inputs: Option<query::prepared::PreparedInputMemo>,
    ) -> Self {
        Self {
            db,
            prepared_inputs,
            txn: Held::none(),
            acp_registration_projection: query::txn::AcpRegistrationProjection::detached_shared(),
            update_run: query::update_parts::Run::First,
            creates: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(crate) fn new_with_prepared_inputs(
        db: Arc<DB>,
        txn: LentTxn,
        prepared_inputs: Option<query::prepared::PreparedInputMemo>,
        acp_registration_projection: Arc<query::txn::AcpRegistrationProjection>,
    ) -> Self {
        Self {
            db,
            txn: Held::new(txn),
            prepared_inputs,
            acp_registration_projection,
            update_run: query::update_parts::Run::First,
            creates: std::sync::atomic::AtomicU64::new(0),
        }
    }

    async fn block_and_head_stores(
        &self,
    ) -> query::error::Result<(datastore::NamespaceView, datastore::NamespaceView)> {
        let txn = &*self.shared_txn()?;
        let blockstore = txn.blockstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get blockstore: {}", e))
        })?;
        let headstore = txn.headstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get headstore: {}", e))
        })?;
        Ok((blockstore, headstore))
    }

    async fn validate_collection_for_write(
        &self,
        collection: &crate::collection::Collection,
    ) -> query::error::Result<()> {
        let txn = &*self.shared_txn()?;
        txn.validate_collection_for_write(collection)
            .await
            .map_err(crate::error::commit_query_error)
    }

    fn chunk_writes<'a>(
        &'a self,
        txn: &'a DbTxn,
        context: &'a RequestContext,
    ) -> crate::chunk::sync::ChunkWrites<'a> {
        crate::chunk::sync::ChunkWrites {
            db: &self.db,
            txn,
            context,
            prepared_inputs: self.prepared_inputs.as_ref(),
            // The broadcast wrapper publishes derived writes, so this mutator must not.
            broadcaster: None,
            follows: None,
        }
    }

    pub async fn take_txn(&self) -> crate::Result<DbTxn> {
        self.take_txn_query()
            .await
            .map_err(crate::Error::QueryBoundary)
    }

    pub(crate) async fn take_txn_query(&self) -> query::error::Result<DbTxn> {
        self.txn.take().ok_or_else(|| {
            query::error::QueryError::execution("mutation batch transaction is no longer active")
        })
    }

    /// The transaction, for one operation.
    fn shared_txn(&self) -> query::error::Result<LentTxn> {
        self.txn.get().ok_or_else(|| {
            query::error::QueryError::execution("mutation batch transaction is no longer active")
        })
    }

    /// The collection `name` names in this batch's transaction.
    pub(crate) async fn collection(
        &self,
        name: &str,
    ) -> query::error::Result<crate::collection::Collection> {
        let (collection, _, _) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, name).await?;
        Ok(collection)
    }
}

impl BatchMutator {
    async fn check_attempt_node_access(
        &self,
        context: &RequestContext,
        collection_id: Option<&str>,
        permission: acp::nac::NodePermission,
    ) -> query::error::Result<()> {
        let Some(inputs) = &self.prepared_inputs else {
            return self
                .db
                .check_collection_or_node_access_as(context, collection_id, permission)
                .await
                .map_err(|error| query::error::QueryError::permission_denied(error.to_string()));
        };
        let identity = context
            .identity()
            .and_then(|value| identity::Did::new(value).ok())
            .unwrap_or_else(identity::Did::wildcard);
        // The operation's Go order is one request, decided in one call.
        let exact_request = serde_json::to_vec(&(
            identity.to_string(),
            collection_id.map(str::to_owned),
            permission.as_str(),
        ))
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        let request = query::prepared::PreparedInputRequest::new(
            query::prepared::PreparedInputKind::NodePermission,
            exact_request,
        );
        let Some(answer) = inputs.get(&request) else {
            return Err(query::error::QueryError::NeedsInput(request));
        };
        let refused: Option<String> = serde_json::from_slice(&answer).map_err(|_| {
            query::error::QueryError::execution("invalid prepared node permission response")
        })?;
        match refused {
            None => Ok(()),
            Some(refused) => Err(query::error::QueryError::permission_denied(format!(
                "not authorized for node permission {refused}"
            ))),
        }
    }

    async fn register_created_doc_with_acp(
        &self,
        context: &RequestContext,
        collection: &crate::collection::Collection,
        doc_id: String,
    ) -> query::error::Result<()> {
        let txn = &*self.shared_txn()?;
        super::AutoCommitMutator::new(Arc::clone(&self.db))
            .register_created_doc_with_acp_as(context, txn, collection, doc_id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn register_update_callback(
        &self,
        collection_name: String,
        collection_id: String,
        doc_id: String,
        doc_cid: Cid,
        doc_block: Bytes,
        collection_block: Option<(Cid, Bytes)>,
        context: &RequestContext,
    ) -> query::error::Result<()> {
        let txn = &*self.shared_txn()?;
        register_update_event_callback(
            txn,
            self.db.event_bus(),
            // BatchMutator is the auto-commit-batch path; broadcast is handled
            // by the BroadcastMutator wrapper at the per-mutation layer.
            None,
            self.db.local_commit_release(),
            collection_name,
            collection_id,
            doc_id,
            doc_cid,
            doc_block,
            None,
            collection_block,
            None,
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
impl MutationBatchController for BatchMutator {
    async fn run(
        &self,
        operation: query::mutator::MutationBatchOperation,
        _mutator: Option<Arc<dyn DocMutator>>,
        _fetcher: Option<Arc<dyn query::fetcher::DocFetcher>>,
    ) -> query::error::Result<serde_json::Value> {
        let attempt = BatchRetryAttempt {
            db: self.db.clone(),
            prepared_inputs: self.prepared_inputs.clone(),
            work: RequestWork(operation),
        };
        match self
            .db
            .store()
            .transact_retry(self.db.options().retry_options(), Box::new(attempt))
            .await
        {
            Ok(value) => value
                .downcast::<serde_json::Value>()
                .map(|value| *value)
                .map_err(|_| {
                    query::error::QueryError::execution("invalid mutation batch retry result")
                }),
            Err(error) => match error.downcast_abort::<query::error::QueryError>() {
                Ok(error) => Err(error),
                Err(error) => Err(crate::error::commit_query_error(
                    crate::error::Error::Storage(error.into_storage()),
                )),
            },
        }
    }

    async fn commit(&self) -> query::error::Result<()> {
        let txn = self.take_txn_query().await?;
        let result = txn.commit().await.map_err(crate::error::commit_query_error);
        result
    }

    async fn discard(&self) -> query::error::Result<()> {
        let txn = self.take_txn_query().await?;
        let result = txn
            .discard()
            .map_err(|e| query::error::QueryError::execution(format!("discard error: {}", e)));
        result
    }
}

/// One batch attempt. It may run several times, so it must build everything
/// it returns from scratch each time.
pub(crate) trait AttemptWork: defra_core::thread_bounds::MaybeSend {
    /// `lost` is why the previous attempt conflicted, if it did.
    fn run(
        &self,
        mutator: Arc<BatchMutator>,
        fetcher: Arc<dyn query::fetcher::DocFetcher>,
        lost: Option<storage::corekv::TransactionConflict>,
    ) -> defra_core::thread_bounds::MaybeBoxFuture<
        'static,
        query::error::Result<storage::corekv::RetryAttemptValue>,
    >;
}

/// A whole implicit mutation request.
struct RequestWork(query::mutator::MutationBatchOperation);

impl AttemptWork for RequestWork {
    fn run(
        &self,
        mutator: Arc<BatchMutator>,
        fetcher: Arc<dyn query::fetcher::DocFetcher>,
        _lost: Option<storage::corekv::TransactionConflict>,
    ) -> defra_core::thread_bounds::MaybeBoxFuture<
        'static,
        query::error::Result<storage::corekv::RetryAttemptValue>,
    > {
        let operation = (self.0)(mutator, fetcher);
        Box::pin(async move {
            operation
                .await
                .map(|value| Box::new(value) as storage::corekv::RetryAttemptValue)
        })
    }
}

pub(crate) struct BatchRetryAttempt<W> {
    pub(crate) db: Arc<DB>,
    pub(crate) prepared_inputs: Option<query::prepared::PreparedInputMemo>,
    pub(crate) work: W,
}

impl<W> storage::corekv::RetryAttemptFn for BatchRetryAttempt<W>
where
    W: AttemptWork,
{
    fn run<'a>(
        &'a mut self,
        retry: &'a mut dyn storage::corekv::RetryTxn,
    ) -> storage::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            let lost = retry.previous_conflict();
            let io = retry
                .begin_attempt_io()
                .map_err(storage::corekv::RetryAttemptError::Storage)?;
            let basic_txn = BasicTxn::from_retry_attempt_io(io, 0, self.db.crdts().clone());
            let txn: LentTxn = Arc::new(self.db.new_db_txn(basic_txn));
            let acp_registration_projection = txn.acp_registration_projection();
            let fetcher = Arc::new(
                crate::LensedDocFetcher::lent(
                    self.db.clone(),
                    &txn,
                    self.db.lens_store().clone(),
                    Default::default(),
                )
                .with_prepared_inputs(self.prepared_inputs.clone()),
            );
            let batch = Arc::new(BatchMutator {
                db: self.db.clone(),
                txn: Held::new(txn),
                prepared_inputs: self.prepared_inputs.clone(),
                acp_registration_projection,
                update_run: query::update_parts::Run::after(lost.as_ref()),
                creates: std::sync::atomic::AtomicU64::new(0),
            });
            let fetcher_dyn: Arc<dyn query::fetcher::DocFetcher> = fetcher.clone();
            let outcome = self.work.run(batch.clone(), fetcher_dyn, lost).await;
            drop(fetcher);

            let value = match outcome {
                Ok(value) => value,
                Err(error) => {
                    if let Ok(txn) = batch.take_txn_query().await {
                        let _ = txn.discard();
                    }
                    return Err(storage::corekv::RetryAttemptError::Abort(Box::new(error)));
                }
            };

            let txn = batch
                .take_txn_query()
                .await
                .map_err(|error| storage::corekv::RetryAttemptError::Abort(Box::new(error)))?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(crate::error::retry_io_error)?;
            drop(batch);
            retry
                .finish_attempt_io(io, callbacks)
                .map_err(storage::corekv::RetryAttemptError::Storage)?;
            Ok(value)
        })
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocMutator for BatchMutator {
    fn crdts(&self) -> crdt::Crdts {
        self.db.crdts().clone()
    }

    fn supports_projected_updates(&self) -> bool {
        true
    }

    fn update_run(&self) -> query::update_parts::Run {
        self.update_run
    }

    fn set_document_acp(&self, provider: Arc<dyn acp::DocumentACP>) {
        self.db.set_document_acp(provider);
    }

    fn manages_external_acp_hooks(&self) -> bool {
        true
    }

    fn acp_registration_projection(&self) -> Option<Arc<query::txn::AcpRegistrationProjection>> {
        Some(self.acp_registration_projection.clone())
    }

    /// Pins `version` in this attempt's transaction, so every lookup of its
    /// name answers it and its writes are recorded at it. The transaction is
    /// this attempt's own, so the pin ends with it.
    fn pin_collection(&self, version: schema::CollectionVersion) -> query::error::Result<()> {
        let txn = self.shared_txn()?;
        let crdts = txn.crdts().clone();
        txn.pin_collection(crate::collection::Collection::new(version, crdts));
        Ok(())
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
        let ordinal =
            (self.prepared_inputs.is_some() && prepared_identity(&doc).is_none()).then(|| {
                self.creates
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            });
        let (collection, datastore, systemstore, index_manager) =
            match get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name)
                .await
            {
                Ok(found) => found,
                Err(error) => {
                    self.check_attempt_node_access(
                        context,
                        None,
                        acp::nac::NodePermission::DocumentUpdate,
                    )
                    .await?;
                    return Err(error);
                }
            };
        self.check_attempt_node_access(
            context,
            Some(collection.collection_id()),
            acp::nac::NodePermission::DocumentUpdate,
        )
        .await?;
        let datastore =
            crate::txn::bind_projection(datastore, context, self.prepared_inputs.as_ref());
        self.db
            .check_collection_access_in_txn(
                context,
                systemstore.sibling(storage::namespace::Namespace::Acpstore),
                collection.collection_id(),
                acp::nac::NodePermission::DocumentUpdate,
            )
            .await
            .map_err(crate::error::commit_query_error)?;
        self.validate_collection_for_write(&collection).await?;
        ensure_collection_is_active(&self.db, collection_name, &collection)?;
        crate::chunk::user_writes::ensure_user_writable(collection.schema())?;
        let sealed = crate::write::blob_cut::sealed_on_create(&collection, &doc, context);
        let seals = crate::write::blob_cut::Seals::of(
            self.prepared_inputs.as_ref(),
            ordinal.unwrap_or_default(),
        );
        crate::write::blob_cut::cut_blobs(&self.db, &collection, &mut doc, &sealed, seals).await?;
        let chunk_plans = crate::chunk::sync::plan_chunks(
            collection.schema(),
            &doc,
            None,
            context.encryption(),
            self.db.options().cutters(),
        )?;

        // No per-doc write guard for creates: the DocID is derived from the
        // genesis block inside the txn; the mapping duplicate check is the gate.
        let prepared_inputs = self.prepared_inputs.clone().unwrap_or_default();
        pipeline::embed(&self.db, &collection, &mut doc, Some(&prepared_inputs)).await?;
        // With a memo the batch runs as engine-retried attempts: the short ID
        // is kept in the memo and keys are asked of it, so nothing remote runs
        // inside an attempt and a retry finds the keys it already has. A batch
        // over a lent transaction has no memo and no retry: it mints directly.
        let identity = match (&self.prepared_inputs, prepared_identity(&doc)) {
            (_, Some(identity)) => identity,
            (Some(memo), None) => {
                let ordinal = ordinal.ok_or_else(|| {
                    query::error::QueryError::execution("create has no ordinal in its batch")
                })?;
                let identity =
                    pipeline::memo_identity(&self.db, &collection, memo, ordinal).await?;
                pipeline::seed_identity(&self.db, &mut doc, identity);
                identity
            }
            (None, None) => {
                let identity = pipeline::identity(&self.db, &collection, &doc).await?;
                pipeline::prepare_keys(&self.db, &mut doc, identity, context).await?;
                identity
            }
        };
        let computed = pipeline::compute(
            &collection,
            &doc,
            identity,
            context,
            self.prepared_inputs.as_ref(),
            self.db.states_no_owner(collection.schema(), context),
        )?;

        let created = {
            let (blockstore, headstore) = self.block_and_head_stores().await?;
            let staged_downsamples = self.shared_txn()?.created_downsamples();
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
                context,
                self.prepared_inputs.as_ref(),
            )
            .await?
        };
        self.register_created_doc_with_acp(context, &collection, created.doc_id.to_string())
            .await?;
        self.register_update_callback(
            collection_name.to_string(),
            collection.collection_id().to_string(),
            created.doc_id.to_string(),
            created.cid,
            created.block.clone(),
            created.collection_block.clone(),
            context,
        )
        .await?;
        let parent_id = created.doc_id.to_string();
        let commit = created.block.clone();
        let mut result = created.into_result();
        result.derived = {
            let txn = self.shared_txn()?;
            self.chunk_writes(&txn, context)
                .sync_chunks(&parent_id, &commit, chunk_plans)
                .await?
        };
        Ok(result)
    }

    async fn update(
        &self,
        collection_name: &str,
        doc: Document,
        modified_fields: RapidHashSet<String>,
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
        mut modified_fields: RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        let (collection, datastore, systemstore, index_manager) =
            match get_collection_with_index_manager_query(&*self.shared_txn()?, collection_name)
                .await
            {
                Ok(found) => found,
                Err(error) => {
                    self.check_attempt_node_access(
                        context,
                        None,
                        acp::nac::NodePermission::DocumentUpdate,
                    )
                    .await?;
                    return Err(error);
                }
            };
        self.check_attempt_node_access(
            context,
            Some(collection.collection_id()),
            acp::nac::NodePermission::DocumentUpdate,
        )
        .await?;
        let datastore =
            crate::txn::bind_projection(datastore, context, self.prepared_inputs.as_ref());
        self.db
            .check_collection_access_in_txn(
                context,
                systemstore.sibling(storage::namespace::Namespace::Acpstore),
                collection.collection_id(),
                acp::nac::NodePermission::DocumentUpdate,
            )
            .await
            .map_err(crate::error::commit_query_error)?;
        self.validate_collection_for_write(&collection).await?;
        ensure_collection_is_active(&self.db, collection_name, &collection)?;
        crate::chunk::user_writes::ensure_user_writable(collection.schema())?;
        let mut chunk_plans = crate::chunk::sync::plan_chunks(
            collection.schema(),
            &doc,
            Some(&modified_fields),
            context.encryption(),
            self.db.options().cutters(),
        )?;
        let prepared_inputs = self.prepared_inputs.clone().unwrap_or_default();

        let doc_id = doc
            .id()
            .cloned()
            .ok_or_else(|| query::error::QueryError::execution("update requires a document ID"))?;
        let (doc_short_id, canonical_doc_id) = collection
            .require_doc_identity(&systemstore, &doc_id)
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
                    doc_short_id,
                    &mut doc,
                    &mut modified_fields,
                    self.update_run,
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
            doc.clear_write_preparation();
            return Ok(UpdateResult::new(doc, 0));
        }

        let (blockstore, headstore) = self.block_and_head_stores().await?;
        let stores = WriteStores {
            datastore: &datastore,
            systemstore: &systemstore,
            blockstore: &blockstore,
            headstore: &headstore,
            staged_downsamples: &staged_downsamples,
        };
        let sealed = crate::write::blob_cut::sealed_on_update(
            &collection,
            &doc,
            context,
            &blockstore,
            &headstore,
            DocRef::new(collection.resolved_root_id(), doc_short_id),
            &modified_fields,
        )
        .await?;
        let seals = crate::write::blob_cut::Seals::of(self.prepared_inputs.as_ref(), 0);
        crate::write::blob_cut::cut_blobs(&self.db, &collection, &mut doc, &sealed, seals).await?;
        let doc_id_text = canonical_doc_id.to_string();
        let target = update_pipeline::Target {
            collection_name,
            collection: &collection,
            doc_short_id,
            doc_id: &doc_id_text,
        };
        let heads =
            super::helpers::load_update_heads(&collection, &datastore, doc_short_id).await?;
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
            self.update_run,
            &prepared_inputs,
        )
        .await?;
        // With a memo the builder asks it for the keys, so they are minted
        // between attempts; only a batch over a lent transaction mints here.
        if self.prepared_inputs.is_none() {
            crate::write::prepare::prepare_keys_with_stores(
                &self.db,
                &mut doc,
                DocRef::new(collection.resolved_root_id(), doc_short_id),
                Some(&modified_fields),
                context.encryption(),
                Some((&blockstore, &headstore)),
                None,
            )
            .await?;
        }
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
            self.prepared_inputs.as_ref(),
            &cut_roots,
        )
        .await?;

        if let Some(doc_id) = doc.id() {
            self.register_update_callback(
                collection_name.to_string(),
                collection.collection_id().to_string(),
                doc_id.to_string(),
                doc_cid,
                doc_block.clone(),
                col_block_data.clone(),
                context,
            )
            .await?;
        }
        let derived = {
            let txn = self.shared_txn()?;
            self.chunk_writes(&txn, context)
                .sync_chunks(&canonical_doc_id.to_string(), &doc_block, chunk_plans)
                .await?
        };

        let fields_modified = modified_fields.len();
        doc.clear_write_preparation();
        let mut result = if doc_block.is_empty() {
            UpdateResult::new(doc, fields_modified)
        } else {
            UpdateResult::with_commit(doc, fields_modified, doc_cid, doc_block)
        };
        result.derived = derived;
        if let Some((col_cid, col_bytes)) = col_block_data {
            result.broadcast_cid = Some(col_cid);
            result.broadcast_block = Some(col_bytes);
        }
        Ok(result)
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
                    self.check_attempt_node_access(
                        context,
                        None,
                        acp::nac::NodePermission::DocumentDelete,
                    )
                    .await?;
                    return Err(error);
                }
            };
        self.check_attempt_node_access(
            context,
            Some(collection.collection_id()),
            acp::nac::NodePermission::DocumentDelete,
        )
        .await?;
        let datastore =
            crate::txn::bind_projection(datastore, context, self.prepared_inputs.as_ref());
        self.db
            .check_collection_access_in_txn(
                context,
                systemstore.sibling(storage::namespace::Namespace::Acpstore),
                collection.collection_id(),
                acp::nac::NodePermission::DocumentDelete,
            )
            .await
            .map_err(crate::error::commit_query_error)?;
        self.validate_collection_for_write(&collection).await?;
        ensure_collection_is_active(&self.db, collection_name, &collection)?;
        crate::chunk::user_writes::ensure_user_writable(collection.schema())?;

        let Some((doc_short_id, canonical_doc_id)) = collection
            .resolve_doc_identity(&systemstore, doc_id)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?
        else {
            return Ok(DeleteResult::new(doc_id.clone(), false));
        };

        let existed = collection
            .delete_with_indexes(&datastore, &canonical_doc_id, doc_short_id, &index_manager)
            .await
            .map_err(|error| crate::error::index_write_query_error("delete", error))?;

        if !existed {
            return Ok(DeleteResult::new(canonical_doc_id, existed));
        }
        crate::write::autocommit::helpers::archive_deleted_doc(
            self.db.document_acp(),
            &systemstore,
            &collection,
            &canonical_doc_id,
            context,
            acp::StagedCount::new(),
        )
        .await?;

        let collection_version_id = collection.version_id();
        let sign_config = context.signing();

        let (doc_cid, doc_block, col_block_data) = {
            let (blockstore, headstore) = self.block_and_head_stores().await?;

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
                    self.prepared_inputs.as_ref(),
                    None,
                    Some(&self.db.owed.requests),
                )
                .await
                .map_err(|error| {
                    error.into_query_error_in(&format!(
                        "failed to write delete block for collection {collection_name}"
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
            let composite_cid = block_result.cid;

            let col_block_data = write_branchable_collection_block(
                &self.db,
                collection_name,
                &collection,
                &blockstore,
                &headstore,
                composite_cid,
                doc_short_id,
                context,
                self.prepared_inputs.as_ref(),
            )
            .await?;

            (composite_cid, block_result.block, col_block_data)
        };

        {
            let txn = &*self.shared_txn()?;
            super::AutoCommitMutator::new(Arc::clone(&self.db)).register_deleted_doc_with_acp_as(
                context,
                txn,
                &collection,
                canonical_doc_id.to_string(),
            )?;
        }

        self.register_update_callback(
            collection_name.to_string(),
            collection.collection_id().to_string(),
            canonical_doc_id.to_string(),
            doc_cid,
            doc_block.clone(),
            col_block_data.clone(),
            context,
        )
        .await?;
        {
            let txn = self.shared_txn()?;
            let purged = self
                .chunk_writes(&txn, context)
                .delete_all(collection.schema(), &canonical_doc_id.to_string())
                .await?;
            register_purged_chunk_notices(
                &txn,
                self.db.event_bus(),
                purged
                    .iter()
                    .map(|chunk| {
                        PurgedChunkNotice::local(&chunk.collection, chunk.doc_id.to_string())
                    })
                    .collect(),
                doc_cid,
                doc_block.clone(),
                context.origin().map(str::to_owned),
            )
            .map_err(|e| {
                query::error::QueryError::execution(format!(
                    "failed to register chunk update callbacks: {}",
                    e
                ))
            })?;
        }

        let mut result = if doc_block.is_empty() {
            DeleteResult::new(canonical_doc_id, existed)
        } else {
            DeleteResult::with_commit(canonical_doc_id, existed, doc_cid, doc_block)
        };
        if let Some((col_cid, col_bytes)) = col_block_data {
            result.broadcast_cid = Some(col_cid);
            result.broadcast_block = Some(col_bytes);
        }
        Ok(result)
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
