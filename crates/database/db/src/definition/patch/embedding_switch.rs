//! Atomic chunk embedding switches for both local patches and peer version activations.
//!
//! Replaces every live chunk under the active generation with a chunk under the
//! new generation (preserving `sourceCID`, parent link, text, hash, encryption,
//! and signing policy), drops and retires old vector indexes, broadcasts both
//! the old deletes and the new creates when replication is wired, and releases
//! deferred future-generation peer chunks once the new version commits.

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use query::{
    error::QueryError,
    prepared::{FirstMiss, PreparedInputMemo},
};
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::{
    CollectionVersion, CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD,
    CHUNK_TEXT_FIELD,
};
use storage::corekv::{IterOptions, Key, OnCommit};
use storage::keys::doc_id_index::DocRef;
use storage::keys::systemstore::{CollectionKey, CollectionNameKey, CollectionVersionKey};
use storage::namespace::Namespace;

use super::{store::StoredVersion, PendingPatch};
use crate::chunk::sync::{chunk_document, ChunkCollection, ChunkWrites};
use crate::collection::Collection;
use crate::error::{Error, Result};
use crate::event::emission::FollowedParent;
use crate::index::IndexManager;
use crate::txn::DbTxn;

/// Maximum number of live chunks loaded into memory at once during an
/// embedding switch.
const SWITCH_PAGE_SIZE: usize = 256;

impl crate::database::DB {
    /// Switch a chunk collection's embedding configuration via `PatchCollection`.
    pub(super) async fn switch_chunk_embeddings(
        &self,
        txn: &mut DbTxn,
        context: &RequestContext,
        patch: PendingPatch,
        inputs: &PreparedInputMemo,
        lens_store: std::sync::Arc<dyn lens::TransformStore>,
    ) -> Result<StoredVersion> {
        let PendingPatch {
            old_schema,
            mut new_schema,
            ..
        } = patch;
        let parent_signed = self
            .authorize_embedding_switch(txn, context, &old_schema)
            .await?;
        new_schema.embedding_generation = Some(schema::embedding_generation_id(
            &old_schema.version_id,
            &new_schema.vector_embeddings,
            &new_schema.indexes,
        )?);
        let old = self
            .prepare_chunk_embedding_switch(txn, context, &old_schema, &mut new_schema, inputs)
            .await?;
        let stored = self
            .store_new_version(
                txn,
                new_schema,
                &old_schema,
                context,
                super::store::VersionWriteOptions {
                    policy_bound: false,
                    lens_store,
                },
                None,
            )
            .await?;
        self.replace_old_chunks_and_indexes(
            txn,
            context,
            &old_schema,
            old,
            &stored.schema,
            parent_signed,
            inputs,
        )
        .await?;
        self.release_deferred_on_version_commit(txn, vec![stored.schema.version_id.clone()])?;
        Ok(stored)
    }

    /// Activate a synced forward chunk embedding-switch version via
    /// `SetActiveCollectionVersion`, replacing local old-generation chunks
    /// atomically in the same transaction.
    pub(crate) async fn activate_chunk_embedding_switch(
        &self,
        txn: &DbTxn,
        context: &RequestContext,
        old_schema: &CollectionVersion,
        mut target_schema: CollectionVersion,
        inputs: &PreparedInputMemo,
    ) -> Result<CollectionVersion> {
        let parent_signed = self
            .authorize_embedding_switch(txn, context, old_schema)
            .await?;
        self.verify_synced_embedding_urls(old_schema, &target_schema)?;
        let old = self
            .prepare_chunk_embedding_switch(txn, context, old_schema, &mut target_schema, inputs)
            .await?;

        // Persist target_schema as active and deactivate other versions of the collection.
        target_schema.is_active = true;
        {
            let systemstore = txn.systemstore()?;
            crate::collection::parts::prepare(self.store().as_ref(), &systemstore, &target_schema)
                .await?;
            let collection_key = CollectionKey::new(&target_schema.version_id);
            let target_data = serde_json::to_vec(&target_schema).map_err(|e| {
                Error::collection_schema_json(
                    format!(
                        "failed to serialize schema for version_id '{}'",
                        target_schema.version_id
                    ),
                    e,
                )
            })?;
            systemstore
                .set(&collection_key.bytes(), &target_data)
                .await
                .map_err(Error::from)?;
            let name_key = CollectionNameKey::new(&target_schema.name);
            systemstore
                .set(&name_key.bytes(), target_schema.version_id.as_bytes())
                .await
                .map_err(Error::from)?;

            let version_prefix =
                CollectionVersionKey::collection_prefix(&target_schema.collection_id);
            let mut iter = systemstore
                .iterator(IterOptions::new().with_prefix(version_prefix))
                .await
                .map_err(Error::from)?;
            while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
                let key_str = String::from_utf8_lossy(&pair.key);
                let Some(other_version_id) = key_str.rsplit('/').next() else {
                    continue;
                };
                if other_version_id == target_schema.version_id {
                    continue;
                }
                let other_key = CollectionKey::new(other_version_id);
                let Some(other_bytes) = systemstore
                    .get(&other_key.bytes())
                    .await
                    .map_err(Error::from)?
                else {
                    continue;
                };
                if let Ok(mut other_schema) =
                    serde_json::from_slice::<CollectionVersion>(&other_bytes)
                {
                    if other_schema.is_active {
                        other_schema.is_active = false;
                        let other_data = serde_json::to_vec(&other_schema).map_err(|e| {
                            Error::collection_schema_json(
                                format!(
                                    "failed to serialize schema for version_id '{other_version_id}'"
                                ),
                                e,
                            )
                        })?;
                        systemstore
                            .set(&other_key.bytes(), &other_data)
                            .await
                            .map_err(Error::from)?;
                    }
                }
            }
            iter.close().await.map_err(Error::Storage)?;
        }

        self.replace_old_chunks_and_indexes(
            txn,
            context,
            old_schema,
            old,
            &target_schema,
            parent_signed,
            inputs,
        )
        .await?;

        crate::document_projection::project_document(&(txn.datastore()?), &target_schema.name, "")
            .await?;
        let released_versions =
            collect_activated_versions(&txn.systemstore()?, &old_schema.version_id, &target_schema)
                .await?;
        let collection =
            Collection::load_index_actions(target_schema.clone(), &txn.systemstore()?).await?;
        let cache = std::sync::Arc::clone(&self.collections);
        let registered_name = target_schema.name.clone();
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            cache.publish_named(&registered_name, collection, &[]);
        })))?;
        self.release_deferred_on_version_commit(txn, released_versions)?;
        Ok(target_schema)
    }

    /// Defense-in-depth check before activating a synced switch: a synced
    /// definition must never redirect local chunks to an untrusted peer-chosen
    /// embedding endpoint.
    fn verify_synced_embedding_urls(
        &self,
        old_schema: &CollectionVersion,
        target_schema: &CollectionVersion,
    ) -> Result<()> {
        let node_url = self.options().embedding_config().url;
        for embedding in &target_schema.vector_embeddings {
            if embedding.url.is_empty() || (!node_url.is_empty() && embedding.url == node_url) {
                continue;
            }
            let matches_old = old_schema
                .vector_embeddings
                .iter()
                .find(|prev| prev.field_name == embedding.field_name)
                .is_some_and(|prev| prev.url == embedding.url);
            if !matches_old {
                return Err(Error::InvalidPatch(format!(
                    "synced embedding switch cannot use untrusted embedding URL on '{}.{}'; configure the node's embedding endpoint or keep the existing URL",
                    target_schema.name, embedding.field_name
                )));
            }
        }
        Ok(())
    }

    /// Validates every live chunk and warms/verifies its new embeddings in
    /// bounded pages of [`SWITCH_PAGE_SIZE`] before any mutation occurs.
    async fn prepare_chunk_embedding_switch(
        &self,
        txn: &DbTxn,
        context: &RequestContext,
        old_schema: &CollectionVersion,
        new_schema: &mut CollectionVersion,
        inputs: &PreparedInputMemo,
    ) -> Result<ChunkCollection> {
        let old = ChunkCollection::open(txn, &old_schema.name).await?;
        let mut next_id = crate::index::manager::index_id_floor(
            &old.datastore,
            old.collection.resolved_root_id(),
        )
        .await?
        .max(
            old_schema
                .indexes
                .iter()
                .map(|index| index.id)
                .max()
                .unwrap_or(0),
        );
        for index in &mut new_schema.indexes {
            if index.is_vector() {
                next_id = next_id
                    .checked_add(1)
                    .ok_or_else(|| Error::InvalidPatch("vector index IDs exhausted".into()))?;
                index.id = next_id;
            }
        }
        {
            let mut datastore = txn.datastore()?;
            for index in &new_schema.indexes {
                if index
                    .vector()
                    .is_some_and(|vector| vector.algorithm == schema::VectorAlgorithm::DiskAnn)
                {
                    crate::index::vector::index::seed_untrained_live(
                        &mut datastore,
                        old.collection.resolved_root_id(),
                        index.id,
                    )
                    .await
                    .map_err(Error::Storage)?;
                }
            }
        }
        let prospective = Collection::new(new_schema.clone(), old.collection.crdts().clone());
        let broadcaster = self.txn_broadcaster();
        let writes = ChunkWrites {
            db: self,
            txn,
            context,
            prepared_inputs: Some(inputs),
            broadcaster: broadcaster.as_ref(),
            follows: None,
        };
        let config = self.options().embedding_config();
        for embedding in &new_schema.vector_embeddings {
            crate::search::embedding::resolve_embedding_config(embedding, &config).map_err(
                |_| {
                    Error::InvalidPatch(format!(
                        "configure the embedding endpoint and selection for {}.{}",
                        new_schema.name, embedding.field_name
                    ))
                },
            )?;
        }

        let mut budget = workers::Budget::new(32);
        let mut cursor = None;
        // One pass records every page's misses, so the wave answers the whole
        // collection: two attempts and two scans of the live set, not one
        // attempt and a rescan of every page before each page that misses.
        let mut first_miss = None;
        loop {
            let (page, next_cursor) = old
                .collection
                .read_live_page(
                    &old.datastore,
                    &old.systemstore,
                    cursor,
                    SWITCH_PAGE_SIZE,
                    true,
                    None,
                )
                .await?;
            for (_, chunk) in page {
                budget.spend(1).await;
                let parent = required(&chunk, CHUNK_SOURCE_ID_FIELD)?;
                let source_cid = required(&chunk, CHUNK_SOURCE_CID_FIELD)?;
                let text = required(&chunk, CHUNK_TEXT_FIELD)?;
                let hash = required(&chunk, CHUNK_HASH_FIELD)?;
                let mut doc = build_replacement_chunk(
                    &prospective,
                    parent,
                    source_cid,
                    text.to_owned(),
                    hash,
                )?;
                if let Some(miss) = writes.embed(&prospective, &mut doc)? {
                    first_miss.get_or_insert(miss);
                    continue;
                }
                check_dimensions(&prospective, &doc)?;
            }
            match next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        if let Some(miss) = first_miss {
            return Err(QueryError::NeedsInput(miss).into());
        }
        Ok(old)
    }

    /// Loads each distinct parent document referenced by the current page so
    /// switch deletes and replacement creates carry `FollowedParent` for
    /// filtered replicators without retaining all parents across pages.
    async fn load_followed_parents_for_page(
        &self,
        datastore: &datastore::NamespaceView,
        systemstore: &datastore::NamespaceView,
        parent_col: Option<&Collection>,
        page: &[(u64, Document)],
    ) -> Result<RapidHashMap<String, FollowedParent>> {
        let mut followed = RapidHashMap::default();
        let Some(parent_col) = parent_col else {
            return Ok(followed);
        };
        let parent_collection_id = parent_col.collection_id().to_string();
        let mut budget = workers::Budget::new(32);
        for (_, chunk) in page {
            let Some(parent_id) = chunk
                .get(CHUNK_SOURCE_ID_FIELD)
                .and_then(NormalValue::as_str)
            else {
                continue;
            };
            if followed.contains_key(parent_id) {
                continue;
            }
            budget.spend(1).await;
            let parent_doc = match (
                DocID::from_string(parent_id),
                crate::docid::map::get_doc_ref(systemstore, parent_id).await?,
            ) {
                (Ok(doc_id), Some(doc_ref)) => parent_col
                    .get_with_datastore(datastore, doc_ref.doc_short_id, &doc_id)
                    .await?
                    .and_then(|doc| {
                        doc.to_map().ok().map(|map| {
                            Arc::new(serde_json::Value::Object(map.into_iter().collect()))
                        })
                    }),
                _ => None,
            };
            followed.insert(
                parent_id.to_owned(),
                FollowedParent {
                    collection_id: parent_collection_id.clone(),
                    document: parent_doc,
                },
            );
        }
        Ok(followed)
    }

    /// Streams old-generation chunks in bounded pages of [`SWITCH_PAGE_SIZE`],
    /// deleting each old chunk, writing its deduplicated new-generation
    /// replacement, and finally dropping and retiring the old vector indexes.
    #[allow(clippy::too_many_arguments)]
    async fn replace_old_chunks_and_indexes(
        &self,
        txn: &DbTxn,
        context: &RequestContext,
        old_schema: &CollectionVersion,
        mut old: ChunkCollection,
        new_schema: &CollectionVersion,
        parent_signed: bool,
        inputs: &PreparedInputMemo,
    ) -> Result<()> {
        let collection =
            Collection::load_index_actions(new_schema.clone(), &old.systemstore).await?;
        let index_manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|error| Error::InvalidPatch(error.to_string()))?
        .over_collection(&collection)
        .with_vector_caches(txn.vector_codes())
        .with_drains(txn.owed_requests());
        let replacement = ChunkCollection::new(
            collection,
            old.datastore.clone(),
            old.systemstore.clone(),
            index_manager,
        )?;
        let parent_col = match old_schema.chunk_of.as_ref() {
            Some(source) => {
                crate::collection::loader::load_collection_from_systemstore(
                    &old.systemstore,
                    &source.collection,
                )
                .await?
            }
            None => None,
        };
        let broadcaster = self.txn_broadcaster();
        let blockstore = old.datastore.sibling(Namespace::Blockstore);
        let headstore = old.datastore.sibling(Namespace::Headstore);
        let mut budget = workers::Budget::new(32);
        let mut cursor = None;
        // A page's miss does not end the pass: every remaining page is
        // replaced from the same inputs, so the switch commits on the next
        // attempt whatever the number of pages.
        let mut first_miss = FirstMiss::default();
        loop {
            let (page, next_cursor) = old
                .collection
                .read_live_page(
                    &old.datastore,
                    &old.systemstore,
                    cursor,
                    SWITCH_PAGE_SIZE,
                    false,
                    Some(&new_schema.version_id),
                )
                .await?;
            let page_followed = self
                .load_followed_parents_for_page(
                    &old.datastore,
                    &old.systemstore,
                    parent_col.as_ref(),
                    &page,
                )
                .await?;
            for (id, chunk) in page {
                budget.spend(1).await;
                let parent = required(&chunk, CHUNK_SOURCE_ID_FIELD)?.to_owned();
                let source_cid = required(&chunk, CHUNK_SOURCE_CID_FIELD)?.to_owned();
                let text = required(&chunk, CHUNK_TEXT_FIELD)?.to_owned();
                let hash = required(&chunk, CHUNK_HASH_FIELD)?.to_owned();
                let encrypted = crate::block::builder::encrypts_field(
                    &blockstore,
                    &headstore,
                    DocRef::new(old.collection.resolved_root_id(), id),
                    CHUNK_TEXT_FIELD,
                )
                .await
                .map_err(Error::other)?;
                let writes = ChunkWrites {
                    db: self,
                    txn,
                    context,
                    prepared_inputs: Some(inputs),
                    broadcaster: broadcaster.as_ref(),
                    follows: page_followed.get(&parent).cloned(),
                };
                let _ = first_miss.keep(writes.delete_superseded(&old, id).await)?;

                let mut doc = build_replacement_chunk(
                    &replacement.collection,
                    &parent,
                    &source_cid,
                    text,
                    &hash,
                )?;
                let already_replaced = if !encrypted && !parent_signed {
                    let active_doc_id =
                        crate::chunk::id::of_document(replacement.collection.schema(), &doc)?
                            .to_string();
                    crate::docid::map::get_doc_ref(&replacement.systemstore, &active_doc_id)
                        .await?
                        .is_some()
                } else {
                    has_active_replacement(&replacement, &parent, &source_cid, &hash).await?
                };
                if already_replaced {
                    continue;
                }
                if let Some(miss) = writes.embed(&replacement.collection, &mut doc)? {
                    let _ = first_miss.keep::<()>(Err(QueryError::NeedsInput(miss)))?;
                    continue;
                }
                check_dimensions(&replacement.collection, &doc)?;
                let _ = first_miss.keep(
                    writes
                        .create(&replacement, &parent, doc, hash, encrypted, parent_signed)
                        .await,
                )?;
            }
            match next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        first_miss.finish(())?;

        for index in old_schema.indexes.iter().filter(|index| index.is_vector()) {
            old.index_manager
                .delete_index(&old.datastore, &index.name)
                .await
                .map_err(|error| Error::InvalidPatch(error.to_string()))?;
            crate::index::manager::retire_index_id(
                &old.datastore,
                old.collection.resolved_root_id(),
                index.id,
            )
            .await?;
        }
        Ok(())
    }

    fn release_deferred_on_version_commit(
        &self,
        txn: &DbTxn,
        version_ids: Vec<String>,
    ) -> Result<()> {
        if let Some(release) = self.local_commit_release().cloned() {
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                for version_id in &version_ids {
                    release.version_activated(version_id.clone());
                }
            })))?;
        }
        Ok(())
    }

    /// Authorizes the actor to read every chunk of `collection` and switch its
    /// embedding generation; returns whether the parent collection has a policy
    /// (so replacement chunks must be signed just like parent-driven writes).
    async fn authorize_embedding_switch(
        &self,
        txn: &DbTxn,
        context: &RequestContext,
        collection: &CollectionVersion,
    ) -> Result<bool> {
        let acpstore = txn.acpstore()?;
        let parent = match collection.chunk_of.as_ref() {
            Some(source) => {
                crate::collection::loader::load_collection_from_systemstore(
                    &txn.systemstore()?,
                    &source.collection,
                )
                .await?
            }
            None => None,
        };
        let parent_cid = parent
            .as_ref()
            .map(|p| p.collection_id())
            .filter(|id| !id.is_empty());
        let perms = [
            NodePermission::CollectionPatch,
            NodePermission::DocumentRead,
        ];
        // Check patch + read authority against the parent collection (or node
        // arm if the parent is missing so unauthorized callers are refused
        // before learning not-found), and also against the chunk collection
        // itself when distinct.
        self.check_collection_or_node_permissions_in_txn(
            context,
            acpstore.clone(),
            parent_cid,
            &perms,
        )
        .await?;
        if !collection.collection_id.is_empty()
            && Some(collection.collection_id.as_str()) != parent_cid
        {
            self.check_collection_permissions_in_txn(
                context,
                acpstore.clone(),
                &collection.collection_id,
                &perms,
            )
            .await?;
        }
        let source = collection.chunk_of.as_ref().ok_or_else(|| {
            Error::InvalidPatch(format!("{} has no chunk source", collection.name))
        })?;
        let parent = parent.ok_or_else(|| Error::CollectionNotFound(source.collection.clone()))?;
        let has_policy = parent.schema().policy.is_some() || parent.schema().policy_cid.is_some();
        if !has_policy {
            return Ok(false);
        }
        if parent.schema().policy.is_none() {
            return Err(Error::InvalidPatch(format!(
                "parent collection '{}' is bound to a policy that is not held locally",
                parent.name()
            )));
        }
        if context.dac_bypass_denied() {
            return Err(Error::NotAuthorized {
                permission: NodePermission::DacBypass.as_str().to_owned(),
            });
        }
        let actor = crate::access::nac::acting_did(context);
        if actor.is_some() && actor == self.node_did() {
            return Ok(true);
        }
        if let (Some(nac), Some(actor_did)) = (self.nac_manager(), actor.as_ref()) {
            // The status and the grant are decided together, from this
            // transaction's snapshot, and its commit validates both reads: a
            // NAC change that commits first fails the switch's commit, and
            // the re-run decides again on what committed. `None` covers a
            // snapshot without an active NAC: a switch that cannot read a
            // held `DacBypass` there is refused, as when NAC is off.
            if nac
                .decide_bound_in_txn(
                    acpstore.clone(),
                    actor_did,
                    &[NodePermission::DacBypass],
                    true,
                )
                .await
                .map_err(|error| Error::Acp(error.to_string()))?
                .is_some_and(|decided| decided.is_granted())
            {
                return Ok(true);
            }
        }
        Err(Error::NotAuthorized {
            permission: NodePermission::DacBypass.as_str().to_owned(),
        })
    }
}

/// Returns whether `replacement` already holds a live chunk for `(parent,
/// source_cid, hash)` written under `replacement`'s active schema version.
async fn has_active_replacement(
    replacement: &ChunkCollection,
    parent: &str,
    source_cid: &str,
    hash: &str,
) -> Result<bool> {
    let stored = replacement.stored_of(parent).await?;
    let Some(entries) = stored.get(hash) else {
        return Ok(false);
    };
    let target_version = replacement.collection.version_id();
    for entry in entries {
        if entry.source.as_deref() != Some(source_cid) {
            continue;
        }
        if replacement
            .collection
            .load_version(&replacement.datastore, entry.short_id)
            .await?
            .as_deref()
            == Some(target_version)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Collects `target_schema.version_id` and every intermediate ancestor version ID
/// between `old_version_id` (exclusive) and `target_schema` so multi-hop
/// activation (`V0 -> V2`) releases chunks deferred on intermediate versions (`V1`).
async fn collect_activated_versions(
    systemstore: &datastore::NamespaceView,
    old_version_id: &str,
    target_schema: &CollectionVersion,
) -> Result<Vec<String>> {
    let mut versions = vec![target_schema.version_id.clone()];
    let mut visited = RapidHashSet::default();
    visited.insert(target_schema.version_id.clone());
    let mut next_id = target_schema
        .previous_version
        .as_ref()
        .map(|prev| prev.source_collection_id.clone());
    let mut budget = workers::Budget::new(32);
    while let Some(version_id) = next_id {
        budget.spend(1).await;
        if version_id.is_empty()
            || version_id == old_version_id
            || !visited.insert(version_id.clone())
        {
            break;
        }
        versions.push(version_id.clone());
        let Some(schema) =
            crate::definition::loader::get_collection_by_version_id(systemstore, &version_id)
                .await?
        else {
            break;
        };
        next_id = schema
            .previous_version
            .map(|prev| prev.source_collection_id);
    }
    Ok(versions)
}

/// Builds a replacement chunk document under `collection`, preserving parent,
/// `sourceCID`, text, and content hash from the superseded chunk.
pub(crate) fn build_replacement_chunk(
    collection: &Collection,
    parent: &str,
    source_cid: &str,
    text: String,
    hash: &str,
) -> Result<Document> {
    let mut doc = chunk_document(collection, parent, text, hash)?;
    doc.set(
        CHUNK_SOURCE_CID_FIELD,
        NormalValue::String(source_cid.to_owned()),
    )
    .map_err(|error| Error::InvalidPatch(format!("chunk replacement sourceCID: {error}")))?;
    Ok(doc)
}

fn required<'a>(chunk: &'a Document, field: &str) -> Result<&'a str> {
    chunk
        .get(field)
        .and_then(NormalValue::as_str)
        .ok_or_else(|| {
            Error::InvalidPatch(format!("chunk {:?} has no readable {field}", chunk.id()))
        })
}

pub(crate) fn check_dimensions(collection: &Collection, doc: &Document) -> Result<()> {
    for index in collection
        .schema()
        .indexes
        .iter()
        .filter(|index| index.is_vector())
    {
        let Some((field, vector)) = index.fields.first().zip(index.vector()) else {
            continue;
        };
        if vector.dimensions == 0 {
            continue;
        }
        let Some(length) = doc.get(&field.name).and_then(NormalValue::scalar_array_len) else {
            continue;
        };
        if length != vector.dimensions as usize {
            return Err(Error::InvalidPatch(format!(
                "chunk embedding {}.{} returned {} dimensions, expected {}",
                collection.name(),
                field.name,
                length,
                vector.dimensions
            )));
        }
    }
    Ok(())
}
