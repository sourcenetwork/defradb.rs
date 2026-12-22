use super::composite::{CompositeMergeContext, CompositeMergeState};
use super::*;
use crate::collection::value::same_register_field;
use crate::merge::replica::ReplicaStep;

/// Marker byte indicating a document is deleted (matches Go's DeletedObjectMarker).
const DELETED_MARKER: u8 = 0x01;

/// Build the deletion marker key: /del/{collection_id}/{doc_short_id}
fn build_deleted_key(collection_id: &str, doc_short_id: u64) -> Vec<u8> {
    storage::keys::deleted_doc_key(collection_id, doc_short_id)
}

impl DbMergeHandler {
    /// Record, in the genesis merge's transaction, what the node owes or
    /// waits for on a replicated document it was planned to register or
    /// adopt ([`ReplicaStep`]). Transaction-supporting providers do not
    /// record replica steps here.
    async fn record_replica(
        &self,
        systemstore: &NamespaceView,
        context: &CompositeMergeContext<'_, '_>,
        collection: &CollectionVersion,
    ) -> std::result::Result<(), MergeError> {
        let (Some(provider), Some(policy)) = (self.db.document_acp(), collection.policy.as_ref())
        else {
            return Ok(());
        };
        if provider.supports_transactions() {
            return Ok(());
        }
        let acpstore = systemstore.sibling(storage::namespace::Namespace::Acpstore);
        let recorded = match &context.replica {
            ReplicaStep::Register {
                creator,
                registrant,
                grants,
            } => {
                provider
                    .stage_replica_unit(
                        &acpstore,
                        &acp::ReplicaUnit {
                            policy_id: &policy.id,
                            resource: &policy.resource_name,
                            doc_id: context.doc_id_str,
                            creator,
                            registrant,
                            grants,
                        },
                    )
                    .await
            }
            ReplicaStep::Adopt { creator } => {
                provider
                    .adopt_replica(
                        &acpstore,
                        &policy.id,
                        &policy.resource_name,
                        context.doc_id_str,
                        creator,
                    )
                    .await
            }
            ReplicaStep::Gate | ReplicaStep::AfterGenesis => Ok(()),
        };
        recorded.map_err(|error| {
            MergeError::MergeFailed(format!("replicated document registration: {error}"))
        })
    }

    pub(crate) async fn persist_merged_document(
        &self,
        datastore: &mut NamespaceView,
        systemstore: &NamespaceView,
        context: &CompositeMergeContext<'_, '_>,
        state: &mut CompositeMergeState,
    ) -> std::result::Result<Option<MergeOutcome>, MergeError> {
        let collection = context.collection.as_ref().ok_or_else(|| {
            MergeError::MissingMetadata(format!(
                "Collection not found for collection_version_id: {}",
                context.payload.collection_version_id
            ))
        })?;

        let (active_version, stored_definition) = collection
            .validate_write_definition_read(datastore, false)
            .await
            .map_err(MergeError::Database)?;
        if self
            .composite_merge_hook()
            .is_some_and(|hook| hook.supports_transactions())
        {
            if let Some(outcome) = self
                .check_protected_update(
                    context.cid,
                    context.block,
                    context.payload,
                    context.doc_id_str,
                    collection.schema(),
                    Some(systemstore.sibling(storage::namespace::Namespace::Acpstore)),
                    context.metadata.is_restore,
                )
                .await?
            {
                return Ok(Some(outcome.into_outcome()));
            }
        }
        state.is_branchable = collection.schema().is_branchable;

        if context.payload.status == 2 {
            if collection.schema().chunk_of.is_some() {
                let chunk_id = DocID::from_string(context.doc_id_str)
                    .map_err(|e| MergeError::MergeFailed(format!("Invalid doc_id: {}", e)))?;
                use crate::chunk::peer_delete::DeleteVerdict;
                match crate::chunk::peer_delete::delete_verdict(
                    &self.db,
                    datastore,
                    systemstore,
                    collection,
                    context.doc_short_id,
                    &chunk_id,
                )
                .await
                .map_err(MergeError::Database)?
                {
                    DeleteVerdict::Merge => {}
                    DeleteVerdict::Wait(reason) => {
                        return Ok(Some(MergeOutcome::retryable_skip(reason)));
                    }
                    DeleteVerdict::Drop(reason) => {
                        return Err(MergeError::DroppedChunk(reason.to_string()));
                    }
                }
            }
            self.handle_deletion(datastore, context, collection).await?;
            if !collection.schema().chunked_fields.is_empty() {
                let removed = crate::chunk::rebuild::remove_all(
                    &self.db,
                    datastore,
                    systemstore,
                    collection,
                    context.doc_id_str,
                )
                .await?;
                state.rebuilt_chunks.extend(removed);
            }
            return Ok(None);
        }

        let is_genesis_block = context.block.heads.as_deref().is_none_or(<[Cid]>::is_empty);
        if state.field_values.is_empty() && !state.parked_fields && !is_genesis_block {
            return Ok(None);
        }

        let doc_id = DocID::from_string(context.doc_id_str)
            .map_err(|e| MergeError::MergeFailed(format!("Invalid doc_id: {}", e)))?;

        let (mut doc, old_doc) = match state
            .reads
            .document(collection, datastore, context.doc_short_id, &doc_id)
            .await
        {
            Ok(Some(existing)) => {
                let old = existing.clone();
                (existing, Some(old))
            }
            Err(error) => return Err(MergeError::Database(error)),
            Ok(None) => {
                let mut new_doc = Document::new(collection.schema_arc());
                new_doc.set_id(doc_id.clone());
                (new_doc, None)
            }
        };

        doc.set_collection_version_id(&context.payload.collection_version_id);
        if state.active_result {
            doc.set_collection_version_id(collection.version_id());
        }
        for (field_name, value) in &state.field_values {
            doc.set_unchecked(field_name.clone(), value.clone());
        }
        for (field_name, op) in &state.field_ops {
            doc.edit(field_name.clone(), op.clone())
                .map_err(|e| MergeError::MergeFailed(e.to_string()))?;
        }
        if collection.schema().chunk_of.is_some() {
            let encrypted = state.is_encrypted(context.block);
            let first_block = context.block.heads.as_deref().is_none_or(<[Cid]>::is_empty);
            crate::chunk::guard::check_chunk_merge(old_doc.as_ref(), &doc, encrypted, first_block)
                .map_err(|reason| MergeError::ChunkRejected(reason.to_string()))?;
            if !encrypted && first_block && context.block.signature.is_none() {
                let has_id_parts = [
                    schema::CHUNK_SOURCE_ID_FIELD,
                    schema::CHUNK_SOURCE_CID_FIELD,
                    schema::CHUNK_HASH_FIELD,
                ]
                .iter()
                .all(|field| matches!(doc.get(field), Some(NormalValue::String(_))));
                if !has_id_parts && !collection.schema().vector_embeddings.is_empty() {
                    return Err(MergeError::ChunkRejected(
                        "a chunk with embeddings must carry _sourceID, sourceCID, and hash".into(),
                    ));
                }
                if has_id_parts {
                    let exact_version =
                        if context.payload.collection_version_id == collection.version_id() {
                            collection.schema().clone()
                        } else {
                            self.exact_collection_version(
                                &context.payload.collection_version_id,
                                Some(systemstore),
                            )
                            .await?
                            .filter(|version| !version.is_placeholder)
                            .ok_or_else(|| {
                                MergeError::MissingMetadata(format!(
                                    "collection version {} for chunk genesis is not stored locally",
                                    context.payload.collection_version_id
                                ))
                            })?
                        };
                    let expected = crate::chunk::id::of_document(&exact_version, &doc)
                        .map_err(|error| MergeError::ChunkRejected(error.to_string()))?
                        .to_string();
                    if context.doc_id_str != expected {
                        return Err(MergeError::ChunkRejected(format!(
                            "chunk DocID '{}' does not match expected '{expected}'",
                            context.doc_id_str
                        )));
                    }
                }
            }
            if old_doc.is_none() || first_block {
                self.check_chunk_signer(datastore, systemstore, context, collection, &doc)
                    .await?;
            }
            // Encrypted and embedded chunks only come from their writer, so they are kept.
            if old_doc.is_none() && !encrypted && collection.schema().vector_embeddings.is_empty() {
                if let Some(reason) = crate::chunk::peer_create::create_is_stale(
                    &self.db,
                    datastore,
                    systemstore,
                    collection,
                    &doc,
                )
                .await
                .map_err(MergeError::Database)?
                {
                    return Err(MergeError::DroppedChunk(reason.to_string()));
                }
            }
        }

        let known_fields: rapidhash::RapidHashSet<&str> = collection
            .schema()
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect();
        let all_field_names: Vec<String> = doc.field_names().map(|name| name.to_string()).collect();
        for field_name in &all_field_names {
            if !known_fields.contains(field_name.as_str()) {
                doc.remove(field_name);
            }
        }

        // @immutable enforcement happens in process_linked_field_blocks (phase 1),
        // BEFORE any field block is persisted, so a rejected block leaves no
        // partial write.

        let priorities = (!state.active_result).then_some(&state.field_priorities);
        collection
            .save_with_datastore_priorities(datastore, &doc, context.doc_short_id, priorities)
            .await
            .map_err(MergeError::Database)?;
        state.reads.wrote_document();

        // A merged write onto a logically-deleted document must not touch the
        // indexes: the document is dead, and indexing it re-mints exactly the
        // stale unique entry that blocks the value forever (source-inc/gents#700's
        // out-of-order create-after-delete arrival). Go skips index sync when
        // the merged doc reads back absent for the same reason.
        let deleted_marker_key =
            build_deleted_key(collection.collection_id(), context.doc_short_id);
        let doc_is_tombstoned = datastore
            .has(&deleted_marker_key)
            .await
            .map_err(|e| MergeError::Database(crate::error::Error::from(e)))?;

        if is_genesis_block && !doc_is_tombstoned {
            if let (Some(provider), Some(policy)) =
                (self.db.document_acp(), collection.schema().policy.as_ref())
            {
                let acpstore = systemstore.sibling(storage::namespace::Namespace::Acpstore);
                if context.block.states_no_owner() {
                    if self
                        .verify_block_signature_merge(context.cid, context.block, &[])
                        .await?
                        .is_some()
                    {
                        // The genesis says, under the signature verified
                        // above, that the document has no owner: nobody is
                        // registered, and a provider in Vera mode records
                        // the statement with the block.
                        provider
                            .record_unowned(
                                &acpstore,
                                &policy.id,
                                &policy.resource_name,
                                context.doc_id_str,
                            )
                            .await
                            .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
                    }
                } else if let Some(scoped) = provider.bind_transaction(acpstore) {
                    let registered = scoped
                        .is_doc_registered(&policy.id, &policy.resource_name, context.doc_id_str)
                        .await
                        .map_err(|error| {
                            MergeError::MergeFailed(format!(
                                "ACP registration lookup failed: {error}"
                            ))
                        })?;
                    if !registered {
                        if let Some(signer) = self
                            .verify_block_signature_merge(context.cid, context.block, &[])
                            .await?
                        {
                            // A local provider registers every signed protected
                            // genesis's signer as owner in this transaction. A
                            // host opt-in still decides the initial reader. A CAR
                            // restore keeps the backup's relationships instead.
                            let access = crate::document_projection::genesis_read_access(
                                datastore,
                                collection.name(),
                                &policy.id,
                                &policy.resource_name,
                            )
                            .map_err(MergeError::Database)?;
                            let local_default = provider.supports_transactions()
                                && !provider.is_foreign_policy(&policy.id);
                            if access.is_some() || local_default {
                                let signer = identity::Did::new(signer)
                                    .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
                                // A public opt-in names everyone whether or not
                                // the genesis carries an Immutable block; an
                                // addressed one names nobody without it. A restore
                                // restores readers from the backup's relationships.
                                let reader = if context.metadata.is_restore {
                                    None
                                } else {
                                    state.genesis_reader.take().or_else(|| {
                                        super::genesis_access::genesis_reader(
                                            access,
                                            |_| None,
                                            None,
                                        )
                                    })
                                };
                                super::genesis_access::register_signed_genesis(
                                    &*scoped,
                                    &signer,
                                    &policy.id,
                                    &policy.resource_name,
                                    context.doc_id_str,
                                    reader.as_ref(),
                                )
                                .await
                                .map_err(MergeError::SignedGenesisRegistration)?;
                            }
                        }
                    }
                }
            }
        }

        if old_doc.is_none() && !doc_is_tombstoned {
            if is_genesis_block {
                self.record_replica(systemstore, context, collection.schema())
                    .await?;
            }

            crate::event::arrivals::record(
                systemstore,
                collection.resolved_root_id(),
                context.doc_id_str,
            )
            .await
            .map_err(MergeError::Database)?;
        }

        // Even if every incoming field lost, materializing the winners can
        // repair a legacy document. A register-only rewrite is not an update.
        let visible_repair = || {
            use crdt::FieldCrdt;
            let Some(old) = &old_doc else {
                return false;
            };
            state.field_priorities.iter().any(|(name, order)| {
                if same_register_field(old, &doc, name) {
                    return false;
                }
                // A field block can arrive before its composite. A different
                // vote belongs to that later composite, not to this replay.
                // Only a new spelling of the prior vote is a repair here.
                let (Some(value), Some(raw), Some(field)) = (
                    old.get(name),
                    order.raw_value.as_deref(),
                    collection.schema().field_by_name(name),
                ) else {
                    return false;
                };
                field.crdt_type == schema::CType::LwwRegister
                    && crdt::field::LwwField
                        .state(field, order.priority, value)
                        .is_ok_and(|prior| prior.value == raw)
            })
        };
        // A parked field lands later, with no merge of its own.
        // Another node's first block of a stored chunk names no head, yet its
        // vector can change here, so that one is an update too.
        let heads = context.block.heads.as_deref();
        let first_block = heads.is_none_or(<[Cid]>::is_empty);
        let onto_a_stored_chunk = old_doc.is_some() && collection.schema().chunk_of.is_some();
        // On a cold handler an ancestor can be the first block to repair
        // an existing document. A real create has no prior value to repair.
        let report_update = (!first_block || onto_a_stored_chunk)
            && (state.any_field_stands || state.parked_fields);
        if !doc_is_tombstoned && (report_update || visible_repair()) {
            crate::event::updates::record(
                systemstore,
                collection.resolved_root_id(),
                context.doc_id_str,
                context.doc_short_id,
                &context.cid.to_string(),
            )
            .await
            .map_err(MergeError::Database)?;
        }

        let short_id = collection.resolved_root_id();
        let index_manager =
            IndexManager::from_collection(short_id, collection.schema(), collection.crdts()).map(
                |manager| {
                    manager
                        .over_collection(collection)
                        .with_drains(Some(&self.db.owed.requests))
                        .for_replicated_writes()
                },
            );
        match index_manager {
            Ok(index_manager) if !doc_is_tombstoned => {
                // Merge-path index maintenance resolves live unique conflicts
                // deterministically (smallest public DocID wins) instead of
                // failing: a CRDT merge cannot preserve cross-replica
                // uniqueness, and failing here wedges the document's entire
                // forward history in permanent retry on both replicas (#1111).
                // Both documents persist; the index converges to the same
                // winner everywhere.
                let index_result = match state.indexed_before.as_ref().unwrap_or(&old_doc) {
                    Some(old_doc) => {
                        index_manager
                            .on_document_update_merge(
                                datastore,
                                systemstore,
                                old_doc,
                                &doc,
                                context.doc_short_id,
                                collection.schema(),
                            )
                            .await
                    }
                    None => {
                        index_manager
                            .on_document_create_merge(
                                datastore,
                                systemstore,
                                &doc,
                                context.doc_short_id,
                                collection.schema(),
                            )
                            .await
                    }
                };
                let index_result = index_result.map(|conflicts| {
                    state.unique_conflicts.extend(conflicts);
                });
                if let Err(e) = index_result {
                    // The merge variants above already resolve the common live
                    // unique-conflict case deterministically without erroring.
                    // What still surfaces `UniqueConstraintViolation` here are
                    // the degenerate arms (non-Unique index type mismatch,
                    // empty collection_id, `conflicting_doc_id` returning
                    // None) — internal index-state inconsistency, not a
                    // transient storage failure. Classify and reject rather
                    // than retrying forever.
                    if e.is_unique_constraint_violation() {
                        return Err(MergeError::UniqueConstraintViolation(e.to_string()));
                    }
                    let message = if context.mode.is_standalone() {
                        "Failed to update indexes after merge"
                    } else {
                        "Failed to update indexes after batch merge"
                    };
                    return Err(MergeError::MergeFailed(format!("{message}: {e}")));
                }
            }
            Ok(_) => {
                tracing::info!(
                    doc_id = %context.doc_id_str,
                    collection = %collection.name(),
                    "skipping index maintenance for merge onto a tombstoned document"
                );
            }
            Err(e) => {
                // Previously swallowed silently, skipping ALL index maintenance
                // with no trace — enforcement disappeared invisibly (#1111).
                tracing::error!(
                    doc_id = %context.doc_id_str,
                    collection = %collection.name(),
                    error = %e,
                    "index manager could not be built from the collection schema; \
                     skipping index maintenance for this merge"
                );
            }
        }
        // The version the document is stored at, which `collection` (resolved
        // through the cache to the active collection) may not name.
        if !doc_is_tombstoned
            && active_version
                != doc
                    .collection_version_id()
                    .unwrap_or(&context.payload.collection_version_id)
            && !state.reads.owes_reindex(collection.collection_id())
        {
            // Boxed so the rare path does not grow every merge's future.
            let owed = Box::pin(self.owe_reindex_off_active_version(
                systemstore,
                collection,
                &active_version,
                &stored_definition,
            ))
            .await?;
            if owed {
                state.reads.owed_reindex(collection.collection_id());
            }
        }

        if !doc_is_tombstoned && !collection.schema().chunked_fields.is_empty() {
            let encrypted = state.is_encrypted(context.block);
            state.chunked_parent = Some((doc.clone(), encrypted));
        }

        if let Some(enc_key) = self.se_enc_key() {
            if let Err(e) = se_merge::generate_merge_artifacts(
                datastore,
                collection.schema(),
                context.doc_id_str,
                &state.field_values,
                enc_key,
                None,
            )
            .await
            {
                let message = if context.mode.is_standalone() {
                    "Failed to generate SE artifacts after merge"
                } else {
                    "Failed to generate SE artifacts after batch merge"
                };
                tracing::warn!(
                    doc_id = %context.doc_id_str,
                    error = %e,
                    "{message}"
                );
            }
        }

        if context.mode.is_standalone() {
            tracing::info!(
                doc_id = %context.doc_id_str,
                collection = %collection.name(),
                fields_count = state.field_values.len(),
                any_applied = state.any_field_applied,
                "Document stored for queries"
            );
        }

        crate::document_projection::project_document(
            datastore,
            collection.name(),
            context.doc_id_str,
        )
        .await
        .map_err(MergeError::Database)?;
        Ok(None)
    }

    /// Makes a merged parent's chunks follow its text, once its heads are written.
    pub(crate) async fn reconcile_chunks(
        &self,
        datastore: &NamespaceView,
        systemstore: &NamespaceView,
        headstore: &NamespaceView,
        context: &CompositeMergeContext<'_, '_>,
        state: &mut CompositeMergeState,
    ) -> std::result::Result<(), MergeError> {
        let (Some((doc, encrypted)), Some(collection)) =
            (state.chunked_parent.take(), context.collection.as_ref())
        else {
            return Ok(());
        };
        let commits: Vec<(String, Cid)> = context
            .block
            .links
            .iter()
            .flatten()
            .filter(|link| {
                state.linked_field_cids.contains(&link.link)
                    && collection.schema().chunked_field(&link.name).is_some()
            })
            .map(|link| (link.name.clone(), link.link))
            .collect();
        if commits.is_empty() {
            return Ok(());
        }
        let heads = state
            .reads
            .heads(headstore, context.doc_short_id)
            .await
            .map_err(|e| MergeError::Storage(e.to_string()))?;
        let rebuilt = crate::chunk::rebuild::reconcile(
            &self.db,
            datastore,
            systemstore,
            crate::chunk::rebuild::MergedParent {
                collection,
                doc_short_id: context.doc_short_id,
                doc_id: context.doc_id_str,
                doc: &doc,
                commits: &commits,
                heads,
                encrypted,
            },
        )
        .await?;
        state.rebuilt_chunks.extend(rebuilt);
        Ok(())
    }

    pub(crate) async fn handle_deletion(
        &self,
        datastore: &NamespaceView,
        context: &CompositeMergeContext<'_, '_>,
        collection: &Collection,
    ) -> std::result::Result<(), MergeError> {
        if let Ok(doc_id) = DocID::from_string(context.doc_id_str) {
            if let Ok(Some(old_doc)) = collection
                .get_with_datastore(datastore, context.doc_short_id, &doc_id)
                .await
            {
                collection
                    .release_series(datastore, &old_doc)
                    .await
                    .map_err(MergeError::Database)?;
                let short_id = collection.resolved_root_id();
                if let Ok(index_manager) =
                    IndexManager::from_collection(short_id, collection.schema(), collection.crdts())
                        .map(|manager| {
                            manager
                                .over_collection(collection)
                                .with_drains(Some(&self.db.owed.requests))
                                .for_replicated_writes()
                        })
                {
                    if let Err(e) = index_manager
                        .on_document_delete(
                            datastore,
                            &old_doc,
                            context.doc_short_id,
                            collection.schema(),
                        )
                        .await
                    {
                        let message = if context.mode.is_standalone() {
                            "Failed to delete indexes after merge"
                        } else {
                            "Failed to delete indexes after batch merge"
                        };
                        return Err(MergeError::MergeFailed(format!("{message}: {e}")));
                    }
                }
            }
        }

        // The document's ACP object stays, as on a local delete: it still
        // decides who reads the history this node keeps.
        let deleted_key = build_deleted_key(collection.collection_id(), context.doc_short_id);
        datastore
            .set(&deleted_key, &[DELETED_MARKER])
            .await
            .map_err(|e| MergeError::Database(crate::error::Error::from(e)))?;

        crate::document_projection::project_document(
            datastore,
            collection.name(),
            context.doc_id_str,
        )
        .await
        .map_err(MergeError::Database)?;

        if context.mode.is_standalone() {
            tracing::info!(
                doc_id = %context.doc_id_str,
                collection = %collection.name(),
                "Deletion marker set after P2P merge"
            );
        }

        Ok(())
    }
}
