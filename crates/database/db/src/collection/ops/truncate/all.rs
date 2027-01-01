use std::sync::Arc;

use super::*;

const CHUNK_SIZE: usize = 1000;

async fn delete_doc_prefix(
    datastore: &datastore::NamespaceView,
    prefix: Vec<u8>,
) -> Result<Vec<u64>> {
    use storage::keys::doc_id_index::decode_doc_short_id;

    let prefix_len = prefix.len();
    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(Error::from)?;
    let mut keys = Vec::new();
    let mut doc_short_ids = Vec::new();
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        if let Ok(doc_short_id) = decode_doc_short_id(&pair.key[prefix_len..]) {
            doc_short_ids.push(doc_short_id);
        }
        keys.push(pair.key.to_vec());
    }
    iter.close().await.map_err(Error::Storage)?;
    for key in keys {
        datastore.delete(&key).await.map_err(Error::from)?;
    }
    Ok(doc_short_ids)
}

impl crate::database::DB {
    /// Delete every document of `collection`, with its heads, blocks and
    /// index entries, keeping the collection; the number of documents.
    ///
    /// Deletes run in chunks, so no one transaction holds the whole write set.
    pub(super) async fn truncate_all(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &Collection,
    ) -> Result<usize> {
        // `@chunk` collections go first. If a parent is written meanwhile, the worst
        // case is stray chunks no parent shows. Each chunk write still authorizes
        // against the parent collection's ID inside its write transaction.
        let auth_collection_id = collection.collection_id();
        for chunked in &collection.schema().chunked_fields {
            let name = chunked.collection(collection.name());
            let chunks_col = self
                .get_collection(&name)?
                .ok_or(Error::CollectionNotFound(name))?;
            self.truncate_documents(context, auth_collection_id, &chunks_col)
                .await?;
        }
        self.truncate_documents(context, auth_collection_id, collection)
            .await
    }

    /// Every document is marked deleted before any chunk is purged. A purge
    /// deletes the keys writers merge into, so a writer committing during a
    /// purge attempt would make it run again; once the markers commit, no
    /// local writer of these documents can commit, and each purge attempt
    /// meets only creates, deletes and merges from peers
    /// (proofs/tla/TruncateUnderWriters.tla).
    async fn truncate_documents(
        self: &Arc<Self>,
        context: &RequestContext,
        auth_collection_id: &str,
        collection: &Collection,
    ) -> Result<usize> {
        let root = collection.resolved_root_id();
        let (doc_ids, arrival_head) = self
            .collect_doc_short_ids(context, auth_collection_id, collection)
            .await?;
        for chunk in doc_ids.chunks(CHUNK_SIZE) {
            self.mark_chunk_deleted(context, auth_collection_id, collection, chunk)
                .await?;
        }
        // Publish only the marked snapshot, before purge lets a DocID return.
        // Without markers this is the first write and needs its own check.
        let auth = doc_ids
            .is_empty()
            .then(|| (context.clone(), auth_collection_id.to_owned()));
        let db = Arc::clone(self);
        self.transact_db(move |txn| {
            let db = Arc::clone(&db);
            let auth = auth.clone();
            Box::pin(async move {
                if let Some((context, id)) = auth {
                    db.check_collection_access_in_txn(
                        &context,
                        txn.acpstore()?,
                        &id,
                        acp::nac::NodePermission::CollectionTruncate,
                    )
                    .await?;
                }
                crate::event::arrivals::retire(&txn.systemstore()?, root, arrival_head).await
            })
        })
        .await?;
        for chunk in doc_ids.chunks(CHUNK_SIZE) {
            self.truncate_chunk(collection, chunk).await?;
        }
        // When there were no documents to mark (e.g. a materialized view cache
        // or SE-only replicator entries), authorize the metadata write inside
        // its committing transaction. When deletion markers already committed
        // above, finish purging the already-authorized delete without stranding
        // marked documents' blocks.
        let metadata_auth = doc_ids.is_empty().then_some((context, auth_collection_id));
        self.truncate_collection_metadata(metadata_auth, collection)
            .await?;
        // Clean deferred state only for documents that no longer exist:
        // each page asks that in its own transaction, so a create that
        // committed while the chunks went keeps the work it owes.
        self.truncate_deferred_indexes(collection).await?;
        // Retire references to deleted blocks before reclaiming arrival rows:
        // even a failed reclamation must leave update readers able to resync.
        crate::event::update_retention::drop_rows(self, root).await?;
        crate::event::arrivals::drop_rows(self, root, arrival_head).await?;
        Ok(doc_ids.len())
    }

    /// Capture the document list and the arrival head in one snapshot.
    async fn collect_doc_short_ids(
        self: &Arc<Self>,
        context: &RequestContext,
        auth_collection_id: &str,
        collection: &Collection,
    ) -> Result<(Vec<u64>, u64)> {
        use storage::keys::doc_id_index::decode_doc_short_id;

        let db = Arc::clone(self);
        let context = context.clone();
        let auth_collection_id = auth_collection_id.to_owned();
        let root = collection.resolved_root_id();
        let prefix = collection.collection_key_prefix();
        self.transact_db(move |txn| {
            let db = Arc::clone(&db);
            let context = context.clone();
            let auth_collection_id = auth_collection_id.clone();
            let prefix = prefix.clone();
            Box::pin(async move {
                db.check_collection_access_in_txn(
                    &context,
                    txn.acpstore()?,
                    &auth_collection_id,
                    acp::nac::NodePermission::CollectionTruncate,
                )
                .await?;
                let prefix_len = prefix.len();
                let opts = IterOptions::new().with_prefix(prefix).with_keys_only(true);
                let mut iter = txn.datastore()?.iterator(opts).await?;
                let mut ids = Vec::new();
                while let Some(pair) = iter.next().await? {
                    if let Ok(id) = decode_doc_short_id(&pair.key[prefix_len..]) {
                        ids.push(id);
                    }
                }
                iter.close().await?;
                let through = crate::event::arrivals::head(&txn.systemstore()?, root).await?;
                Ok((ids, through))
            })
        })
        .await
    }

    /// Set the deletion marker of a chunk of documents in one engine-retried
    /// transaction. It checks for prior markers, not the documents writers
    /// update, so a concurrent update cannot make it run again.
    async fn mark_chunk_deleted(
        self: &Arc<Self>,
        context: &RequestContext,
        auth_collection_id: &str,
        collection: &Collection,
        doc_short_ids: &[u64],
    ) -> Result<()> {
        let db = Arc::clone(self);
        let context = context.clone();
        let auth_collection_id = auth_collection_id.to_owned();
        let collection = collection.clone();
        let doc_short_ids = doc_short_ids.to_vec();
        self.transact_db(move |txn| {
            let db = Arc::clone(&db);
            let context = context.clone();
            let auth_collection_id = auth_collection_id.clone();
            let collection = collection.clone();
            let doc_short_ids = doc_short_ids.clone();
            Box::pin(async move {
                db.check_collection_access_in_txn(
                    &context,
                    txn.acpstore()?,
                    &auth_collection_id,
                    acp::nac::NodePermission::CollectionTruncate,
                )
                .await?;
                let datastore = txn.datastore()?;
                // The bitmap mark commits with the deletion marker, so a stop
                // before the purge cannot leave a count above what reads see.
                for &doc_short_id in &doc_short_ids {
                    collection
                        .set_deletion_marker(&datastore, doc_short_id)
                        .await?;
                }
                crate::docid::bitmap::remove_many(
                    &datastore,
                    collection.schema(),
                    doc_short_ids.iter().copied(),
                )
                .await?;
                Ok(())
            })
        })
        .await
    }

    /// Delete data for a chunk of doc short IDs in one engine-retried write
    /// transaction: a conflict on an owner scan runs the chunk again.
    async fn truncate_chunk(
        self: &Arc<Self>,
        collection: &Collection,
        doc_short_ids: &[u64],
    ) -> Result<()> {
        let collection = collection.clone();
        let doc_short_ids = doc_short_ids.to_vec();
        self.transact_db(move |txn| {
            let collection = collection.clone();
            let doc_short_ids = doc_short_ids.clone();
            Box::pin(async move { Self::truncate_chunk_in(txn, &collection, &doc_short_ids).await })
        })
        .await
    }

    // The marker already hides the row. Read its retained series before
    // dropping the blob; only the canonical owner can release the claim.
    async fn release_truncated_series(
        collection: &Collection,
        datastore: &datastore::NamespaceView,
        short_id: u64,
        doc_id: &str,
    ) -> Result<()> {
        let id = document::DocID::from_string(doc_id)?;
        if let Some((doc, _)) = collection
            .get_with_datastore_include_deleted(datastore, short_id, &id, false)
            .await?
        {
            collection.release_series(datastore, &doc).await?;
        }
        Ok(())
    }

    async fn truncate_chunk_in(
        txn: &DbTxn,
        collection: &Collection,
        doc_short_ids: &[u64],
    ) -> Result<()> {
        use storage::keys::HeadstorePriorityKey;

        let datastore = txn.datastore()?;
        let headstore = txn.headstore()?;
        let blockstore = txn.blockstore()?;
        let systemstore = txn.systemstore()?;
        for &doc_short_id in doc_short_ids {
            let canonical = crate::docid::map::get_doc_id(&systemstore, doc_short_id).await?;
            if collection.schema().downsample_source.is_some() {
                if let Some(id) = &canonical {
                    Self::release_truncated_series(collection, &datastore, doc_short_id, id)
                        .await?;
                }
            }
            for key in [
                collection.doc_key(doc_short_id),
                collection.deleted_key(doc_short_id),
                collection.version_key(doc_short_id),
            ] {
                datastore.delete(&key).await.map_err(Error::from)?;
            }

            let heads = crate::block::heads::document::load(&headstore, doc_short_id).await?;
            let block_cids = crate::block::heads::document::live_cids(&heads);
            headstore
                .delete(&crate::block::heads::document::set_key(doc_short_id))
                .await
                .map_err(Error::from)?;
            delete_prefix(
                &headstore,
                HeadstorePriorityKey::document_prefix(doc_short_id),
            )
            .await?;
            crate::read::related_history::forget(&systemstore, doc_short_id).await?;

            let doc_id = match canonical {
                Some(doc_id) => doc_id,
                // A dagless delete that committed after the documents were
                // listed took the identity with it, and there are no blocks.
                None if collection.schema().is_dagless => continue,
                None => {
                    return Err(Error::InvalidDocument(format!(
                        "document short ID {doc_short_id} has no canonical DocID"
                    )))
                }
            };
            crate::document_projection::project_document(&(datastore), collection.name(), &doc_id)
                .await?;
            crate::block::cleanup::delete_owned_dag(
                &blockstore,
                &systemstore,
                &block_cids,
                &doc_id,
            )
            .await?;

            // Clear the identity mappings so recreating identical content
            // does not trip the create duplicate check.
            crate::docid::map::delete_doc_id_mappings(&systemstore, doc_short_id).await?;
        }
        let note = crate::sync_query::NoteTo {
            collection_root_id: collection.resolved_root_id(),
            requests: txn.owed_requests(),
        };
        crate::sync_query::note_many(&headstore, note, doc_short_ids).await?;
        Ok(())
    }

    /// Delete collection-level metadata (index entries, collection heads and
    /// the collection DAG) in one engine-retried write transaction.
    async fn truncate_collection_metadata(
        self: &Arc<Self>,
        auth: Option<(&RequestContext, &str)>,
        collection: &Collection,
    ) -> Result<()> {
        let db = Arc::clone(self);
        let auth = auth.map(|(ctx, cid)| (ctx.clone(), cid.to_owned()));
        let collection = collection.clone();
        // A truncated view serves a new, empty generation, its ID taken
        // before the transaction so a re-run reuses it.
        let view_generation = match collection.schema().query {
            Some(_) => Some(self.allocate_view_generation().await?),
            None => None,
        };
        self.transact_db(move |txn| {
            let db = Arc::clone(&db);
            let auth = auth.clone();
            let collection = collection.clone();
            Box::pin(async move {
                if let Some((context, auth_collection_id)) = auth {
                    db.check_collection_access_in_txn(
                        &context,
                        txn.acpstore()?,
                        &auth_collection_id,
                        acp::nac::NodePermission::CollectionTruncate,
                    )
                    .await?;
                }
                Self::truncate_metadata_in(txn, &collection, view_generation).await
            })
        })
        .await
    }

    /// Notes, for the collection's sync queries, the documents created after
    /// the truncate collected its short IDs: the prefix delete below removes
    /// their values too, and no other write of theirs says so.
    async fn note_created_during_truncate(txn: &DbTxn, collection: &Collection) -> Result<()> {
        use storage::keys::doc_id_index::decode_doc_short_id;

        let datastore = txn.datastore()?;
        let headstore = txn.headstore()?;
        let prefix = collection.collection_key_prefix();
        let mut iter = datastore
            .iterator(IterOptions::new().with_prefix(prefix.clone()))
            .await
            .map_err(Error::from)?;
        let mut last = None;
        let mut created = Vec::new();
        while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
            if let Ok(doc_short_id) = decode_doc_short_id(&pair.key[prefix.len()..]) {
                if last != Some(doc_short_id) {
                    created.push(doc_short_id);
                    last = Some(doc_short_id);
                }
            }
        }
        iter.close().await.map_err(Error::Storage)?;
        // The final prefix deletion removes these rows too. Compare each
        // owner rather than clearing claims for the whole namespace.
        if collection.schema().downsample_source.is_some() && !created.is_empty() {
            let systemstore = txn.systemstore()?;
            for &short_id in &created {
                if let Some(id) = crate::docid::map::get_doc_id(&systemstore, short_id).await? {
                    Self::release_truncated_series(collection, &datastore, short_id, &id).await?;
                }
            }
        }
        let note = crate::sync_query::NoteTo {
            collection_root_id: collection.resolved_root_id(),
            requests: txn.owed_requests(),
        };
        crate::sync_query::note_many(&headstore, note, &created).await?;
        Ok(())
    }

    async fn truncate_metadata_in(
        txn: &DbTxn,
        collection: &Collection,
        view_generation: Option<u64>,
    ) -> Result<()> {
        use storage::index::FullTextIndex;
        use storage::keys::datastore::ViewCacheKey;
        use storage::keys::view::{ViewEntryCountKey, ViewPositionKey};
        use storage::keys::{
            DatastoreSE, HeadstoreColPublishedKey, HeadstoreColSetKey, IndexDataStoreKey,
        };

        let collection_id = collection.collection_id();
        let short_id = collection.resolved_root_id();

        let datastore = txn.datastore()?;
        let headstore = txn.headstore()?;
        let blockstore = txn.blockstore()?;
        let systemstore = txn.systemstore()?;

        // Every version's definition is read in this transaction, after the
        // chunks, so it lists any index that can hold an entry for a deleted
        // document (proofs/tla/TruncateIndexCleanup.tla). Versions, not the
        // one the truncate began with: a patch can activate another meanwhile,
        // and an index can be added through it.
        let versions = crate::definition::loader::get_collections_by_collection_id(
            &systemstore,
            collection_id,
        )
        .await?;
        let mut ordered_ids: Vec<u32> = versions
            .iter()
            .flat_map(|version| version.indexes.iter())
            .filter(|index| index.is_ordered())
            .map(|index| index.id)
            .collect();
        ordered_ids.sort_unstable();
        ordered_ids.dedup();
        // A full-text index reaches the definition two ways: an SDL directive
        // keeps it in `fulltext_indexes` under a field-derived ID, an index
        // created through the API records it in `indexes` under an allocated
        // one. Both key their entries the same way, so both are swept.
        let mut fulltext_ids: Vec<u32> = versions
            .iter()
            .flat_map(|version| {
                version
                    .fulltext_indexes
                    .iter()
                    .map(|fulltext| crate::index::fulltext_index_id(&fulltext.field_name))
                    .chain(
                        version
                            .indexes
                            .iter()
                            .filter(|index| index.fulltext().is_some())
                            .map(|index| index.id),
                    )
            })
            .collect();
        fulltext_ids.sort_unstable();
        fulltext_ids.dedup();

        // Index entries go one declared index at a time, failed builds
        // included: a short ID below 240 is one raw byte, so the collection's
        // own prefix can be the start of another family (`/d/` for short ID
        // 100) and cover every collection's keys (proofs/lean/IndexPrefix.lean).
        for index_id in ordered_ids {
            delete_prefix(
                &datastore,
                IndexDataStoreKey::index_prefix(short_id, index_id),
            )
            .await?;
        }
        // A full-text prefix covers its postings, its legacy `_stats` key and
        // every statistics shard, so one sweep resets the corpus a later BM25
        // score is computed over.
        for index_id in fulltext_ids {
            delete_prefix(&datastore, FullTextIndex::prefix_for(short_id, index_id)).await?;
        }
        // Searchable-encryption artifacts, including those a replicator
        // received for documents it may not hold (Go collection_truncate.go).
        delete_prefix(&datastore, DatastoreSE::collection_prefix(collection_id)).await?;
        // A materialized view's rows live in its cache, or for a Single
        // view in its position keys and their entry counts, not as documents.
        delete_prefix(&datastore, ViewCacheKey::collection_prefix(short_id)).await?;
        delete_prefix(&datastore, ViewPositionKey::view_prefix(short_id)).await?;
        delete_prefix(&headstore, ViewEntryCountKey::view_prefix(short_id)).await?;
        views::tree::drop_trees(&headstore, short_id).await?;
        if let Some(generation) = view_generation {
            let view = collection.schema();
            let record = views::generation::read_record(&headstore, short_id).await?;
            if views::generation::running_switch(&record).is_some() {
                // A switch has no task of its own to end its action.
                crate::database::action::delete_refresh_records(&txn.systemstore()?, collection_id)
                    .await?;
            }
            views::generation::truncate(
                &headstore,
                short_id,
                views::generation::Generation {
                    id: generation,
                    version_id: view.version_id.clone(),
                    role: views::role::ViewRole::Maintains,
                    sources: Vec::new(),
                },
                !view.view_storage.is_stored(),
            )
            .await?;
            views::tree::start(&headstore, short_id, generation, view.view_storage).await?;
        }

        // Collect block CIDs from the collection's heads, then delete them
        // with the guards that record their publication.
        let block_cids = crate::block::heads::live_collection_heads(&headstore, short_id)
            .await?
            .live;
        headstore
            .delete(&HeadstoreColSetKey::new(short_id).bytes())
            .await
            .map_err(Error::from)?;
        delete_prefix(
            &headstore,
            HeadstoreColPublishedKey::collection_prefix(short_id),
        )
        .await?;

        crate::block::cleanup::delete_owned_dag(&blockstore, &systemstore, &block_cids, "").await?;

        Self::note_created_during_truncate(txn, collection).await?;
        let mut doc_prefix = storage::keys::DOC_KEY_PREFIX.to_vec();
        doc_prefix.extend_from_slice(collection_id.as_bytes());
        doc_prefix.push(storage::keys::SEPARATOR);
        let swept_doc_ids = delete_doc_prefix(&datastore, doc_prefix).await?;
        for chunk in swept_doc_ids.chunks(CHUNK_SIZE) {
            crate::docid::bitmap::remove_many(
                &datastore,
                collection.schema(),
                chunk.iter().copied(),
            )
            .await?;
            // The swept rows were created after the snapshot, so `truncate_chunk_in`
            // never saw them. Clearing their mappings and heads here keeps the
            // bitmap in step with them: a later update block for one of these
            // DocIDs would otherwise resolve to the old short ID, find the heads,
            // write the row back, and mark the dead ID live, which `add` cannot undo.
            for &doc_short_id in chunk {
                crate::docid::map::delete_doc_id_mappings(&systemstore, doc_short_id).await?;
                headstore
                    .delete(&crate::block::heads::document::set_key(doc_short_id))
                    .await
                    .map_err(Error::from)?;
            }
        }
        for prefix in ["/del/", "/v/"] {
            delete_prefix(&datastore, format!("{prefix}{collection_id}/").into_bytes()).await?;
        }
        Ok(())
    }
}
