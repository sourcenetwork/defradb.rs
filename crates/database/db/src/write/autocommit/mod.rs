//! Auto-committing document mutator for non-transactional mutations.
//!
//! This mutator wraps a database and automatically creates and commits
//! a write transaction for each mutation operation. This enables mutations
//! without explicit transaction management while still providing proper
//! transactional semantics per operation.

mod base_heads;
pub mod batch;
mod create;
mod delete;
pub(crate) mod helpers;
mod one_op;
mod read;
mod selected;
pub mod update;

use async_trait::async_trait;
use bytes::Bytes;
use cid::Cid;
use document::{DocID, Document};
use query::mutator::{CreateResult, DeleteResult, DocMutator, MutationBatch, UpdateResult};
use std::sync::Arc;
use storage::corekv::{OnCommit, Store};
use tracing::warn;

use crate::block::builder::{write_collection_block_with_inputs, write_delete_block_with_inputs};
use crate::collection::Collection;
use crate::database::DB;
use crate::index::IndexManager;
use crate::read::lensed::fetcher::LensedDocFetcher;
use crate::txn::DbTxn;

/// Captured per-mutation commit data: the document block (cid + bytes) plus,
/// for branchable collections, the collection block (cid + bytes).
pub(super) type CommitArtifacts = (Cid, Bytes, Option<(Cid, Bytes)>);
use defra_core::RequestContext;

pub use batch::BatchMutator;

#[cfg(test)]
mod bearer_hook_tests;

/// Document mutator that auto-commits transactions for each operation.
///
/// This is useful for mutations that don't need explicit transaction control.
/// Each operation creates a new write transaction, performs the mutation,
/// and commits (or discards on error).
///
/// # Transaction Semantics
///
/// Each mutation is atomic: it either succeeds entirely or fails without
/// partial changes. However, multiple mutations are NOT atomic with respect
/// to each other - if you need multiple operations to be atomic, use
/// `DbDocMutator` with explicit transaction management instead.
pub struct AutoCommitMutator {
    pub(super) db: Arc<DB>,
    pub(super) prepared_inputs: Option<query::prepared::PreparedInputMemo>,
    /// Creates this attempt has made: the ordinal that names a create's
    /// short ID in the memo.
    pub(super) creates: std::sync::atomic::AtomicU64,
}

impl AutoCommitMutator {
    /// Create a new auto-committing mutator wrapping the given database.
    pub fn new(db: Arc<DB>) -> Self {
        Self {
            db,
            prepared_inputs: None,
            creates: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(crate) fn with_prepared_inputs_value(
        &self,
        inputs: query::prepared::PreparedInputMemo,
    ) -> Self {
        Self {
            db: self.db.clone(),
            prepared_inputs: Some(inputs),
            creates: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn set_document_acp(&self, acp: Arc<dyn acp::DocumentACP>) {
        self.db.set_document_acp(acp);
    }

    async fn new_mutation_txn(&self) -> query::error::Result<DbTxn> {
        self.db.new_txn(false).await.map_err(|error| {
            query::error::QueryError::execution(format!("failed to create txn: {error}"))
        })
    }

    /// [`Self::register_created_doc_with_acp_as`] in [`RequestContext::ambient`].
    #[cfg(test)]
    pub(super) fn register_created_doc_with_acp(
        &self,
        txn: &crate::txn::DbTxn,
        collection: &Collection,
        doc_id: String,
    ) -> query::error::Result<()> {
        self.register_created_doc_with_acp_as(&RequestContext::ambient(), txn, collection, doc_id)
    }

    pub(super) fn register_created_doc_with_acp_as(
        &self,
        context: &RequestContext,
        txn: &crate::txn::DbTxn,
        collection: &Collection,
        doc_id: String,
    ) -> query::error::Result<()> {
        let Some(policy) = collection.schema().policy.as_ref() else {
            return Ok(());
        };
        let Some(creator_did) = context.creator() else {
            return Ok(());
        };
        let Some(acp) = self.db.document_acp().cloned() else {
            return Ok(());
        };
        if acp.supports_transactions() {
            return Ok(());
        }
        let creator = identity::Did::new(creator_did).map_err(|error| {
            query::error::QueryError::execution(format!("invalid mutation creator DID: {error}"))
        })?;

        let request_bearer_token = context.bearer_token_for(creator.as_str());
        txn.owe_acp_registration(acp::CommitRegistration::new(
            acp,
            creator,
            request_bearer_token,
            policy.id.clone(),
            policy.resource_name.clone(),
            doc_id,
        ))
        .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    /// [`Self::register_deleted_doc_with_acp_as`] in [`RequestContext::ambient`].
    #[cfg(test)]
    pub(super) fn register_deleted_doc_with_acp(
        &self,
        txn: &crate::txn::DbTxn,
        collection: &Collection,
        doc_id: String,
    ) -> query::error::Result<()> {
        self.register_deleted_doc_with_acp_as(&RequestContext::ambient(), txn, collection, doc_id)
    }

    pub(super) fn register_deleted_doc_with_acp_as(
        &self,
        context: &RequestContext,
        txn: &crate::txn::DbTxn,
        collection: &Collection,
        doc_id: String,
    ) -> query::error::Result<()> {
        let Some(policy) = collection.schema().policy.as_ref() else {
            return Ok(());
        };
        let Some(acp) = self.db.document_acp().cloned() else {
            return Ok(());
        };
        if acp.supports_transactions() || acp.unregistered_documents_are_public() {
            return Ok(());
        }

        let policy_id = policy.id.clone();
        let resource_name = policy.resource_name.clone();
        let creator = context.creator().map(str::to_owned);
        let request_bearer_token = creator
            .as_deref()
            .and_then(|creator| context.bearer_token_for(creator));
        txn.on_commit(OnCommit::OrderedAsync(Box::new(move || {
            Box::pin(async move {
                acp::with_request_bearer(&acp, creator, request_bearer_token, |acp| async move {
                    acp.unregister_doc_object(&policy_id, &resource_name, &doc_id)
                        .await
                        .map_err(|error| {
                            format!("failed to unregister ACP document {doc_id}: {error}")
                        })
                })
                .await
            })
        })))
        .map_err(|error| query::error::QueryError::execution(error.to_string()))
    }

    pub async fn new_batch_components(
        &self,
    ) -> crate::Result<(Arc<BatchMutator>, Arc<LensedDocFetcher>)> {
        self.new_batch_components_query()
            .await
            .map_err(crate::Error::QueryBoundary)
    }

    pub(crate) async fn new_batch_components_query(
        &self,
    ) -> query::error::Result<(Arc<BatchMutator>, Arc<LensedDocFetcher>)> {
        let txn = Arc::new(self.new_mutation_txn().await?);
        let acp_registration_projection = txn.acp_registration_projection();
        let fetcher = Arc::new(LensedDocFetcher::lent(
            self.db.clone(),
            &txn,
            self.db.lens_store().clone(),
            Default::default(),
        ));
        let batch = Arc::new(BatchMutator::new_with_prepared_inputs(
            self.db.clone(),
            txn,
            self.prepared_inputs.clone(),
            acp_registration_projection,
        ));
        Ok((batch, fetcher))
    }

    pub(crate) fn new_retryable_batch_controller(&self) -> Arc<BatchMutator> {
        Arc::new(BatchMutator::new_retry_controller(
            self.db.clone(),
            self.prepared_inputs.clone(),
        ))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocMutator for AutoCommitMutator {
    fn crdts(&self) -> crdt::Crdts {
        self.db.crdts().clone()
    }

    fn engine_retries_batches(&self) -> bool {
        true
    }

    fn supports_projected_updates(&self) -> bool {
        true
    }

    fn with_prepared_inputs(
        &self,
        inputs: query::prepared::PreparedInputMemo,
    ) -> Option<Arc<dyn DocMutator>> {
        Some(Arc::new(Self {
            db: self.db.clone(),
            prepared_inputs: Some(inputs),
            creates: std::sync::atomic::AtomicU64::new(0),
        }))
    }

    fn requires_write_preparation(&self) -> bool {
        self.requires_write_preparation_as(&RequestContext::ambient())
    }

    fn requires_write_preparation_as(&self, context: &RequestContext) -> bool {
        let embedding = self.db.options().embedding_config();
        self.db.kms().is_some()
            || !embedding.url.is_empty()
            || !embedding.model.is_empty()
            || context.signing().is_some()
    }

    async fn resolve_prepared_input(
        &self,
        request: &query::prepared::PreparedInputRequest,
    ) -> query::error::Result<std::sync::Arc<[u8]>> {
        self.resolve_prepared_input_as(&RequestContext::ambient(), request)
            .await
    }

    async fn resolve_prepared_input_as(
        &self,
        context: &RequestContext,
        request: &query::prepared::PreparedInputRequest,
    ) -> query::error::Result<std::sync::Arc<[u8]>> {
        crate::write::prepare::resolve_input(&self.db, context, request).await
    }

    async fn resolve_prepared_inputs(
        &self,
        requests: Vec<query::prepared::PreparedInputRequest>,
    ) -> query::error::Result<Vec<std::sync::Arc<[u8]>>> {
        self.resolve_prepared_inputs_as(&RequestContext::ambient(), requests)
            .await
    }

    async fn resolve_prepared_inputs_as(
        &self,
        context: &RequestContext,
        requests: Vec<query::prepared::PreparedInputRequest>,
    ) -> query::error::Result<Vec<std::sync::Arc<[u8]>>> {
        match &self.prepared_inputs {
            Some(inputs) => {
                crate::write::prepare::resolve_inputs_with_projection(
                    &self.db, context, inputs, requests,
                )
                .await
            }
            None => crate::write::prepare::resolve_inputs(&self.db, context, requests).await,
        }
    }

    async fn prepared_embedding_request(
        &self,
        collection_name: &str,
        field_name: &str,
        doc: &document::Document,
    ) -> query::error::Result<Option<query::prepared::PreparedInputRequest>> {
        let collection = self.get_collection_or_err(collection_name)?;
        let Some(embedding) = collection
            .schema()
            .vector_embeddings
            .iter()
            .find(|embedding| embedding.field_name == field_name)
        else {
            return Ok(None);
        };
        crate::search::embedding::prepared_embedding_request(
            embedding,
            doc,
            &self.db.options().embedding_config(),
        )
        .map(Some)
        .map_err(query::error::QueryError::execution)
    }

    async fn chunk_embedding_requests(
        &self,
        collection_name: &str,
        docs: &[Document],
    ) -> query::error::Result<Vec<query::prepared::PreparedInputRequest>> {
        let collection = self.get_collection_or_err(collection_name)?;
        crate::chunk::sync::embedding_requests(&self.db, collection.schema(), docs)
    }

    async fn prepare_write(
        &self,
        collection_name: &str,
        doc: Document,
        modified_fields: Option<rapidhash::RapidHashSet<String>>,
        encryption: Option<defra_core::encryption::EncryptionConfig>,
    ) -> query::error::Result<Document> {
        self.prepare_write_as(
            &RequestContext::ambient().or_encryption(encryption),
            collection_name,
            doc,
            modified_fields,
        )
        .await
    }

    async fn prepare_write_as(
        &self,
        context: &RequestContext,
        collection_name: &str,
        doc: Document,
        modified_fields: Option<rapidhash::RapidHashSet<String>>,
    ) -> query::error::Result<Document> {
        self.prepare_request_write(context, collection_name, doc, modified_fields)
            .await
    }

    async fn prepare_creates_as(
        &self,
        context: &RequestContext,
        collection_name: &str,
        docs: Vec<Document>,
    ) -> query::error::Result<Vec<Document>> {
        let collection = self.get_collection_or_err(collection_name)?;
        crate::search::embedding::prefetch_embeddings(
            self.db.remote_inputs().embeddings(),
            &collection.schema().vector_embeddings,
            &docs,
            &self.db.options().embedding_config(),
        )
        .await;
        if context
            .signing()
            .is_some_and(|signing| signing.remote_signer.is_some())
        {
            return self
                .prepare_remote_create_batch(context, &collection, docs)
                .await;
        }
        query::mutator::prepare_each(self, context, collection_name, docs).await
    }

    fn set_document_acp(&self, acp: Arc<dyn acp::DocumentACP>) {
        AutoCommitMutator::set_document_acp(self, acp);
    }

    fn manages_external_acp_hooks(&self) -> bool {
        true
    }

    async fn begin_batch(&self) -> query::error::Result<Option<MutationBatch>> {
        let batch = self.new_retryable_batch_controller();
        let controller: Arc<dyn query::mutator::MutationBatchController> = batch;
        Ok(Some(MutationBatch::new_retryable(controller)))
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
        doc: Document,
    ) -> query::error::Result<CreateResult> {
        if let one_op::Route::Batch = self.chunk_route(collection_name)? {
            let mut docs = vec![doc];
            self.seed_creates(context, collection_name, &mut docs)
                .await?;
            let collection = self.collection_for(context, collection_name).await?;
            crate::write::blob_claim::claim_each(
                &self.db,
                &collection,
                &mut docs,
                context,
                self.prepared_inputs.as_ref(),
            )
            .await?;
            for doc in &mut docs {
                let sealed = crate::write::blob_cut::sealed_on_create(&collection, doc, context);
                let seals = crate::write::blob_cut::Seals::of(self.prepared_inputs.as_ref(), 0);
                crate::write::blob_cut::cut_blobs(&self.db, &collection, doc, &sealed, seals, None)
                    .await?;
            }
            let mut results: Vec<CreateResult> = self
                .in_batch(
                    context,
                    one_op::CreateWork {
                        context: context.clone(),
                        collection_name: collection_name.to_string(),
                        docs,
                    },
                )
                .await?;
            return results
                .pop()
                .ok_or_else(|| query::error::QueryError::execution("create returned no result"));
        }
        self.create_with_resolved_inputs(context, collection_name, doc)
            .await
    }

    async fn create_many(
        &self,
        collection_name: &str,
        docs: Vec<Document>,
    ) -> query::error::Result<Vec<CreateResult>> {
        self.create_many_as(&RequestContext::ambient(), collection_name, docs)
            .await
    }

    async fn create_many_as(
        &self,
        context: &RequestContext,
        collection_name: &str,
        docs: Vec<Document>,
    ) -> query::error::Result<Vec<CreateResult>> {
        if let one_op::Route::Batch = self.chunk_route(collection_name)? {
            let mut docs = docs;
            self.seed_creates(context, collection_name, &mut docs)
                .await?;
            let collection = self.collection_for(context, collection_name).await?;
            crate::write::blob_claim::claim_each(
                &self.db,
                &collection,
                &mut docs,
                context,
                self.prepared_inputs.as_ref(),
            )
            .await?;
            for doc in &mut docs {
                let sealed = crate::write::blob_cut::sealed_on_create(&collection, doc, context);
                let seals = crate::write::blob_cut::Seals::of(self.prepared_inputs.as_ref(), 0);
                crate::write::blob_cut::cut_blobs(&self.db, &collection, doc, &sealed, seals, None)
                    .await?;
            }
            return self
                .in_batch(
                    context,
                    one_op::CreateWork {
                        context: context.clone(),
                        collection_name: collection_name.to_string(),
                        docs,
                    },
                )
                .await;
        }
        self.create_many_with_resolved_inputs(context, collection_name, docs)
            .await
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
        modified_fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        if let one_op::Route::Batch = self.chunk_route(collection_name)? {
            let collection = self.collection_for(context, collection_name).await?;
            crate::write::blob_claim::claim_blobs(
                &self.db,
                &collection,
                &mut doc,
                context,
                Some(&modified_fields),
                self.prepared_inputs.as_ref(),
            )
            .await?;
            let sealed = crate::write::blob_cut::sealed_on_stored_update(
                &self.db,
                &collection,
                &doc,
                context,
                &modified_fields,
            )
            .await?;
            let seals = crate::write::blob_cut::Seals::of(self.prepared_inputs.as_ref(), 0);
            crate::write::blob_cut::cut_blobs(
                &self.db,
                &collection,
                &mut doc,
                &sealed,
                seals,
                None,
            )
            .await?;
            return self
                .in_batch(
                    context,
                    one_op::UpdateWork {
                        context: context.clone(),
                        collection_name: collection_name.to_string(),
                        doc,
                        modified_fields,
                        expected: None,
                        expected_fields: None,
                    },
                )
                .await;
        }
        self.update_with_resolved_inputs(context, collection_name, None, doc, modified_fields)
            .await
    }

    async fn update_if_unchanged(
        &self,
        collection_name: &str,
        expected: Document,
        doc: Document,
        modified_fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        self.update_if_unchanged_as(
            &RequestContext::ambient(),
            collection_name,
            expected,
            doc,
            modified_fields,
        )
        .await
    }

    async fn update_if_unchanged_as(
        &self,
        context: &RequestContext,
        collection_name: &str,
        expected: Document,
        mut doc: Document,
        modified_fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        if let one_op::Route::Batch = self.chunk_route(collection_name)? {
            let collection = self.collection_for(context, collection_name).await?;
            crate::write::blob_claim::claim_blobs(
                &self.db,
                &collection,
                &mut doc,
                context,
                Some(&modified_fields),
                self.prepared_inputs.as_ref(),
            )
            .await?;
            let sealed = crate::write::blob_cut::sealed_on_stored_update(
                &self.db,
                &collection,
                &doc,
                context,
                &modified_fields,
            )
            .await?;
            let seals = crate::write::blob_cut::Seals::of(self.prepared_inputs.as_ref(), 0);
            crate::write::blob_cut::cut_blobs(
                &self.db,
                &collection,
                &mut doc,
                &sealed,
                seals,
                None,
            )
            .await?;
            return self
                .in_batch(
                    context,
                    one_op::UpdateWork {
                        context: context.clone(),
                        collection_name: collection_name.to_string(),
                        doc,
                        modified_fields,
                        expected: Some(expected),
                        expected_fields: None,
                    },
                )
                .await;
        }
        self.update_with_resolved_inputs(
            context,
            collection_name,
            Some(expected),
            doc,
            modified_fields,
        )
        .await
    }

    async fn update_if_fields_unchanged(
        &self,
        collection_name: &str,
        expected: Document,
        expected_fields: rapidhash::RapidHashSet<String>,
        doc: Document,
        modified_fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        self.update_if_fields_unchanged_as(
            &RequestContext::ambient(),
            collection_name,
            expected,
            expected_fields,
            doc,
            modified_fields,
        )
        .await
    }

    async fn update_if_fields_unchanged_as(
        &self,
        context: &RequestContext,
        collection_name: &str,
        expected: Document,
        expected_fields: rapidhash::RapidHashSet<String>,
        mut doc: Document,
        modified_fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        if let one_op::Route::Batch = self.chunk_route(collection_name)? {
            let collection = self.collection_for(context, collection_name).await?;
            crate::write::blob_claim::claim_blobs(
                &self.db,
                &collection,
                &mut doc,
                context,
                Some(&modified_fields),
                self.prepared_inputs.as_ref(),
            )
            .await?;
            let sealed = crate::write::blob_cut::sealed_on_stored_update(
                &self.db,
                &collection,
                &doc,
                context,
                &modified_fields,
            )
            .await?;
            let seals = crate::write::blob_cut::Seals::of(self.prepared_inputs.as_ref(), 0);
            crate::write::blob_cut::cut_blobs(
                &self.db,
                &collection,
                &mut doc,
                &sealed,
                seals,
                None,
            )
            .await?;
            return self
                .in_batch(
                    context,
                    one_op::UpdateWork {
                        context: context.clone(),
                        collection_name: collection_name.to_string(),
                        doc,
                        modified_fields,
                        expected: Some(expected),
                        expected_fields: Some(expected_fields),
                    },
                )
                .await;
        }
        self.update_with_projected_resolved_inputs(
            context,
            collection_name,
            Some(expected),
            Some(expected_fields),
            doc,
            modified_fields,
        )
        .await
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
        if let one_op::Route::Batch = self.chunk_route(collection_name)? {
            let mut results: Vec<DeleteResult> = self
                .in_batch(
                    context,
                    one_op::DeleteWork {
                        context: context.clone(),
                        collection_name: collection_name.to_string(),
                        doc_ids: vec![doc_id.clone()],
                    },
                )
                .await?;
            return results
                .pop()
                .ok_or_else(|| query::error::QueryError::execution("delete returned no result"));
        }
        self.delete_with_resolved_inputs(context, collection_name, doc_id)
            .await
    }

    async fn exists(&self, collection_name: &str, doc_id: &DocID) -> query::error::Result<bool> {
        self.exists_impl(collection_name, doc_id, false).await
    }

    async fn get_for_update(
        &self,
        collection_name: &str,
        doc_id: &DocID,
    ) -> query::error::Result<Option<Document>> {
        self.get_for_update_impl(collection_name, doc_id).await
    }

    async fn is_deleted(
        &self,
        collection_name: &str,
        doc_id: &DocID,
    ) -> query::error::Result<bool> {
        self.exists_impl(collection_name, doc_id, true).await
    }
}
