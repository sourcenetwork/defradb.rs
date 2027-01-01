use super::*;

// A create's ID is assigned after its value is prepared. Preserve it for
// unique-violation errors, even when only a subset of fields was materialized.
fn index_input<'doc>(doc: &'doc Document, indexed: Option<&'doc mut Document>) -> &'doc Document {
    let Some(indexed) = indexed else {
        return doc;
    };
    if let Some(id) = doc.id() {
        indexed.set_id(id.clone());
    }
    indexed
}

impl Collection {
    /// Create a new document blob and update all indexes.
    ///
    /// The document must already carry its (genesis-CID-derived) DocID and
    /// the caller supplies the allocated short ID. Duplicate detection
    /// happens against the DocID mapping before this is called, so no
    /// blob-level existence check remains.
    pub async fn create_with_indexes(
        &self,
        datastore: &NamespaceView,
        doc: &Document,
        doc_short_id: u64,
        index_manager: &IndexManager,
    ) -> Result<DocID> {
        let prepared = self
            .prepare_create_value(datastore, doc, doc_short_id, index_manager, None)
            .await?;
        self.create_prepared_with_indexes(datastore, doc, doc_short_id, index_manager, prepared)
            .await
    }

    /// Create a document whose field blocks were precomputed (proof history).
    #[cfg(test)]
    pub(crate) async fn create_with_indexes_and_orders(
        &self,
        datastore: &NamespaceView,
        doc: &Document,
        doc_short_id: u64,
        index_manager: &IndexManager,
        orders: Option<&super::value::Priorities>,
    ) -> Result<DocID> {
        let prepared = self
            .prepare_create_value(datastore, doc, doc_short_id, index_manager, orders)
            .await?;
        self.create_prepared_with_indexes(datastore, doc, doc_short_id, index_manager, prepared)
            .await
    }

    /// A caller lending its transaction can continue after a refused create.
    /// Validate and encode once, before staging blocks or claiming the DocID.
    pub(crate) async fn prepare_create_value(
        &self,
        datastore: &NamespaceView,
        doc: &Document,
        doc_short_id: u64,
        index_manager: &IndexManager,
        orders: Option<&super::value::Priorities>,
    ) -> Result<value::PreparedValue> {
        self.validate_document(doc)?;
        self.validate_relation_ids(doc, None)?;
        self.prepare_document_value(
            datastore,
            doc_short_id,
            doc,
            true,
            orders,
            &index_manager.get_indexes(),
        )
        .await
    }

    pub(crate) async fn create_prepared_with_indexes(
        &self,
        datastore: &NamespaceView,
        doc: &Document,
        doc_short_id: u64,
        index_manager: &IndexManager,
        prepared: value::PreparedValue,
    ) -> Result<DocID> {
        let doc_id = doc
            .id()
            .cloned()
            .ok_or_else(|| Error::InvalidDocument("Document must have an ID".into()))?;

        self.claim_series(datastore, doc).await?;

        let mut indexed = self
            .store_prepared_value(datastore, doc_short_id, prepared)
            .await?;

        // Store schema version for lens migration support
        self.store_version(datastore, doc_short_id).await?;

        // Update indexes
        index_manager
            .on_document_create(
                datastore,
                index_input(doc, indexed.as_mut()),
                doc_short_id,
                &self.def,
            )
            .await?;

        crate::document_projection::project_document(datastore, self.name(), &doc_id.to_string())
            .await?;

        Ok(doc_id)
    }

    /// Update an existing document and maintain all indexes.
    ///
    /// This method wraps the standard update operation with index maintenance.
    pub async fn update_with_indexes(
        &self,
        datastore: &NamespaceView,
        doc: &Document,
        doc_short_id: u64,
        index_manager: &IndexManager,
    ) -> Result<()> {
        self.update_with_indexes_parts(datastore, doc, doc_short_id, index_manager, None, None)
            .await
    }

    /// With `update`, a partial update of those fields, written as operands
    /// ordered by the document heads it builds its blocks from, by the run of
    /// its write that decides; without, a structural rewrite of the whole
    /// value.
    pub(crate) async fn update_with_indexes_parts(
        &self,
        datastore: &NamespaceView,
        doc: &Document,
        doc_short_id: u64,
        index_manager: &IndexManager,
        update: Option<(
            &rapidhash::RapidHashSet<String>,
            &crate::block::builder::DocHeadsSnapshot,
            query::update_parts::Run,
        )>,
        proof_orders: Option<&super::value::Priorities>,
    ) -> Result<()> {
        let modified = update.map(|(fields, _, _)| fields);
        // Validate document against schema
        self.validate_document(doc)?;

        let doc_id = doc
            .id()
            .ok_or_else(|| Error::InvalidDocument("Document must have an ID".into()))?;

        if self.is_deleted(datastore, doc_short_id).await? {
            return Err(Error::DocumentNotFound(doc_id.to_string()));
        }

        let mut indexes = Vec::new();
        let old_doc = match update {
            Some((changed, _, run)) => {
                indexes = index_manager.get_indexes();
                // A causal field's operation counts in its old value, so the
                // write decides on it like on a set.
                let fields = run.written(
                    &self.crdts,
                    &self.def,
                    indexes.iter().copied(),
                    changed,
                    |name| {
                        doc.pending_op(name).is_some()
                            && self
                                .def
                                .field_by_name(name)
                                .and_then(|field| self.crdts.field(field.crdt_type))
                                .is_none_or(|crdt| crdt.blind_op())
                    },
                );
                self.get_with_datastore_fields(datastore, doc_short_id, doc_id, &fields)
                    .await?
            }
            None => {
                self.get_with_datastore(datastore, doc_short_id, doc_id)
                    .await?
            }
        };
        let old_doc = match old_doc {
            Some(doc) => doc,
            None => return Err(Error::DocumentNotFound(doc_id.to_string())),
        };

        self.validate_relation_ids(doc, Some(&old_doc))?;
        match modified {
            Some(changed) => self.validate_modified_immutable_fields(&old_doc, doc, changed)?,
            None => self.validate_immutable_fields_unchanged(&old_doc, doc)?,
        }

        let series_changed =
            modified.is_none_or(|changed| changed.contains(crate::downsample::SERIES_FIELD));
        if series_changed {
            self.release_series(datastore, &old_doc).await?;
            self.claim_series(datastore, doc).await?;
        }

        if let Some(orders) = proof_orders {
            if !self
                .merge_resolved_document_value(datastore, doc_short_id, doc, orders)
                .await?
            {
                self.put_document_value(datastore, doc_short_id, doc, false, Some(orders))
                    .await?;
            }
            self.store_version(datastore, doc_short_id).await?;
            match modified {
                Some(changed) => {
                    // Mutation callers may hold a document fetched before this
                    // transaction began. For touched composite indexes, use
                    // fresh values for their unmodified components while
                    // preserving the caller's patch fields.
                    let mut indexed_new_doc = doc.clone();
                    for index in index_manager.get_indexes() {
                        if !index
                            .fields
                            .iter()
                            .any(|field| changed.contains(&field.name))
                        {
                            continue;
                        }
                        for field in &index.fields {
                            if changed.contains(&field.name) {
                                continue;
                            }
                            indexed_new_doc.set_unchecked(
                                field.name.clone(),
                                old_doc
                                    .get(&field.name)
                                    .cloned()
                                    .unwrap_or(NormalValue::Null),
                            );
                        }
                    }
                    index_manager
                        .on_document_update_modified(
                            datastore,
                            &old_doc,
                            &indexed_new_doc,
                            doc_short_id,
                            &self.def,
                            changed,
                        )
                        .await?;
                }
                None => {
                    self.replace_with_indexes(
                        datastore,
                        &old_doc,
                        doc,
                        doc_short_id,
                        index_manager,
                    )
                    .await?;
                }
            }
        } else {
            match update {
                Some((changed, heads, _)) => {
                    indexes.retain(|index| {
                        index
                            .fields
                            .iter()
                            .any(|field| changed.contains(&field.name))
                            && !index_manager.is_deferred(index, &self.def)
                    });
                    let mut indexed = self
                        .merge_local_document_value(
                            datastore,
                            doc_short_id,
                            doc,
                            changed,
                            heads,
                            &indexes,
                        )
                        .await?;
                    self.store_version(datastore, doc_short_id).await?;
                    index_manager
                        .on_document_update_modified(
                            datastore,
                            &old_doc,
                            index_input(doc, indexed.as_mut()),
                            doc_short_id,
                            &self.def,
                            changed,
                        )
                        .await?;
                }
                None => {
                    self.replace_with_indexes(
                        datastore,
                        &old_doc,
                        doc,
                        doc_short_id,
                        index_manager,
                    )
                    .await?;
                }
            }
        }
        crate::document_projection::project_document(datastore, self.name(), &doc_id.to_string())
            .await?;
        Ok(())
    }

    pub(crate) async fn replace_with_indexes(
        &self,
        datastore: &NamespaceView,
        old_doc: &Document,
        doc: &Document,
        doc_short_id: u64,
        index_manager: &IndexManager,
    ) -> Result<()> {
        let mut indexes = index_manager.get_indexes();
        indexes.retain(|index| !index_manager.is_deferred(index, &self.def));
        let mut indexed = self
            .put_indexed_update(datastore, doc_short_id, doc, None, &indexes)
            .await?;
        self.store_version(datastore, doc_short_id).await?;
        index_manager
            .on_document_update(
                datastore,
                old_doc,
                index_input(doc, indexed.as_mut()),
                doc_short_id,
                &self.def,
            )
            .await?;
        Ok(())
    }

    /// Delete a document and update all indexes.
    ///
    /// This uses logical deletion: the document data remains in storage but a
    /// deletion marker is set. This allows `showDeleted: true` queries to still
    /// return the document with `_deleted: true`.
    pub async fn delete_with_indexes(
        &self,
        datastore: &NamespaceView,
        doc_id: &DocID,
        doc_short_id: u64,
        index_manager: &IndexManager,
    ) -> Result<bool> {
        self.delete_with_indexes_checked(datastore, doc_id, doc_short_id, index_manager, true)
            .await
    }

    /// Like [`Self::delete_with_indexes`], but allows deleting a document from a
    /// version that the current transaction itself just superseded (e.g. an
    /// embedding switch deleting old-generation chunks in the same transaction
    /// that activated the new generation).
    pub(crate) async fn delete_superseded_with_indexes(
        &self,
        datastore: &NamespaceView,
        doc_id: &DocID,
        doc_short_id: u64,
        index_manager: &IndexManager,
    ) -> Result<bool> {
        self.delete_with_indexes_checked(datastore, doc_id, doc_short_id, index_manager, false)
            .await
    }

    async fn delete_with_indexes_checked(
        &self,
        datastore: &NamespaceView,
        doc_id: &DocID,
        doc_short_id: u64,
        index_manager: &IndexManager,
        require_current: bool,
    ) -> Result<bool> {
        self.validate_write_definition(datastore, require_current)
            .await?;

        let key = self.doc_key(doc_short_id);
        let deleted_key = self.deleted_key(doc_short_id);

        // Check if already deleted
        if datastore.has(&deleted_key).await.map_err(Error::from)? {
            return Ok(false); // Already deleted
        }

        // Get the document for index cleanup
        let doc = match datastore.get(&key).await.map_err(Error::from)? {
            Some(bytes) => {
                let mut d =
                    crdt::stored::document_from_storage(&bytes, self.schema_arc(), &self.crdts)?;
                d.set_id(doc_id.clone());
                d
            }
            None => return Ok(false),
        };

        self.release_series(datastore, &doc).await?;

        if self.def.is_dagless {
            // No peer can merge into this document again, so nothing needs a
            // marker: the value and the identity go with it. A writer that
            // resolved the DocID read its mapping validated, and conflicts.
            datastore.delete(&key).await.map_err(Error::from)?;
            self.delete_version(datastore, doc_short_id).await?;
            let systemstore = datastore.sibling(storage::namespace::Namespace::Systemstore);
            crate::docid::map::delete_doc_id_mappings(&systemstore, doc_short_id).await?;
        } else {
            // Set deletion marker (logical delete, keep document data)
            datastore
                .set(&deleted_key, &[DELETED_MARKER])
                .await
                .map_err(Error::from)?;
        }

        // Update indexes (remove from indexes since doc is now "deleted")
        index_manager
            .on_document_delete(datastore, &doc, doc_short_id, &self.def)
            .await?;

        crate::document_projection::project_document(datastore, self.name(), &doc_id.to_string())
            .await?;

        Ok(true)
    }

    /// Before the marker distinguished the two operations, only a logical
    /// delete published a composite tombstone. It ends this short ID's life
    /// even alongside a concurrent edit. A truncate only hid the value.
    async fn legacy_cleanup_pending(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
    ) -> Result<bool> {
        use crate::block::heads::document;
        use defra_core::block::{CrdtDelta, DocumentStatus};
        use storage::namespace::Namespace;

        if self.def.is_dagless {
            // A dagless delete removed the value and mapping without a marker.
            return Ok(true);
        }
        let heads = document::load(&datastore.sibling(Namespace::Headstore), doc_short_id).await?;
        let blocks = datastore.sibling(Namespace::Blockstore);
        for (name, _) in heads.live() {
            let Some(("C", cid)) = document::parse_name(name) else {
                continue;
            };
            let block = crate::block::cleanup::load_block(&blocks, &cid)
                .await?
                .ok_or(Error::PreviousBlockNotFound(cid))?;
            if matches!(block.delta, CrdtDelta::Composite(delta) if delta.status == DocumentStatus::Deleted as u8)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Read the value that still owns index entries, including a row hidden
    /// by full truncate before its separate cleanup transaction ran.
    pub(crate) async fn indexed_document(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        doc_id: &DocID,
        deleted_key: &[u8],
    ) -> Result<Option<Document>> {
        let pending = match datastore.get(deleted_key).await?.as_deref() {
            None | Some([TRUNCATE_MARKER]) => true,
            Some([LEGACY_DELETED_MARKER]) => {
                self.legacy_cleanup_pending(datastore, doc_short_id).await?
            }
            Some(_) => false,
        };
        if !pending {
            return Ok(None);
        }
        self.get_with_datastore_include_deleted(datastore, doc_short_id, doc_id, false)
            .await
            .map(|value| value.map(|(doc, _)| doc))
    }

    /// Hide the document for full truncate without reading its value. An
    /// existing marker keeps its meaning: a logical delete already removed
    /// the index entries, whereas a previous truncate still owes that work.
    pub(crate) async fn set_deletion_marker(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
    ) -> Result<()> {
        if self.def.is_dagless {
            // What a dagless writer reads to tell a deleted document.
            self.delete_version(datastore, doc_short_id).await?;
        }
        let key = self.deleted_key(doc_short_id);
        if !datastore.has(&key).await? {
            datastore.set(&key, &[TRUNCATE_MARKER]).await?;
        }
        Ok(())
    }

    /// Check if a document is deleted, in a read the commit validates.
    pub async fn is_deleted(&self, datastore: &NamespaceView, doc_short_id: u64) -> Result<bool> {
        if self.def.is_dagless {
            // A dagless delete leaves no marker: it removes the version.
            let version_key = self.version_key(doc_short_id);
            return Ok(!datastore.has(&version_key).await.map_err(Error::from)?);
        }
        let deleted_key = self.deleted_key(doc_short_id);
        datastore.has(&deleted_key).await.map_err(Error::from)
    }
}
