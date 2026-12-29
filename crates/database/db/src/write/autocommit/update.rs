use super::*;
use events::{Message, Update};
use storage::corekv::OnCommit;

use crate::collection::value::same_register_field;
use crate::write::blob_cut::brings_bytes;
use crate::write::update as pipeline;
use crate::write::WriteStores;
use query::runner::DocFetcher;

struct UpdateRetryAttempt {
    db: Arc<DB>,
    collection_name: String,
    collection: Collection,
    expected: Option<Document>,
    expected_fields: Option<rapidhash::RapidHashSet<String>>,
    input: Document,
    modified_fields: rapidhash::RapidHashSet<String>,
    input_doc_id: DocID,
    canonical_doc_id: String,
    context: RequestContext,
    prepared_inputs: Option<query::prepared::PreparedInputMemo>,
    heads: super::base_heads::BaseHeads,
}

impl storage::corekv::RetryAttemptFn for UpdateRetryAttempt {
    fn run<'a>(
        &'a mut self,
        retry: &'a mut dyn storage::corekv::RetryTxn,
    ) -> storage::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            let mutator = AutoCommitMutator {
                db: Arc::clone(&self.db),
                prepared_inputs: self.prepared_inputs.clone(),
                creates: std::sync::atomic::AtomicU64::new(0),
            };
            match mutator.run_update_attempt(retry, self).await {
                Ok(value) => Ok(Box::new(value) as storage::corekv::RetryAttemptValue),
                Err(error) => Err(storage::corekv::RetryAttemptError::Abort(Box::new(error))),
            }
        })
    }
}

#[allow(clippy::type_complexity)]
impl AutoCommitMutator {
    pub(super) async fn update_with_resolved_inputs(
        &self,
        context: &RequestContext,
        collection_name: &str,
        expected: Option<Document>,
        doc: Document,
        fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        self.update_with_projected_resolved_inputs(
            context,
            collection_name,
            expected,
            None,
            doc,
            fields,
        )
        .await
    }

    pub(super) async fn update_with_projected_resolved_inputs(
        &self,
        context: &RequestContext,
        collection_name: &str,
        expected: Option<Document>,
        expected_fields: Option<rapidhash::RapidHashSet<String>>,
        doc: Document,
        fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        if self.prepared_inputs.is_some() {
            return self
                .update_impl(
                    context,
                    collection_name,
                    expected,
                    expected_fields,
                    doc,
                    fields,
                )
                .await;
        }
        let inputs = query::prepared::PreparedInputMemo::default();
        let mutator = Self {
            db: self.db.clone(),
            prepared_inputs: Some(inputs.clone()),
            creates: std::sync::atomic::AtomicU64::new(0),
        };
        loop {
            match mutator
                .update_impl(
                    context,
                    collection_name,
                    expected.clone(),
                    expected_fields.clone(),
                    doc.clone(),
                    fields.clone(),
                )
                .await
            {
                Err(query::error::QueryError::NeedsInput(request)) => {
                    inputs
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs_with_projection(
                                &self.db, context, &inputs, wave,
                            )
                        })
                        .await?;
                }
                result => return result,
            }
        }
    }

    pub(super) async fn update_impl(
        &self,
        context: &RequestContext,
        collection_name: &str,
        expected: Option<Document>,
        expected_fields: Option<rapidhash::RapidHashSet<String>>,
        mut doc: Document,
        modified_fields: rapidhash::RapidHashSet<String>,
    ) -> query::error::Result<UpdateResult> {
        let precheck_cid = self
            .db
            .get_collection(collection_name)
            .ok()
            .flatten()
            .map(|col| col.collection_id().to_owned());
        self.db
            .check_collection_or_node_access_as(
                context,
                precheck_cid.as_deref(),
                acp::nac::NodePermission::DocumentUpdate,
            )
            .await
            .map_err(|error| query::error::QueryError::permission_denied(error.to_string()))?;

        let (_collection_guard, collection) =
            self.guarded_collection(context, collection_name).await?;
        let input_doc_id = doc
            .id()
            .cloned()
            .ok_or_else(|| query::error::QueryError::execution("update requires a document ID"))?;

        // Resolve the canonical ID and the heads the update builds on, at one
        // snapshot. The retry closure repeats the document read and
        // stale-input comparison against each fresh engine snapshot.
        let (canonical, heads) =
            super::base_heads::BaseHeads::read_identified(&self.db, &collection, &input_doc_id)
                .await?;
        let canonical_doc_id = canonical.to_string();
        doc.set_id(canonical);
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
        crate::write::blob_cut::cut_blobs(&self.db, &collection, &mut doc, &sealed, seals, None)
            .await?;

        let attempt = UpdateRetryAttempt {
            db: Arc::clone(&self.db),
            collection_name: collection_name.to_string(),
            collection: collection.clone(),
            expected,
            expected_fields,
            input: doc,
            modified_fields,
            input_doc_id,
            canonical_doc_id,
            context: context.clone(),
            prepared_inputs: Some(self.prepared_inputs.clone().unwrap_or_default()),
            heads,
        };
        let result = self
            .db
            .store()
            .transact_retry(self.db.options().retry_options(), Box::new(attempt))
            .await;
        let (doc, fields_modified, commit) = match result {
            Ok(value) => *value
                .downcast::<UpdateAttemptOutput>()
                .map_err(|_| query::error::QueryError::execution("invalid update retry result"))?,
            Err(error) => match error.downcast_abort::<query::error::QueryError>() {
                Ok(error) => return Err(error),
                Err(error) => {
                    return Err(crate::error::commit_query_error(
                        crate::error::Error::Storage(error.into_storage()),
                    ));
                }
            },
        };

        let mut doc = doc;
        doc.clear_write_preparation();
        let Some((cid, block, col_data)) = commit else {
            return Ok(UpdateResult::new(doc, fields_modified));
        };
        if block.is_empty() {
            return Ok(UpdateResult::new(doc, fields_modified));
        }
        let mut result = UpdateResult::with_commit(doc, fields_modified, cid, block);
        if let Some((col_cid, col_bytes)) = col_data {
            result.broadcast_cid = Some(col_cid);
            result.broadcast_block = Some(col_bytes);
        }
        Ok(result)
    }

    async fn run_update_attempt(
        &self,
        retry: &mut dyn storage::corekv::RetryTxn,
        attempt: &UpdateRetryAttempt,
    ) -> query::error::Result<UpdateAttemptOutput> {
        // A compare-and-set that finds the document changed lost a race the
        // caller asked for: report it with the reason the engine gave.
        let lost = retry.previous_conflict();
        let lost_race = || {
            query::error::QueryError::transaction_conflict(
                lost.map_or(
                    storage::Error::TxnConflict,
                    storage::Error::TxnConflictDetails,
                )
                .to_string(),
            )
        };
        let io = retry
            .begin_attempt_io()
            .map_err(|error| crate::error::commit_query_error(error.into()))?;
        let basic_txn = datastore::BasicTxn::from_retry_attempt_io(io, 0, self.db.crdts().clone());
        let txn = self.db.new_db_txn(basic_txn);
        let collection = txn
            .load_collection_for_write_attempt(&attempt.collection_name, &attempt.collection)
            .await
            .map_err(crate::error::commit_query_error)?;
        self.db
            .check_collection_access_in_txn(
                &attempt.context,
                txn.acpstore().map_err(crate::error::commit_query_error)?,
                collection.collection_id(),
                acp::nac::NodePermission::DocumentUpdate,
            )
            .await
            .map_err(crate::error::commit_query_error)?;

        // The fresh read, stale-plan comparison, rebase, and writes all belong
        // to this attempt. A storage conflict therefore repeats the complete
        // decision against the next engine snapshot.
        // The parts this update decides on: those its plan compared and those
        // its writes decide on in this run.
        let run = query::update_parts::Run::after(lost.as_ref());
        let dependencies = super::selected::dependencies(
            &collection,
            run,
            &attempt.modified_fields,
            &attempt.input,
            attempt.expected_fields.as_ref(),
        );
        let projected = attempt.expected.is_none() || attempt.expected_fields.is_some();
        let fetcher = if projected {
            LensedDocFetcher::new_projected(
                Arc::clone(&self.db),
                txn,
                self.db.lens_store().clone(),
                dependencies.clone(),
            )
        } else {
            LensedDocFetcher::new(Arc::clone(&self.db), txn, self.db.lens_store().clone())
        };
        let docs = fetcher
            .get_by_ids(
                &attempt.collection_name,
                std::slice::from_ref(&attempt.canonical_doc_id),
            )
            .await?;
        let Some(mut current_doc) = docs.into_docs().into_iter().next() else {
            return Err(if attempt.expected.is_some() {
                lost_race()
            } else {
                query::error::QueryError::document_not_found(attempt.canonical_doc_id.clone())
            });
        };
        if let Some(expected) = &attempt.expected {
            let compared = attempt.expected_fields.is_some().then_some(&dependencies);
            if !super::selected::unchanged(expected, compared, &current_doc) {
                return Err(lost_race());
            }
        }
        // A field that already holds the written value needs no block: its
        // LWW priority would only re-assert the current state. Counter inputs
        // are deltas, an explicit encryption config re-keys every field, and a
        // downsample source records every write as a sample. Only a field this
        // attempt read is compared: that read is validated, so a concurrent
        // change of the field conflicts and the comparison runs again.
        let mut modified_fields = attempt.modified_fields.clone();
        let downsample_source = self
            .db
            .is_downsample_source(&attempt.collection_name)
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
        let unchanged_skips = attempt.context.encryption().is_none() && !downsample_source;
        if unchanged_skips {
            let mut brought_bytes = rapidhash::RapidHashSet::default();
            {
                let lent = fetcher.shared_txn()?;
                let systemstore = lent
                    .systemstore()
                    .map_err(crate::error::commit_query_error)?;
                for field in &modified_fields {
                    if attempt.input.pending_op(field).is_some()
                        || !same_register_field(&attempt.input, &current_doc, field)
                    {
                        continue;
                    }
                    if brings_bytes(
                        &systemstore,
                        &attempt.input,
                        &current_doc,
                        field,
                        &attempt.canonical_doc_id,
                    )
                    .await
                    .map_err(crate::error::commit_query_error)?
                    {
                        brought_bytes.insert(field.clone());
                    }
                }
            }
            modified_fields.retain(|field| {
                attempt.input.pending_op(field).is_some()
                    || (projected && !dependencies.contains(field))
                    || !same_register_field(&attempt.input, &current_doc, field)
                    || brought_bytes.contains(field)
            });
        }
        for field in &modified_fields {
            if let Some(op) = attempt.input.pending_op(field).cloned() {
                current_doc
                    .edit(field.clone(), op)
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
            } else if let Some(value) = attempt.input.get(field).cloned() {
                current_doc
                    .set(field.clone(), value)
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
            }
        }
        if let Some(prepared) = attempt.input.write_preparation().cloned() {
            current_doc.set_write_preparation(prepared);
        }
        let txn = fetcher.take_txn().await.ok_or_else(|| {
            query::error::QueryError::execution("update transaction already consumed")
        })?;
        drop(fetcher);
        if unchanged_skips && modified_fields.is_empty() {
            let datastore = crate::txn::bind_projection(
                txn.datastore().map_err(crate::error::commit_query_error)?,
                &attempt.context,
                attempt.prepared_inputs.as_ref(),
            );
            crate::document_projection::project_document(
                &datastore,
                &attempt.collection_name,
                &attempt.canonical_doc_id,
            )
            .await
            .map_err(|error| crate::error::index_write_query_error("update", error))?;
            drop(datastore);
            // Nothing to write; the attempt still commits its reads, so a
            // concurrent change of a compared field runs it again.
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(crate::error::commit_query_error)?;
            retry
                .finish_attempt_io(io, callbacks)
                .map_err(|error| crate::error::commit_query_error(error.into()))?;
            return Ok((current_doc, 0, None));
        }

        let datastore = txn.datastore().map_err(|error| {
            query::error::QueryError::execution(format!("failed to get datastore: {error}"))
        })?;
        let datastore = crate::txn::bind_projection(
            datastore,
            &attempt.context,
            attempt.prepared_inputs.as_ref(),
        );
        let systemstore = txn.systemstore().map_err(|error| {
            query::error::QueryError::execution(format!("failed to get systemstore: {error}"))
        })?;
        let blockstore = txn.blockstore().map_err(|error| {
            query::error::QueryError::execution(format!("failed to get blockstore: {error}"))
        })?;
        let headstore = txn.headstore().map_err(|error| {
            query::error::QueryError::execution(format!("failed to get headstore: {error}"))
        })?;

        let (doc_short_id, canonical_doc_id) = collection
            .require_doc_identity(&systemstore, &attempt.input_doc_id)
            .await
            .map_err(|error| match error {
                crate::error::Error::DocumentNotFound(id) => {
                    query::error::QueryError::document_not_found(id)
                }
                other => query::error::QueryError::execution(other.to_string()),
            })?;
        current_doc.set_id(canonical_doc_id.clone());
        for root in attempt.input.cut_roots() {
            current_doc.record_cut(*root);
        }
        for hold in attempt.input.cut_holds() {
            current_doc.hold_cut(hold.clone());
        }
        for claim in attempt.input.claims() {
            current_doc.record_claim(claim.clone());
        }
        let has_cut_pieces = modified_fields.iter().any(|field| {
            matches!(
                current_doc.get(field),
                Some(document::NormalValue::Blob(blob))
                    if matches!(blob.body(), defra_core::BlobBody::Pieces(_))
            )
        });
        if has_cut_pieces {
            let sealed = crate::write::blob_cut::sealed_on_update(
                &collection,
                &current_doc,
                &attempt.context,
                &blockstore,
                &headstore,
                crate::block::builder::DocRef::new(collection.resolved_root_id(), doc_short_id),
                &modified_fields,
            )
            .await?;
            let seals = crate::write::blob_cut::Seals::of(attempt.prepared_inputs.as_ref(), 0);
            crate::write::blob_cut::cut_blobs(
                &self.db,
                &collection,
                &mut current_doc,
                &sealed,
                seals,
                Some(&systemstore),
            )
            .await?;
        }
        let inputs = attempt.prepared_inputs.clone().unwrap_or_default();
        let index_manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|error| {
            query::error::QueryError::execution(format!("failed to create index manager: {error}"))
        })?;
        let index_manager = index_manager
            .over_collection(&collection)
            .with_vector_caches(self.db.vector_codes())
            .with_drains(Some(&self.db.owed.requests));
        let result: query::error::Result<(Document, usize, Cid, Bytes, Option<(Cid, Bytes)>)> =
            async {
                let stores = WriteStores {
                    datastore: &datastore,
                    systemstore: &systemstore,
                    blockstore: &blockstore,
                    headstore: &headstore,
                    staged_downsamples: &[],
                };
                let doc_id_text = canonical_doc_id.to_string();
                let target = pipeline::Target {
                    collection_name: &attempt.collection_name,
                    collection: &collection,
                    doc_short_id,
                    doc_id: &doc_id_text,
                };
                let heads = if collection.schema().is_dagless {
                    std::borrow::Cow::Owned(
                        super::helpers::load_update_heads(&collection, &datastore, doc_short_id)
                            .await?,
                    )
                } else {
                    attempt.heads.for_attempt(&headstore, doc_short_id).await?
                };
                pipeline::write_local(
                    &self.db,
                    &stores,
                    &target,
                    &mut current_doc,
                    &index_manager,
                    &mut modified_fields,
                    &heads,
                    run,
                    &inputs,
                )
                .await?;
                let cut_roots = current_doc.cut_roots().to_vec();
                let updated = pipeline::write_blocks(
                    &self.db,
                    &stores,
                    &target,
                    &mut current_doc,
                    &modified_fields,
                    heads.into_owned(),
                    &attempt.context,
                    attempt.prepared_inputs.as_ref(),
                    &cut_roots,
                )
                .await?;
                Ok((
                    current_doc,
                    modified_fields.len(),
                    updated.cid,
                    updated.block,
                    updated.collection_block,
                ))
            }
            .await;

        drop(datastore);
        drop(systemstore);
        drop(blockstore);
        drop(headstore);
        let (doc, fields_modified, cid, block, col_data) = match result {
            Ok(result) => result,
            Err(error) => {
                if let Err(discard_error) = txn.discard() {
                    warn!(error = %discard_error, "Failed to discard retry transaction after update error");
                }
                return Err(error);
            }
        };
        if let Some(bus) = self.db.event_bus().cloned() {
            let collection = collection.clone();
            let doc_id = canonical_doc_id.to_string();
            let block = block.clone();
            let col_data = col_data.clone();
            let origin = attempt.context.origin().map(str::to_owned);
            txn.on_commit(OnCommit::Ordered(Box::new(move || {
                let update = Update::new(
                    doc_id.clone(),
                    cid,
                    collection.collection_id().to_string(),
                    block,
                    false,
                    false,
                )
                .with_origin(origin.clone());
                bus.publish(Message::update(update));
                if let Some((col_cid, col_block)) = col_data {
                    bus.publish(Message::update(
                        Update::new_with_subject_doc_id(
                            String::new(),
                            doc_id,
                            col_cid,
                            collection.collection_id().to_string(),
                            col_block,
                            false,
                            false,
                        )
                        .with_origin(origin),
                    ));
                }
            })))
            .map_err(crate::error::commit_query_error)?;
        }
        let (io, callbacks) = txn
            .into_retry_attempt()
            .map_err(crate::error::commit_query_error)?;
        retry
            .finish_attempt_io(io, callbacks)
            .map_err(|error| crate::error::commit_query_error(error.into()))?;
        Ok((doc, fields_modified, Some((cid, block, col_data))))
    }
}

/// What an update attempt returns: the document, the count of fields it
/// modified, and its commit (`None` when it wrote nothing).
type UpdateAttemptOutput = (Document, usize, Option<(Cid, Bytes, Option<(Cid, Bytes)>)>);
