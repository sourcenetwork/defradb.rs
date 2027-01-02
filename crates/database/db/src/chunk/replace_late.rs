//! Merge-path version classification and late old-generation chunk replacement.
//!
//! When a peer that has not yet switched embeddings writes a chunk under an
//! older generation and replicates it to a node already on a newer generation,
//! the receiving node replaces that chunk under its active generation on arrival
//! — preparing the new vector outside any regolith transaction via
//! `PreparedInputMemo` — without storing the superseded-generation chunk.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;

use blockstore::Blockstore as _;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::Block;
use defra_core::cid_encoding::CidText;
use defra_core::merge::{BlockMetadata, MergeOutcome};
use defra_core::RequestContext;
use document::{DocID, NormalValue};
use events::{Message, Update};
use kovan_queue::seg_queue::SegQueue;
use query::error::QueryError;
use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use rapidhash::RapidHashSet;
use schema::{
    CollectionVersion, CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD,
    CHUNK_TEXT_FIELD,
};
use storage::corekv::{IterOptions, Key};
use storage::keys::blockstore::ToMergeIndexKey;
use storage::keys::doc_id_index::DocRef;
use storage::keys::peerstore::ReplicatorKey;
use storage::namespace::Namespace;
use storage::stores::Peerstore;

use crate::block::builder::{build_document_blocks, insert_computed_blocks, BuildError};
use crate::chunk::hash::text_hash;
use crate::chunk::peer_delete::{parent_state, ParentState};
use crate::chunk::sync::{remove, remove_superseded, ChunkCollection};
use crate::collection::Collection;
use crate::definition::patch::embedding_switch::{build_replacement_chunk, check_dimensions};
use crate::error::Result as DbResult;
use crate::event::emission::{FollowedParent, TxnBroadcastEvent};
use crate::index::IndexManager;
use crate::merge::governance::{Deferral, WaitKey};
use crate::merge::merge_handler::{
    CidSet, DbMergeHandler, MergeError, OrderedBroadcast, PendingFieldBlockFinalization,
    PendingMergeEvent, PendingPostCommitAction,
};
use crate::write::autocommit::helpers::{register_created_doc, write_local_create};

/// Relationship of an incoming chunk block's schema version to the active
/// chunk collection version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChunkVersionRelation {
    /// Block was created under the currently active version.
    Active,
    /// Block belongs to a strict ancestor of the active switched version.
    OlderGeneration,
    /// Block belongs to a newer, unactivated, or unrelated version.
    FutureOrUnrelated,
}

/// Classifies `block_version_id` against `active_schema` by walking
/// `previous_version` links in `systemstore` and comparing `embedding_generation`.
///
/// An ancestor version that shares `active_schema.embedding_generation` (for
/// example, across a non-switch schema patch with `None == None` or
/// `Some(g) == Some(g)`) belongs to the active generation (`Active`), not
/// `OlderGeneration` or `FutureOrUnrelated`.
pub(crate) async fn classify_chunk_version(
    systemstore: &NamespaceView,
    active_schema: &CollectionVersion,
    block_version_id: &str,
) -> DbResult<ChunkVersionRelation> {
    if block_version_id == active_schema.version_id {
        return Ok(ChunkVersionRelation::Active);
    }
    let Some(mut prev_id) = active_schema
        .previous_version
        .as_ref()
        .map(|prev| prev.source_collection_id.clone())
    else {
        return Ok(ChunkVersionRelation::FutureOrUnrelated);
    };
    let mut visited = RapidHashSet::default();
    visited.insert(active_schema.version_id.clone());
    let mut budget = workers::Budget::new(32);
    while visited.insert(prev_id.clone()) {
        budget.spend(1).await;
        let Some(prev_schema) =
            crate::definition::loader::get_collection_by_version_id(systemstore, &prev_id).await?
        else {
            return Ok(ChunkVersionRelation::FutureOrUnrelated);
        };
        let matched_generation =
            prev_schema.embedding_generation == active_schema.embedding_generation;
        if prev_id == block_version_id {
            return Ok(if matched_generation {
                ChunkVersionRelation::Active
            } else {
                ChunkVersionRelation::OlderGeneration
            });
        }
        match prev_schema.previous_version {
            Some(next) if !next.source_collection_id.is_empty() => {
                prev_id = next.source_collection_id;
            }
            _ => return Ok(ChunkVersionRelation::FutureOrUnrelated),
        }
    }
    Ok(ChunkVersionRelation::FutureOrUnrelated)
}

/// Decoded provenance fields from an incoming late old-generation chunk block.
struct LateChunkFields {
    parent_id: String,
    source_cid: String,
    text: String,
    hash: String,
    filtered_fields: crate::replication_filter::FieldValues,
    linked_field_cids: Vec<Cid>,
    linked_signature_cids: Vec<Cid>,
}

/// Result of reading a late old-generation chunk block's linked fields.
enum LateChunkRead {
    Plain(LateChunkFields),
    Encrypted,
}

impl DbMergeHandler {
    /// Replaces a late old-generation chunk create block on arrival under the
    /// active embedding generation, committing the active-generation chunk and
    /// marking the old-generation composite CID merged without storing it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn replace_late_old_gen_chunk(
        &self,
        datastore: &NamespaceView,
        headstore: &NamespaceView,
        systemstore: &NamespaceView,
        cid: &Cid,
        block: &Block,
        metadata: &BlockMetadata<'_>,
        collection: &Collection,
        batch_merged: &CidSet,
        pending_events: &SegQueue<PendingMergeEvent>,
        pending_post_commit_actions: &SegQueue<PendingPostCommitAction>,
        pending_field_block_finalizations: &SegQueue<PendingFieldBlockFinalization>,
    ) -> Result<MergeOutcome, MergeError> {
        // Validate collection definition read so a concurrent schema switch aborts cleanly.
        let _ = collection
            .validate_write_definition_read(datastore, false)
            .await
            .map_err(MergeError::Database)?;

        let fields = match self.read_late_chunk_fields(block).await? {
            LateChunkRead::Encrypted => {
                return Err(MergeError::DroppedChunk(
                    "late old-generation chunk for protected or encrypted parent waits for writer's active-generation replacement"
                        .into(),
                ));
            }
            LateChunkRead::Plain(fields) => fields,
        };
        if text_hash(&fields.text) != fields.hash {
            return Err(MergeError::ChunkRejected(
                "a chunk's hash does not match its text".into(),
            ));
        }

        // Verify signer against protected parent when applicable.
        let mut parent_protected = false;
        if let Some(parent_col) =
            crate::chunk::access::parent_collection(&self.db, collection.schema())
                .map_err(MergeError::Database)?
        {
            parent_protected =
                parent_col.schema().policy.is_some() || parent_col.schema().policy_cid.is_some();
            if parent_col.schema().policy.is_some()
                && self.composite_merge_hook().is_some_and(|hook| {
                    hook.guards_protected_updates() && hook.supports_transactions()
                })
            {
                let view = systemstore.sibling(Namespace::Acpstore);
                if let Some(refusal) = self
                    .check_signed_update(
                        cid,
                        block,
                        1,
                        &fields.parent_id,
                        parent_col.schema(),
                        Some(view),
                    )
                    .await?
                {
                    let outcome = refusal.into_outcome();
                    return match outcome {
                        MergeOutcome::Rejected { reason } => Err(MergeError::ChunkRejected(
                            format!("its signer may not update its parent: {reason}"),
                        )),
                        other => Ok(other),
                    };
                }
            }
        }

        // Protected (signed) and encrypted chunks derive CID-based DocIDs and
        // require the writer's signing or KMS authority, so a switched peer
        // never forges an unsigned or unauthenticated replacement for them.
        // Drop the superseded old-generation block without storing it; the
        // writer replicates its signed/encrypted active-generation chunk when
        // it activates the new generation.
        if parent_protected || block.signature.is_some() {
            return Err(MergeError::DroppedChunk(
                "late old-generation chunk for protected or encrypted parent waits for writer's active-generation replacement"
                    .into(),
            ));
        }

        let source_merged = crate::chunk::source::is_merged(
            systemstore,
            &fields.parent_id,
            &fields.source_cid,
            None,
        )
        .await
        .map_err(MergeError::Database)?;

        match parent_state(
            &self.db,
            datastore,
            systemstore,
            collection,
            &fields.parent_id,
            &fields.hash,
        )
        .await
        .map_err(MergeError::Database)?
        {
            ParentState::Deleted => {
                return Err(MergeError::DroppedChunk(
                    "late old-generation chunk's parent is deleted".into(),
                ));
            }
            ParentState::UnknownCollection | ParentState::NotArrived => {
                let awaited = WaitKey::Document(fields.parent_id.clone());
                self.index_deferred(
                    cid,
                    metadata.doc_id.unwrap_or_default(),
                    metadata,
                    Deferral::Awaiting(vec![awaited.clone()]),
                );
                // The parent may merge before this chunk is indexed: then nothing re-drives it.
                let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
                let arrived_now = {
                    let fresh_datastore = txn.datastore().map_err(MergeError::Database)?;
                    let fresh_systemstore = txn.systemstore().map_err(MergeError::Database)?;
                    parent_state(
                        &self.db,
                        &fresh_datastore,
                        &fresh_systemstore,
                        collection,
                        &fields.parent_id,
                        &fields.hash,
                    )
                    .await
                    .map_err(MergeError::Database)?
                };
                let _ = txn.force_discard();
                if !matches!(
                    arrived_now,
                    ParentState::UnknownCollection | ParentState::NotArrived
                ) {
                    self.deferred.release([awaited]);
                }
                return Ok(MergeOutcome::retryable_skip(
                    "late old-generation chunk waits for its parent",
                ));
            }
            ParentState::Live(Some(false)) => {
                if source_merged {
                    return Err(MergeError::DroppedChunk(
                        "late old-generation chunk's parent does not use it".into(),
                    ));
                }
                self.defer_on_unmerged_source(cid, metadata, &fields.parent_id, &fields.source_cid)
                    .await?;
                return Ok(MergeOutcome::retryable_skip(
                    "late old-generation chunk's parent commit has not merged here",
                ));
            }
            ParentState::Live(Some(true) | None) => {
                if !source_merged {
                    self.defer_on_unmerged_source(
                        cid,
                        metadata,
                        &fields.parent_id,
                        &fields.source_cid,
                    )
                    .await?;
                    return Ok(MergeOutcome::retryable_skip(
                        "late old-generation chunk's parent commit has not merged here",
                    ));
                }
            }
        }

        let mut doc = build_replacement_chunk(
            collection,
            &fields.parent_id,
            &fields.source_cid,
            fields.text,
            &fields.hash,
        )
        .map_err(MergeError::Database)?;

        let active_doc_id = crate::chunk::id::of_document(collection.schema(), &doc)
            .map_err(MergeError::Database)?
            .to_string();

        // Apply the node's replication filter before indexing or storing a
        // replacement, matching `process_linked_field_blocks` on ordinary merges.
        if let Some(filter) = self
            .db
            .options()
            .replication_filter
            .as_ref()
            .filter(|_| !collection.schema().is_branchable)
        {
            if !filter.allow_replication(
                collection.collection_id(),
                collection.name(),
                &active_doc_id,
                &fields.filtered_fields,
            ) {
                return Ok(MergeOutcome::terminal_skip(
                    "refused by the replication filter",
                ));
            }
        }

        // Idempotent fast path: if the active-generation chunk already exists,
        // mark the late old-generation composite merged and return.
        if crate::docid::map::get_doc_ref(systemstore, &active_doc_id)
            .await
            .map_err(MergeError::Database)?
            .is_some()
        {
            self.mark_late_chunk_merged(
                systemstore,
                cid,
                block,
                &fields.linked_field_cids,
                &fields.linked_signature_cids,
                batch_merged,
                pending_field_block_finalizations,
            )
            .await?;
            return Ok(MergeOutcome::Merged);
        }

        let index_manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map(|manager| {
            manager
                .over_collection(collection)
                .with_drains(Some(&self.db.owed.requests))
        })
        .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
        let target = ChunkCollection::new(
            collection.clone(),
            datastore.clone(),
            systemstore.clone(),
            index_manager,
        )
        .map_err(|error| MergeError::MergeFailed(error.to_string()))?;

        // Reconcile against live chunks with the same `(parent, hash)` using
        // the same winner/DocID ordering as `ChunkCollection::settle` so a late
        // old-generation chunk from an earlier `sourceCID` never creates a
        // duplicate live chunk when an active-generation chunk for the same
        // text already exists.
        let blockstore_view = datastore.sibling(Namespace::Blockstore);
        let stored = target
            .stored_of(&fields.parent_id)
            .await
            .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
        let mut superseded: Vec<(u64, String, bool)> = Vec::new();
        if let Some(entries) = stored.get(&fields.hash) {
            let winner = parent_winning_commit(
                datastore,
                headstore,
                systemstore,
                &blockstore_view,
                collection.schema(),
                &fields.parent_id,
            )
            .await?;
            let incoming_other =
                winner.is_none() || Some(fields.source_cid.as_str()) != winner.as_deref();
            for entry in entries {
                let is_current = target
                    .is_current_generation(entry.short_id)
                    .await
                    .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
                let existing_doc_id = target
                    .doc_id(entry.short_id)
                    .await
                    .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
                if !is_current {
                    superseded.push((entry.short_id, existing_doc_id, false));
                    continue;
                }
                if target
                    .waits(&fields.parent_id, entry.source.as_deref(), None)
                    .await
                    .map_err(|error| MergeError::MergeFailed(error.to_string()))?
                {
                    continue;
                }
                let existing_other = winner.is_none() || entry.source != winner;
                if (existing_other, existing_doc_id.as_str())
                    <= (incoming_other, active_doc_id.as_str())
                {
                    self.mark_late_chunk_merged(
                        systemstore,
                        cid,
                        block,
                        &fields.linked_field_cids,
                        &fields.linked_signature_cids,
                        batch_merged,
                        pending_field_block_finalizations,
                    )
                    .await?;
                    return Ok(MergeOutcome::Merged);
                }
                superseded.push((entry.short_id, existing_doc_id, true));
            }
        }

        let inputs = self.retry_inputs().ok_or_else(|| {
            MergeError::MergeFailed(
                "merge path lacks prepared input memo for late chunk replacement".into(),
            )
        })?;

        // Prepare every external input (embeddings, short ID allocation, and
        // durable retry-marker generations) before performing any writes so
        // zero external allocations happen inside `transact_retry` and all
        // misses resolve together in one outside-transaction wave.
        let mut first_miss = None;
        let embeddings = &collection.schema().vector_embeddings;
        if !embeddings.is_empty() {
            let config = self.db.options().embedding_config();
            for embedding in embeddings {
                if let Err(missing) =
                    crate::search::embedding::resolve_embedding_config_checked(embedding, &config)
                {
                    let missing = match missing {
                        crate::search::embedding::MissingEmbeddingConfig::Url => "URL",
                        crate::search::embedding::MissingEmbeddingConfig::Model => "model",
                    };
                    return Err(MergeError::MergeFailed(format!(
                        "late chunk replacement needs an embedding {missing}. Field: {}.{}",
                        collection.name(),
                        embedding.field_name
                    )));
                }
            }
            match crate::search::embedding::set_embedding_from_inputs(
                embeddings,
                &mut doc,
                true,
                &RapidHashSet::default(),
                &config,
                inputs,
            ) {
                Ok(_) => {}
                Err(QueryError::NeedsInput(request)) => {
                    first_miss.get_or_insert(request);
                }
                Err(error) => return Err(MergeError::MergeFailed(error.to_string())),
            }
        }

        let short_id =
            match prepared_short_id(collection.resolved_root_id(), &active_doc_id, inputs)? {
                Ok(id) => Some(id),
                Err(request) => {
                    first_miss.get_or_insert(request);
                    None
                }
            };

        let mut peerstore = systemstore.sibling(Namespace::Peerstore);
        let retry_peers =
            subscribed_replicator_peers(&peerstore, collection.collection_id()).await?;
        let mut retry_generations = Vec::with_capacity(retry_peers.len());
        for peer_id in &retry_peers {
            match prepared_retry_generation(peer_id, &active_doc_id, inputs)? {
                Ok(generation) => retry_generations.push((peer_id.clone(), generation)),
                Err(request) => {
                    first_miss.get_or_insert(request);
                }
            }
        }
        let mut superseded_retry_generations: Vec<Vec<(String, u64)>> =
            Vec::with_capacity(superseded.len());
        for (_, superseded_doc_id, _) in &superseded {
            let mut gens = Vec::with_capacity(retry_peers.len());
            for peer_id in &retry_peers {
                match prepared_retry_generation(peer_id, superseded_doc_id, inputs)? {
                    Ok(generation) => gens.push((peer_id.clone(), generation)),
                    Err(request) => {
                        first_miss.get_or_insert(request);
                    }
                }
            }
            superseded_retry_generations.push(gens);
        }

        if let Some(miss) = first_miss {
            return Err(MergeError::NeedsInput(miss));
        }

        check_dimensions(collection, &doc).map_err(MergeError::Database)?;

        let broadcaster = self.db.txn_broadcaster();
        let local_commit_release = self.db.local_commit_release().cloned();
        let follows = if broadcaster.is_some() || local_commit_release.is_some() {
            load_followed_parent(
                datastore,
                systemstore,
                collection.schema(),
                &fields.parent_id,
            )
            .await
            .map_err(MergeError::Database)?
        } else {
            None
        };

        for ((superseded_short_id, _, is_current), gens) in
            superseded.into_iter().zip(superseded_retry_generations)
        {
            let removed = if is_current {
                remove(&target, &blockstore_view, headstore, superseded_short_id).await
            } else {
                remove_superseded(&target, &blockstore_view, headstore, superseded_short_id).await
            }
            .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
            let Some(removed) = removed else {
                continue;
            };
            let removed_doc_id = removed.doc_id.to_string();
            let delete_update = Update::new(
                removed_doc_id.clone(),
                removed.block.cid,
                collection.version_id().to_string(),
                removed.block.block.clone(),
                false,
                true,
            )
            .with_observation_collection_id(collection.collection_id().to_string());
            pending_events.push(PendingMergeEvent {
                message: Message::update(delete_update),
            });
            if !gens.is_empty() {
                let db_peerstore = self.db.peerstore();
                let schedule = db_peerstore.retry_schedule();
                for (peer_id, generation) in gens {
                    Peerstore::record_doc_retry_in(
                        &mut peerstore,
                        &peer_id,
                        &removed_doc_id,
                        generation,
                        schedule,
                    )
                    .await
                    .map_err(|error| MergeError::Storage(error.to_string()))?;
                }
            }
            if broadcaster.is_some() || local_commit_release.is_some() {
                let event = broadcaster.is_some().then(|| TxnBroadcastEvent {
                    collection_name: collection.name().to_string(),
                    collection_id: collection.collection_id().to_string(),
                    doc_id: removed_doc_id,
                    doc_cid: removed.block.cid,
                    doc_block: removed.block.block.clone(),
                    document_json: removed.before,
                    collection_block: None,
                    creator_did: None,
                    follows: follows.clone(),
                });
                pending_post_commit_actions.push(PendingPostCommitAction::ordered_broadcast(
                    OrderedBroadcast {
                        broadcaster: broadcaster.clone(),
                        local_commit_release: local_commit_release.clone(),
                        doc_cid: removed.block.cid,
                        doc_block: removed.block.block,
                        event,
                    },
                ));
            }
        }

        let short_id = short_id.expect("checked via first_miss above");
        let identity = DocRef::new(collection.resolved_root_id(), short_id);
        crate::write::create::seed_identity(&self.db, &mut doc, identity);

        let built = build_document_blocks(
            &blockstore_view,
            headstore,
            &doc,
            collection.schema(),
            identity,
            None,
            None,
            None,
            self.db.kms().as_ref(),
            Some(inputs),
            None,
        )
        .await
        .map_err(|error| match error {
            BuildError::NeedsInput(request) => MergeError::NeedsInput(request),
            error @ (BuildError::Message(_)
            | BuildError::Core(_)
            | BuildError::SignatureVerification(_)) => {
                MergeError::MergeFailed(format!("late chunk block build: {error}"))
            }
        })?;
        insert_computed_blocks(
            &blockstore_view,
            headstore,
            &built,
            None,
            Some(&self.db.owed.requests),
        )
        .await
        .map_err(|error| MergeError::MergeFailed(format!("late chunk block insert: {error}")))?;

        let mut built_block = built.block_result;
        built_block.doc_id = active_doc_id;
        let doc_id = register_created_doc(
            None,
            &RequestContext::default(),
            systemstore,
            datastore,
            collection,
            &doc,
            short_id,
            &built_block,
            Default::default(),
        )
        .await
        .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
        doc.set_id(doc_id.clone());

        write_local_create(datastore, collection, &doc, short_id, &target.index_manager)
            .await
            .map_err(|error| MergeError::MergeFailed(error.to_string()))?;

        let document_json = doc
            .to_map()
            .ok()
            .map(|map| serde_json::Value::Object(map.into_iter().collect()));
        doc.clear_write_preparation();

        let update = Update::new(
            doc_id.to_string(),
            built_block.cid,
            collection.version_id().to_string(),
            built_block.block.clone(),
            false,
            true,
        )
        .with_observation_collection_id(collection.collection_id().to_string());
        pending_events.push(PendingMergeEvent {
            message: Message::update(update),
        });

        let doc_id_str = doc_id.to_string();

        // Persist the broadcast/delivery obligation durably inside the same
        // transaction as the replacement write and `ToMergeIndexKey` deletion
        // so a crash between commit and post-commit broadcast still resumes
        // replication on recovery.
        if !retry_generations.is_empty() {
            let db_peerstore = self.db.peerstore();
            let schedule = db_peerstore.retry_schedule();
            for (peer_id, generation) in retry_generations {
                Peerstore::record_doc_retry_in(
                    &mut peerstore,
                    &peer_id,
                    &doc_id_str,
                    generation,
                    schedule,
                )
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?;
            }
        }

        if broadcaster.is_some() || local_commit_release.is_some() {
            let event = broadcaster.is_some().then(|| TxnBroadcastEvent {
                collection_name: collection.name().to_string(),
                collection_id: collection.collection_id().to_string(),
                doc_id: doc_id_str,
                doc_cid: built_block.cid,
                doc_block: built_block.block.clone(),
                document_json,
                collection_block: None,
                creator_did: None,
                follows,
            });
            pending_post_commit_actions.push(PendingPostCommitAction::ordered_broadcast(
                OrderedBroadcast {
                    broadcaster,
                    local_commit_release,
                    doc_cid: built_block.cid,
                    doc_block: built_block.block,
                    event,
                },
            ));
        }

        self.mark_late_chunk_merged(
            systemstore,
            cid,
            block,
            &fields.linked_field_cids,
            &fields.linked_signature_cids,
            batch_merged,
            pending_field_block_finalizations,
        )
        .await?;

        Ok(MergeOutcome::Merged)
    }

    /// Registers `cid` as waiting on `source_cid` (`WaitKey::Block`) so that
    /// merging the parent commit containing `source_cid` automatically
    /// re-drives this late chunk, then re-checks in a fresh read snapshot in
    /// case `source_cid` committed concurrently before indexing.
    async fn defer_on_unmerged_source(
        &self,
        cid: &Cid,
        metadata: &BlockMetadata<'_>,
        parent_id: &str,
        source_cid_str: &str,
    ) -> Result<(), MergeError> {
        let Ok(source_cid) = Cid::try_from(source_cid_str) else {
            return Ok(());
        };
        let awaited = WaitKey::Block(source_cid);
        self.index_deferred(
            cid,
            metadata.doc_id.unwrap_or_default(),
            metadata,
            Deferral::Awaiting(vec![awaited.clone()]),
        );
        let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
        let fresh_systemstore = txn.systemstore().map_err(MergeError::Database)?;
        let merged_now =
            crate::chunk::source::is_merged(&fresh_systemstore, parent_id, source_cid_str, None)
                .await
                .map_err(MergeError::Database)?;
        drop(fresh_systemstore);
        let _ = txn.force_discard();
        if merged_now {
            self.deferred.release([awaited]);
        }
        Ok(())
    }

    async fn read_late_chunk_fields(&self, block: &Block) -> Result<LateChunkRead, MergeError> {
        if block.encryption.is_some() {
            return Ok(LateChunkRead::Encrypted);
        }
        let field_links = self.late_chunk_field_links(block).await?;
        let mut parent_id = None;
        let mut source_cid = None;
        let mut text = None;
        let mut hash = None;
        let mut filtered_fields = crate::replication_filter::FieldValues::default();
        // Only its own links are finalized for it: an inherited one is another revision's.
        let linked_field_cids: Vec<Cid> =
            block.links.iter().flatten().map(|link| link.link).collect();
        let mut linked_signature_cids = Vec::new();

        for (name, link_cid) in field_links {
            let is_wanted = matches!(
                name.as_str(),
                CHUNK_SOURCE_ID_FIELD
                    | CHUNK_SOURCE_CID_FIELD
                    | CHUNK_TEXT_FIELD
                    | CHUNK_HASH_FIELD
            );
            let bytes = self
                .blockstore
                .get(&link_cid)
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?;
            let Some(bytes) = bytes else {
                if is_wanted {
                    return Err(MergeError::MissingMetadata(format!(
                        "late chunk field block {link_cid} ({name}) is missing"
                    )));
                }
                continue;
            };
            let field_block = Block::from_dag_cbor(&bytes)
                .map_err(|error| MergeError::BlockDecode(error.to_string()))?;
            if field_block.delta.priority() == u64::MAX {
                return Err(MergeError::UnadvanceablePriority);
            }
            if field_block.encryption.is_some() {
                return Ok(LateChunkRead::Encrypted);
            }
            if let Some(sig) = field_block.signature {
                linked_signature_cids.push(sig);
            }
            crate::replication_filter::add_field_values(&mut filtered_fields, &field_block);
            if !is_wanted {
                continue;
            }
            let Some(field_delta) = field_block.delta.field() else {
                return Err(MergeError::ChunkRejected(format!(
                    "late chunk link '{name}' does not point to a field delta"
                )));
            };
            if field_delta.field_name != name {
                return Err(MergeError::ChunkRejected(format!(
                    "late chunk link '{name}' points to mismatched field '{}'",
                    field_delta.field_name
                )));
            }
            let mut data = field_delta.data;
            let value = ciborium::from_reader::<NormalValue, _>(&mut data)
                .map_err(|error| MergeError::BlockDecode(error.to_string()))?;
            let NormalValue::String(s) = value else {
                return Err(MergeError::ChunkRejected(format!(
                    "late chunk field '{name}' must be a string"
                )));
            };
            let slot = match name.as_str() {
                CHUNK_SOURCE_ID_FIELD => &mut parent_id,
                CHUNK_SOURCE_CID_FIELD => &mut source_cid,
                CHUNK_TEXT_FIELD => &mut text,
                CHUNK_HASH_FIELD => &mut hash,
                _ => continue,
            };
            *slot = Some(s);
        }

        let missing = |name: &str| {
            MergeError::ChunkRejected(format!("late chunk is missing required field '{name}'"))
        };
        Ok(LateChunkRead::Plain(LateChunkFields {
            parent_id: parent_id.ok_or_else(|| missing(CHUNK_SOURCE_ID_FIELD))?,
            source_cid: source_cid.ok_or_else(|| missing(CHUNK_SOURCE_CID_FIELD))?,
            text: text.ok_or_else(|| missing(CHUNK_TEXT_FIELD))?,
            hash: hash.ok_or_else(|| missing(CHUNK_HASH_FIELD))?,
            filtered_fields,
            linked_field_cids,
            linked_signature_cids,
        }))
    }

    /// The links that decide this block's chunk: its own, then the nearest revision's.
    async fn late_chunk_field_links(
        &self,
        block: &Block,
    ) -> Result<Vec<(String, Cid)>, MergeError> {
        let mut links: Vec<(String, Cid)> = Vec::new();
        for link in block.links.iter().flatten() {
            if !links.iter().any(|(name, _)| name == &link.name) {
                links.push((link.name.clone(), link.link));
                continue;
            }
            if matches!(
                link.name.as_str(),
                CHUNK_SOURCE_ID_FIELD
                    | CHUNK_SOURCE_CID_FIELD
                    | CHUNK_TEXT_FIELD
                    | CHUNK_HASH_FIELD
            ) {
                return Err(MergeError::ChunkRejected(format!(
                    "late chunk has duplicate '{}' links",
                    link.name
                )));
            }
        }

        // Nearest first, then by CID, so two peers rebuild the same replacement.
        let mut frontier: BinaryHeap<Reverse<(usize, CidText, Cid)>> = block
            .heads
            .iter()
            .flatten()
            .map(|previous| Reverse((0usize, CidText::new(previous), *previous)))
            .collect();
        let mut visited: RapidHashSet<Cid> = RapidHashSet::default();
        let mut slice = workers::Budget::new(16);
        while let Some(Reverse((depth, _, previous))) = frontier.pop() {
            if !visited.insert(previous) {
                continue;
            }
            self.ensure_merge_depth_merge(&previous, depth)?;
            slice.spend(1).await;
            let Some(bytes) = self
                .blockstore
                .get(&previous)
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?
            else {
                // A missing revision leaves the state unknown; a retry can still learn it.
                return Err(MergeError::MissingMetadata(format!(
                    "late chunk revision block {previous} is missing"
                )));
            };
            let previous_block = Block::from_dag_cbor(&bytes)
                .map_err(|error| MergeError::BlockDecode(error.to_string()))?;
            for link in previous_block.links.iter().flatten() {
                if !links.iter().any(|(name, _)| name == &link.name) {
                    links.push((link.name.clone(), link.link));
                }
            }
            frontier.extend(
                previous_block
                    .heads
                    .iter()
                    .flatten()
                    .map(|head| Reverse((depth + 1, CidText::new(head), *head))),
            );
        }
        Ok(links)
    }

    #[allow(clippy::too_many_arguments)]
    async fn mark_late_chunk_merged(
        &self,
        systemstore: &NamespaceView,
        cid: &Cid,
        block: &Block,
        linked_field_cids: &[Cid],
        linked_signature_cids: &[Cid],
        batch_merged: &CidSet,
        pending_field_block_finalizations: &SegQueue<PendingFieldBlockFinalization>,
    ) -> Result<(), MergeError> {
        let blockstore = systemstore.sibling(Namespace::Blockstore);
        blockstore
            .delete(&ToMergeIndexKey::new(*cid).bytes())
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?;
        for sig_cid in block.signature.iter().chain(linked_signature_cids) {
            blockstore
                .delete(&ToMergeIndexKey::new(*sig_cid).bytes())
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?;
        }
        batch_merged.insert(*cid, ());
        if !linked_field_cids.is_empty() {
            pending_field_block_finalizations.push(PendingFieldBlockFinalization {
                cids: linked_field_cids.to_vec(),
            });
        }
        Ok(())
    }
}

/// Returns the winning field commit CID for the parent document's chunked field,
/// matching `ChunkCollection::settle` so late replacements apply the exact same
/// tie-breaker as ordinary parent reconciliation.
async fn parent_winning_commit(
    datastore: &NamespaceView,
    headstore: &NamespaceView,
    systemstore: &NamespaceView,
    blockstore: &NamespaceView,
    chunk_schema: &CollectionVersion,
    parent_id: &str,
) -> Result<Option<String>, MergeError> {
    let Some(source) = chunk_schema.chunk_of.as_ref() else {
        return Ok(None);
    };
    let Some(parent_col) = crate::collection::loader::load_collection_from_systemstore(
        systemstore,
        &source.collection,
    )
    .await
    .map_err(|error| MergeError::MergeFailed(error.to_string()))?
    else {
        return Ok(None);
    };
    let (Ok(parent_doc_id), Some(parent_ref)) = (
        DocID::from_string(parent_id),
        crate::docid::map::get_doc_ref(systemstore, parent_id)
            .await
            .map_err(MergeError::Database)?,
    ) else {
        return Ok(None);
    };
    let Some(parent_doc) = parent_col
        .get_with_datastore(datastore, parent_ref.doc_short_id, &parent_doc_id)
        .await
        .map_err(MergeError::Database)?
    else {
        return Ok(None);
    };
    let heads = crate::block::heads::document::load(headstore, parent_ref.doc_short_id)
        .await
        .map_err(|error| MergeError::Storage(error.to_string()))?;
    let field_heads = crate::chunk::source::field_heads(&heads, &source.field_name);
    let winner = crate::chunk::source::winning_commit(
        blockstore,
        &field_heads,
        parent_doc.get(&source.field_name),
    )
    .await
    .map_err(MergeError::Database)?;
    Ok(winner.map(|cid| cid.to_string()))
}

/// Loads the parent document metadata so live broadcasts of a late replacement
/// chunk evaluate filtered replicators against the parent document.
async fn load_followed_parent(
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    chunk_schema: &CollectionVersion,
    parent_id: &str,
) -> DbResult<Option<FollowedParent>> {
    let Some(source) = chunk_schema.chunk_of.as_ref() else {
        return Ok(None);
    };
    let Some(parent_col) = crate::collection::loader::load_collection_from_systemstore(
        systemstore,
        &source.collection,
    )
    .await?
    else {
        return Ok(None);
    };
    let parent_doc = match (
        DocID::from_string(parent_id),
        crate::docid::map::get_doc_ref(systemstore, parent_id).await?,
    ) {
        (Ok(doc_id), Some(doc_ref)) => parent_col
            .get_with_datastore(datastore, doc_ref.doc_short_id, &doc_id)
            .await?
            .and_then(|doc| {
                doc.to_map()
                    .ok()
                    .map(|map| Arc::new(serde_json::Value::Object(map.into_iter().collect())))
            }),
        _ => None,
    };
    Ok(Some(FollowedParent {
        collection_id: parent_col.collection_id().to_string(),
        document: parent_doc,
    }))
}

/// Wire-compatible view of a persisted `p2p::ReplicatorInfo` JSON record for
/// checking which collections a replicator is subscribed to without depending
/// on the `p2p` crate.
#[derive(serde::Deserialize)]
struct StoredReplicatorCollections {
    #[serde(rename = "ID")]
    _id: String,
    #[serde(rename = "Addresses", default, deserialize_with = "null_as_empty_vec")]
    _addresses: Vec<String>,
    #[serde(
        rename = "CollectionIDs",
        default,
        deserialize_with = "null_as_empty_vec"
    )]
    collections: Vec<String>,
    #[serde(
        rename = "Status",
        default,
        deserialize_with = "deserialize_replicator_status"
    )]
    _status: u8,
    #[serde(rename = "LastStatusChange", default)]
    _last_status_change: chrono::DateTime<chrono::Utc>,
    #[serde(rename = "Filters", default)]
    _filters: std::collections::BTreeMap<String, StoredReplicationFilter>,
    #[serde(rename = "ChunkSources", default)]
    _chunk_sources: std::collections::BTreeMap<String, String>,
}

struct StoredReplicationFilter;

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredReplicationFilterTagged {
    Predicate(serde_json::Map<String, serde_json::Value>),
    Acp {
        #[serde(rename = "relation")]
        _relation: String,
    },
}

#[derive(serde::Deserialize)]
struct StoredLegacyFilter {
    #[serde(rename = "Field")]
    _field: String,
    #[serde(rename = "Value")]
    _value: serde_json::Value,
}

impl<'de> serde::Deserialize<'de> for StoredReplicationFilter {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        if value
            .as_object()
            .is_some_and(|object| object.contains_key("Field"))
        {
            let _: StoredLegacyFilter =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        } else {
            let tagged: StoredReplicationFilterTagged =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            match tagged {
                StoredReplicationFilterTagged::Predicate(conditions) => drop(conditions),
                StoredReplicationFilterTagged::Acp { _relation } => drop(_relation),
            }
        }
        Ok(Self)
    }
}

fn deserialize_replicator_status<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    let status = u8::deserialize(deserializer)?;
    match status {
        0 | 1 => Ok(status),
        other => Err(serde::de::Error::custom(format!(
            "unknown ReplicatorStatus byte: {other}"
        ))),
    }
}

fn null_as_empty_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

fn decode_replicator_collections(bytes: &[u8]) -> Option<Vec<String>> {
    serde_json::from_slice::<StoredReplicatorCollections>(bytes)
        .ok()
        .map(|record| record.collections)
}

/// Returns every replicator peer ID subscribed to `collection_id` in `peerstore`.
async fn subscribed_replicator_peers(
    peerstore: &NamespaceView,
    collection_id: &str,
) -> Result<Vec<String>, MergeError> {
    let mut peers = Vec::new();
    let mut iter = peerstore
        .iterator(IterOptions::new().with_prefix(ReplicatorKey::replicator_prefix()))
        .await
        .map_err(|error| MergeError::Storage(error.to_string()))?;
    let mut budget = workers::Budget::new(32);
    while let Some(pair) = iter
        .next()
        .await
        .map_err(|error| MergeError::Storage(error.to_string()))?
    {
        budget.spend(1).await;
        let Some(rep_key) = ReplicatorKey::from_bytes(&pair.key) else {
            continue;
        };
        let Some(collections) = decode_replicator_collections(&pair.value) else {
            continue;
        };
        if !collections.is_empty() && !collections.iter().any(|id| id == collection_id) {
            continue;
        }
        peers.push(rep_key.replicator_id().to_owned());
    }
    iter.close()
        .await
        .map_err(|error| MergeError::Storage(error.to_string()))?;
    Ok(peers)
}

/// Reads a pre-allocated replacement short ID from `inputs` or records a
/// `PreparedInputKind::Allocation` miss so allocation runs outside `transact_retry`.
fn prepared_short_id(
    root_id: u32,
    doc_id: &str,
    inputs: &PreparedInputMemo,
) -> Result<std::result::Result<u64, PreparedInputRequest>, MergeError> {
    let request = PreparedInputRequest::new(
        PreparedInputKind::Allocation,
        [
            b"chunk-late-short-id-v1".as_slice(),
            &root_id.to_be_bytes(),
            doc_id.as_bytes(),
        ]
        .concat(),
    );
    let Some(drawn) = inputs.get_or_want(&request) else {
        return Ok(Err(request));
    };
    <[u8; 8]>::try_from(drawn.as_ref())
        .map(u64::from_be_bytes)
        .map(Ok)
        .map_err(|_| MergeError::MergeFailed("invalid prepared late chunk short ID".into()))
}

/// Reads a pre-allocated retry-marker generation for `(peer_id, doc_id)` from
/// `inputs` or records a `PreparedInputKind::Allocation` miss so allocation
/// runs outside `transact_retry`.
fn prepared_retry_generation(
    peer_id: &str,
    doc_id: &str,
    inputs: &PreparedInputMemo,
) -> Result<std::result::Result<u64, PreparedInputRequest>, MergeError> {
    let request = PreparedInputRequest::new(
        PreparedInputKind::Allocation,
        [
            b"chunk-late-retry-gen-v1".as_slice(),
            peer_id.as_bytes(),
            b"/",
            doc_id.as_bytes(),
        ]
        .concat(),
    );
    let Some(drawn) = inputs.get_or_want(&request) else {
        return Ok(Err(request));
    };
    <[u8; 8]>::try_from(drawn.as_ref())
        .map(u64::from_be_bytes)
        .map(Ok)
        .map_err(|_| MergeError::MergeFailed("invalid prepared late chunk retry generation".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::DB;
    use blockstore::{Blockstore, DefraBlockstore};
    use defra_core::block::{CrdtDelta, DAGLink, LwwDeltaPayload};
    use storage::RegolithStore;

    /// A revision that restates one field, for the link to point at.
    fn string_field(name: &str, value: &str) -> Block {
        let mut data = Vec::new();
        ciborium::into_writer(&NormalValue::String(value.into()), &mut data).unwrap();
        Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: name.into(),
                priority: 1,
                collection_version_id: "version".into(),
                data,
            }),
            vec![],
            vec![],
        )
    }

    async fn put(blocks: &DefraBlockstore, block: &Block) -> Cid {
        let cid = block.generate_cid().unwrap();
        blocks
            .put(&cid, &block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        cid
    }

    /// The write that carries the text, as the old-generation peer cuts it.
    async fn create_revision(blocks: &DefraBlockstore) -> (Cid, Vec<DAGLink>) {
        let source_id = put(blocks, &string_field(CHUNK_SOURCE_ID_FIELD, "parent")).await;
        let source_cid = put(blocks, &string_field(CHUNK_SOURCE_CID_FIELD, "source")).await;
        let text = put(blocks, &string_field(CHUNK_TEXT_FIELD, "hello")).await;
        let hash = put(blocks, &string_field(CHUNK_HASH_FIELD, "abc")).await;
        let links = vec![
            DAGLink::new(CHUNK_SOURCE_ID_FIELD, source_id),
            DAGLink::new(CHUNK_SOURCE_CID_FIELD, source_cid),
            DAGLink::new(CHUNK_TEXT_FIELD, text),
            DAGLink::new(CHUNK_HASH_FIELD, hash),
        ];
        let create = Block::new(
            CrdtDelta::Composite(defra_core::block::CompositeDeltaPayload {
                collection_version_id: "version".into(),
                priority: 1,
                status: 1,
            }),
            vec![],
            links.clone(),
        );
        (put(blocks, &create).await, links)
    }

    /// A later write that restates only the vector and heads the create.
    async fn vector_only_revision(blocks: &DefraBlockstore, head: Cid) -> Block {
        let vector = put(blocks, &string_field("body_v", "[1,2]")).await;
        Block::new(
            CrdtDelta::Composite(defra_core::block::CompositeDeltaPayload {
                collection_version_id: "version".into(),
                priority: 2,
                status: 1,
            }),
            vec![head],
            vec![DAGLink::new("body_v", vector)],
        )
    }

    fn handler() -> (DbMergeHandler, Arc<DefraBlockstore>) {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let blocks = Arc::new(DefraBlockstore::new(db.store().clone(), false));
        (DbMergeHandler::new(db, blocks.clone()), blocks)
    }

    /// A vector-only later block is judged by the chunk it heads, not refused.
    #[test]
    fn a_vector_only_late_revision_inherits_the_identity_of_the_chunk_it_heads() {
        workers::block_on(async {
            let (handler, blockstore) = handler();
            let (create_cid, own_links) = create_revision(&blockstore).await;
            let block = vector_only_revision(&blockstore, create_cid).await;

            let fields = match handler.read_late_chunk_fields(&block).await.unwrap() {
                LateChunkRead::Plain(fields) => fields,
                LateChunkRead::Encrypted => panic!("a block with no encryption is not encrypted"),
            };

            assert_eq!(fields.parent_id, "parent");
            assert_eq!(fields.source_cid, "source");
            assert_eq!(fields.text, "hello");
            assert_eq!(fields.hash, "abc");
            // The vector block restates none of these itself.
            let own: Vec<&str> = block
                .links
                .iter()
                .flatten()
                .map(|link| link.name.as_str())
                .collect();
            assert_eq!(own, vec!["body_v"], "the block restates only the vector");
            assert_eq!(
                own_links.len(),
                4,
                "the create carried the chunk's identity"
            );
        })
        .unwrap();
    }

    /// A later block that restates a field keeps its own value, never the ancestor's.
    #[test]
    fn a_late_revision_that_restates_a_field_keeps_its_own_value() {
        workers::block_on(async {
            let (handler, blockstore) = handler();
            let (create_cid, _) = create_revision(&blockstore).await;
            let text = put(&blockstore, &string_field(CHUNK_TEXT_FIELD, "rewritten")).await;
            let block = Block::new(
                CrdtDelta::Composite(defra_core::block::CompositeDeltaPayload {
                    collection_version_id: "version".into(),
                    priority: 2,
                    status: 1,
                }),
                vec![create_cid],
                vec![DAGLink::new(CHUNK_TEXT_FIELD, text)],
            );

            let fields = match handler.read_late_chunk_fields(&block).await.unwrap() {
                LateChunkRead::Plain(fields) => fields,
                LateChunkRead::Encrypted => panic!("a block with no encryption is not encrypted"),
            };
            assert_eq!(fields.text, "rewritten");
            assert_eq!(fields.parent_id, "parent");
        })
        .unwrap();
    }
}

#[cfg(test)]
#[path = "../../tests/chunk/replace_late_replicator.rs"]
mod replicator_record_tests;
