//! A peer's chunk of a protected parent is an update to that parent: its
//! signer must be allowed to update the parent. `proofs/tla/ChunkSigner.tla`
//! checks this.

use super::composite::{CompositeMergeContext, CompositeMergePreparation};
use super::protected_update::Refusal;
use super::*;
use crate::merge::governance::{Deferral, WaitKey};
use schema::CHUNK_SOURCE_ID_FIELD;

/// The status a chunk is judged with: an update of its parent.
const UPDATE_STATUS: u8 = 1;

/// The composite frame a chunk merge prepares.
pub(super) struct ChunkFrame<'a, 'b> {
    pub(super) cid: &'a Cid,
    pub(super) block: &'a Block,
    pub(super) payload: &'a defra_core::block::CompositeDeltaPayload,
    pub(super) metadata: &'a BlockMetadata<'b>,
    pub(super) doc_id: &'a str,
}

impl DbMergeHandler {
    /// Refuses, in the merge's transaction, a peer's new chunk whose parent is
    /// protected, unless the parent has arrived or is deleted here and the
    /// chunk's signer may update it. A provider that cannot join the
    /// transaction judges the signer before it, in
    /// [`prepare_chunk_merge`](Self::prepare_chunk_merge).
    pub(crate) async fn check_chunk_signer(
        &self,
        datastore: &NamespaceView,
        systemstore: &NamespaceView,
        context: &CompositeMergeContext<'_, '_>,
        chunks: &Collection,
        chunk: &Document,
    ) -> std::result::Result<(), MergeError> {
        // An encrypted chunk this node can read has its parent decrypted into
        // the document. A chunk it cannot read has its fields skipped, so its
        // merge stores none and does not get here; a chunk that names no
        // parent shows nothing.
        let Some(parent_id) = chunk
            .get(CHUNK_SOURCE_ID_FIELD)
            .and_then(NormalValue::as_str)
            .map(str::to_owned)
        else {
            return Ok(());
        };
        let Some(hook) = self
            .composite_merge_hook()
            .filter(|hook| hook.guards_protected_updates())
        else {
            return Ok(());
        };
        let Some(parent) = crate::chunk::access::parent_collection(&self.db, chunks.schema())
            .map_err(MergeError::Database)?
        else {
            return Err(MergeError::MergeFailed(
                "the chunk's parent collection is not known here".into(),
            ));
        };
        if parent.schema().policy.is_none() {
            return Ok(());
        }
        match parent_state(datastore, systemstore, &parent, &parent_id).await? {
            ParentState::Missing => {
                return Err(MergeError::MergeFailed(
                    "the chunk's parent has not arrived".into(),
                ))
            }
            // A deleted parent shows no chunk, so its chunks decide nothing.
            ParentState::Deleted => return Ok(()),
            ParentState::Live if !hook.supports_transactions() => return Ok(()),
            ParentState::Live => {}
        }
        let view = systemstore.sibling(storage::namespace::Namespace::Acpstore);
        let refusal = self
            .check_signed_update(
                context.cid,
                context.block,
                UPDATE_STATUS,
                &parent_id,
                parent.schema(),
                Some(view),
            )
            .await?;
        match refusal.map(Refusal::into_outcome) {
            None => Ok(()),
            Some(MergeOutcome::Rejected { reason }) => Err(signer_refused(&reason)),
            Some(outcome) => Err(MergeError::MergeFailed(format!(
                "the chunk's parent update check did not pass: {outcome:?}"
            ))),
        }
    }

    /// Before its transaction opens, a peer's new chunk of a protected parent
    /// that has not arrived waits for it, indexed under the parent's DocID so
    /// the parent's first merge re-drives it. A provider that cannot join the
    /// transaction judges the chunk's signer here. The parent is the one the
    /// chunk's first block names, decrypted when the chunk is encrypted.
    pub(super) async fn prepare_chunk_merge(
        &self,
        frame: ChunkFrame<'_, '_>,
        chunks: &CollectionVersion,
    ) -> std::result::Result<Option<CompositeMergePreparation>, MergeError> {
        let ChunkFrame {
            cid,
            block,
            payload,
            metadata,
            doc_id,
        } = frame;
        if chunks.chunk_of.is_none() {
            return Ok(None);
        }
        let mut is_late_old_gen = false;
        if payload.collection_version_id != chunks.version_id {
            let relation = self
                .classify_chunk_version_snapshot(chunks, &payload.collection_version_id)
                .await?;
            match relation {
                crate::chunk::replace_late::ChunkVersionRelation::Active => {}
                crate::chunk::replace_late::ChunkVersionRelation::FutureOrUnrelated => {
                    let awaited = WaitKey::CollectionVersion(payload.collection_version_id.clone());
                    self.index_deferred(
                        cid,
                        doc_id,
                        metadata,
                        Deferral::Awaiting(vec![awaited.clone()]),
                    );
                    // Re-check in case the exact version OR a newer generation
                    // (e.g. V2 over V1) activated concurrently before indexing.
                    if let Some(active) = self.db.find_collection_by_id(&chunks.collection_id)? {
                        if self
                            .classify_chunk_version_snapshot(
                                active.schema(),
                                &payload.collection_version_id,
                            )
                            .await?
                            != crate::chunk::replace_late::ChunkVersionRelation::FutureOrUnrelated
                        {
                            self.deferred.release([awaited]);
                        }
                    }
                    return Ok(Some(CompositeMergePreparation::Complete(
                        MergeOutcome::retryable_skip(
                            "chunk belongs to an unactivated embedding generation",
                        ),
                    )));
                }
                crate::chunk::replace_late::ChunkVersionRelation::OlderGeneration => {
                    is_late_old_gen = payload.status != 2;
                }
            }
        }
        let genesis = block.heads.as_deref().is_none_or(<[Cid]>::is_empty);
        if payload.status == 2 {
            return Ok(None);
        }
        if !genesis && !is_late_old_gen {
            // A later block names no parent of its own: the chunk's first block does.
            let judged = self.composite_merge_hook().is_some_and(|hook| {
                hook.guards_protected_updates() && !hook.supports_transactions()
            });
            if !judged {
                return Ok(None);
            }
            let Some(parent) = crate::chunk::access::parent_collection(&self.db, chunks)
                .map_err(MergeError::Database)?
            else {
                return Ok(None);
            };
            let first = self.first_chunk_block(block).await?;
            return self
                .prepare_chunk_signer_before_txn(cid, block, &first, &parent, metadata, doc_id)
                .await;
        }
        let Some(parent) = crate::chunk::access::parent_collection(&self.db, chunks)
            .map_err(MergeError::Database)?
        else {
            return Ok(None);
        };
        if is_late_old_gen {
            // Encrypted late old-generation chunks cannot be re-embedded by a
            // peer and are dropped cleanly inside `replace_late_old_gen_chunk`.
            // Skip `linked_parent` before attempting decryption so a node
            // without the DEK does not return `NeedsDecryptionKey` and retry.
            if self.is_encrypted_chunk_source(block).await? {
                return Ok(None);
            }
            if let Some(parent_id) = self.linked_parent(block, metadata).await? {
                if !self.parent_held(&parent, &parent_id).await? {
                    let awaited = WaitKey::Document(parent_id.clone());
                    self.index_deferred(
                        cid,
                        doc_id,
                        metadata,
                        Deferral::Awaiting(vec![awaited.clone()]),
                    );
                    if self.parent_held(&parent, &parent_id).await? {
                        self.deferred.release([awaited]);
                    }
                    return Ok(Some(CompositeMergePreparation::Complete(
                        MergeOutcome::retryable_skip(
                            "late old-generation chunk waits for its parent",
                        ),
                    )));
                }
            }
        }
        self.prepare_chunk_signer_before_txn(cid, block, block, &parent, metadata, doc_id)
            .await
    }

    /// Before its transaction opens: a chunk of a protected parent that has not
    /// arrived waits for it, indexed under the parent's DocID so the parent's
    /// first merge re-drives it. A provider that cannot join the transaction
    /// has the signer of `block` judged here, as an update of `parent`, whose
    /// ID `names_parent` gives.
    async fn prepare_chunk_signer_before_txn(
        &self,
        cid: &Cid,
        block: &Block,
        names_parent: &Block,
        parent: &Collection,
        metadata: &BlockMetadata<'_>,
        doc_id: &str,
    ) -> std::result::Result<Option<CompositeMergePreparation>, MergeError> {
        let Some(hook) = self
            .composite_merge_hook()
            .filter(|hook| hook.guards_protected_updates())
        else {
            return Ok(None);
        };
        let Some(policy) = parent.schema().policy.as_ref() else {
            return Ok(None);
        };
        let Some(parent_id) = self.linked_parent(names_parent, metadata).await? else {
            return Ok(None);
        };
        if !self.parent_held(parent, &parent_id).await? {
            let awaited = WaitKey::Document(parent_id.clone());
            self.index_deferred(
                cid,
                doc_id,
                metadata,
                Deferral::Awaiting(vec![awaited.clone()]),
            );
            // The parent may have merged, and released its waiters, before
            // the chunk was indexed: then the chunk re-drives itself.
            if self.parent_held(parent, &parent_id).await? {
                self.deferred.release([awaited]);
            }
            return Ok(Some(CompositeMergePreparation::Complete(
                MergeOutcome::retryable_skip("the chunk's parent has not arrived"),
            )));
        }
        if hook.supports_transactions() {
            return Ok(None);
        }
        let refusal = self
            .check_signed_update(cid, block, UPDATE_STATUS, &parent_id, parent.schema(), None)
            .await?;
        let worded = |outcome| match outcome {
            MergeOutcome::Rejected { reason } => MergeOutcome::Rejected {
                reason: signer_refused(&reason).to_string(),
            },
            other => other,
        };
        Ok(refusal.map(|refusal| match refusal {
            Refusal::Outcome(outcome) => CompositeMergePreparation::Complete(worded(outcome)),
            Refusal::Parked(outcome) => CompositeMergePreparation::Deferred {
                outcome: worded(outcome),
                awaiting: Deferral::Parked {
                    object: WaitKey::acp_object(&policy.id, &policy.resource_name, &parent_id),
                    refused: *cid,
                },
            },
        }))
    }

    /// The first block of the chunk's history: the one that names its parent.
    async fn first_chunk_block(&self, block: &Block) -> std::result::Result<Block, MergeError> {
        let mut first = block.clone();
        while let Some(previous) = first.heads.as_deref().and_then(<[Cid]>::first).copied() {
            first = self.cached_block(&previous).await?;
        }
        // `linked_parent` reads a missing parent field as no parent, and that would pass.
        for link in first.links.iter().flatten() {
            if link.name == CHUNK_SOURCE_ID_FIELD {
                self.cached_block(&link.link).await?;
            }
        }
        Ok(first)
    }

    /// Snapshot classification of a chunk block's version against the active
    /// chunk collection version before opening a write transaction.
    async fn classify_chunk_version_snapshot(
        &self,
        active_schema: &CollectionVersion,
        block_version_id: &str,
    ) -> std::result::Result<crate::chunk::replace_late::ChunkVersionRelation, MergeError> {
        if block_version_id == active_schema.version_id {
            return Ok(crate::chunk::replace_late::ChunkVersionRelation::Active);
        }
        let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
        let systemstore = txn.systemstore().map_err(MergeError::Database)?;
        let relation = crate::chunk::replace_late::classify_chunk_version(
            &systemstore,
            active_schema,
            block_version_id,
        )
        .await;
        drop(systemstore);
        txn.force_discard().map_err(MergeError::Database)?;
        relation.map_err(MergeError::Database)
    }

    /// Whether this node holds the parent, live or deleted, in a snapshot read
    /// that only decides whether the chunk waits: the merge's transaction
    /// checks again.
    async fn parent_held(
        &self,
        parent: &Collection,
        parent_id: &str,
    ) -> std::result::Result<bool, MergeError> {
        let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
        let state = parent_state(
            &txn.datastore().map_err(MergeError::Database)?,
            &txn.systemstore().map_err(MergeError::Database)?,
            parent,
            parent_id,
        )
        .await;
        txn.force_discard().map_err(MergeError::Database)?;
        Ok(!matches!(state?, ParentState::Missing))
    }

    /// Whether `block` itself or its `_sourceID` field block is encrypted.
    async fn is_encrypted_chunk_source(
        &self,
        block: &Block,
    ) -> std::result::Result<bool, MergeError> {
        if block.encryption.is_some() {
            return Ok(true);
        }
        for link in block.links.iter().flatten() {
            if link.name != CHUNK_SOURCE_ID_FIELD {
                continue;
            }
            let Some(data) = self
                .blockstore
                .get(&link.link)
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?
            else {
                return Ok(false);
            };
            let linked = Block::from_dag_cbor(&data)
                .map_err(|error| MergeError::BlockDecode(error.to_string()))?;
            if linked.encryption.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The parent a chunk's first block names in its parent field, decrypting
    /// that field when it is encrypted: the merge has not decoded it yet.
    async fn linked_parent(
        &self,
        block: &Block,
        metadata: &BlockMetadata<'_>,
    ) -> std::result::Result<Option<String>, MergeError> {
        for link in block.links.iter().flatten() {
            if link.name != CHUNK_SOURCE_ID_FIELD {
                continue;
            }
            let Some(data) = self
                .cached_block_bytes(&link.link)
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?
            else {
                return Ok(None);
            };
            let mut linked = Block::from_dag_cbor(&data)
                .map_err(|error| MergeError::BlockDecode(error.to_string()))?;
            if let Some(encryption) = linked.encryption {
                let Some(data) = linked.delta.field_data_mut() else {
                    return Ok(None);
                };
                *data = self
                    .decrypt_block_data(data, Some(&encryption), Some(metadata))
                    .await?;
            }
            let mut fields = crate::replication_filter::FieldValues::default();
            crate::replication_filter::add_field_values(&mut fields, &linked);
            return Ok(match fields.remove(CHUNK_SOURCE_ID_FIELD) {
                Some(ciborium::Value::Text(parent)) => Some(parent),
                _ => None,
            });
        }
        Ok(None)
    }
}

/// What this node holds of a chunk's parent.
enum ParentState {
    Missing,
    Deleted,
    Live,
}

/// A merge can map the parent's ID before it stores the parent, so a parent
/// only mapped is missing.
async fn parent_state(
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    parent: &Collection,
    parent_id: &str,
) -> std::result::Result<ParentState, MergeError> {
    let Some(parent_ref) = crate::docid::map::get_doc_ref(systemstore, parent_id)
        .await
        .map_err(MergeError::Database)?
    else {
        return Ok(ParentState::Missing);
    };
    if parent
        .is_deleted(datastore, parent_ref.doc_short_id)
        .await
        .map_err(MergeError::Database)?
    {
        return Ok(ParentState::Deleted);
    }
    let stored = parent
        .read_hint(datastore, parent_ref.doc_short_id)
        .await
        .map_err(MergeError::Database)?
        .is_some();
    Ok(if stored {
        ParentState::Live
    } else {
        ParentState::Missing
    })
}

/// One wording for a refused signer, whether it was judged before the transaction or in it.
fn signer_refused(reason: &str) -> MergeError {
    MergeError::ChunkRejected(format!("its signer may not update its parent: {reason}"))
}
