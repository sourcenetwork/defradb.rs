use super::*;
use crate::collection::CollectionRoots;
use rapidhash::HashMapExt;
use storage::corekv::OnCommit;

pub(super) struct NewCollections {
    pub(super) schemas: Vec<CollectionVersion>,
    pub(super) roots: Option<CollectionRoots>,
}

impl crate::database::DB {
    /// Create a collection within an existing transaction.
    ///
    /// This method validates the collection schema, assigns a unique short ID,
    /// stores the schema in the systemstore, and stores field/collection blocks
    /// in the blockstore for P2P sync.
    ///
    /// # Arguments
    ///
    /// * `txn` - The transaction to use
    /// * `schema` - The collection schema (will be validated and potentially modified)
    ///
    /// # Returns
    ///
    /// The finalized schema with assigned short ID and field IDs.
    ///
    /// # Errors
    ///
    /// - `InvalidCollectionName` if the collection name is invalid
    /// - `CollectionAlreadyExists` if a collection with this name already exists
    #[instrument(skip(self, txn, schema, roots), fields(collection = %schema.name), name = "db.create_collection")]
    pub(crate) async fn create_collection_with_txn(
        &self,
        txn: &DbTxn,
        mut schema: CollectionVersion,
        roots: Option<&mut CollectionRoots>,
    ) -> Result<CollectionVersion> {
        // Validate collection name
        let collection_name = CollectionName::new(&schema.name)?;

        // Validate schema (includes policy validation for path traversal prevention)
        schema.validate()?;
        Collection::validate_default_values(&schema)?;
        let name = collection_name.as_str().to_string();

        // For views, regenerate version_id to include query_select in the CID
        // (matching Go's saveBlocks which includes querySelect in the delta).
        // This must happen before any systemstore writes that use version_id.
        // The view's other types still name this one by the ID the parser gave
        // it, kept here.
        let mut parsed_version_id = None;
        if schema.query.is_some() {
            let (qs_bytes, qt_cid) = if let Some(ref qs) = schema.query {
                let select_json = schema::query_select_json_bytes(&qs.query).unwrap_or_default();
                let transform_cid = qs
                    .transform
                    .as_ref()
                    .and_then(|t| cid::Cid::try_from(t.as_str()).ok());
                (Some(select_json), transform_cid)
            } else {
                (None, None)
            };

            // Regenerate field CIDs to compute the correct version_id
            let mut sorted: Vec<&schema::FieldDescription> =
                schema.fields.iter().filter(|f| !f.id.is_empty()).collect();
            sorted.sort_by(|a, b| {
                if a.name == "_docID" {
                    std::cmp::Ordering::Less
                } else if b.name == "_docID" {
                    std::cmp::Ordering::Greater
                } else {
                    a.name.cmp(&b.name)
                }
            });
            let commitments = schema::Commitments::of(&schema);
            let mut fld_cids = Vec::new();
            for field in &sorted {
                if let Ok(cid) =
                    schema::generate_field_cid_with_priority(field, 1, commitments.is_governed())
                {
                    fld_cids.push(cid);
                }
            }

            if let Ok(new_cid) = schema::generate_collection_cid_full_with_query(
                Some(&schema.name),
                &fld_cids,
                1,
                &[],
                qs_bytes.as_deref(),
                qt_cid.as_ref(),
                commitments,
            ) {
                let new_version_id = new_cid.to_string();
                let old_version_id = schema.version_id.clone();
                parsed_version_id = Some(old_version_id.clone());
                schema.version_id = new_version_id.clone();
                if schema.collection_id == old_version_id {
                    schema.collection_id = new_version_id;
                }
            }
        }

        let version_id = &schema.version_id.clone();
        let collection_id = &schema.collection_id.clone();

        // Check if collection exists in txn cache or store. Go's collection
        // repository forbids a collection as soon as its last local version is
        // deleted, even for transactions whose storage snapshot still contains
        // the old schema. Allow those transactions to redeclare it.
        if let Some(existing) = txn.get_collection(&name).await? {
            if self.is_collection_forbidden(existing.collection_id())? {
                txn.uncache_collection(&name);
            } else {
                return Err(Error::CollectionAlreadyExists(name));
            }
        }

        let systemstore = txn.systemstore()?;

        crate::definition::migration::format::ensure_index_format_for_collection_creation(
            &systemstore,
        )
        .await?;

        let short_id = self
            .assign_collection_root(&systemstore, collection_id, roots)
            .await?;
        schema.root_id = short_id;

        // Re-assign index IDs from the persistent sequence so they start at 1.
        // The SDL parser assigns placeholder IDs based on field_id_counter, but
        // Go assigns them via IndexManager.next_index_id() which uses a per-collection
        // sequence key. We replicate that here so IDs match Go exactly.
        if !schema.indexes.is_empty() {
            let seq_key = IndexIDSequenceKey::new(format!("{}", short_id));
            let key_bytes = seq_key.bytes();
            let mut current: u32 = match systemstore.get(&key_bytes).await.map_err(Error::from)? {
                Some(bytes) if bytes.len() == 4 => {
                    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
                }
                _ => 0,
            };
            for idx in &mut schema.indexes {
                current += 1;
                idx.id = current;
            }
            systemstore
                .set(&key_bytes, &current.to_be_bytes())
                .await
                .map_err(Error::from)?;
        }

        crate::collection::parts::prepare(self.store().as_ref(), &systemstore, &schema).await?;

        // 1. Store full schema at /collection/id/{version_id}
        let collection_key = CollectionKey::new(version_id.as_str());
        if let Some(existing) =
            crate::definition::loader::get_collection_by_version_id(&systemstore, version_id)
                .await?
                .filter(|existing| {
                    existing.is_placeholder && existing.collection_id != *collection_id
                })
        {
            systemstore
                .delete(&CollectionVersionKey::new(&existing.collection_id, version_id).bytes())
                .await
                .map_err(Error::from)?;
        }
        let data = crate::definition::stored_definition(&schema)?;
        systemstore
            .set(&collection_key.bytes(), &data)
            .await
            .map_err(Error::from)?;

        // Store field and collection definition blocks in blockstore for Bitswap sync.
        // Go stores these blocks so peers can fetch them via Bitswap during collection version sync.
        let blockstore = txn.blockstore()?;

        // Store each field definition block
        // IMPORTANT: Go uses priority=1 for ALL fields during AddCollection (not incrementing).
        // This was verified by comparing actual Go AddCollection output with manual CID generation.
        // Only fields with non-empty FieldID are stored (secondary relations are excluded).
        // Fields must be sorted: _docID first, then alphabetically by name (matches Go).
        let mut sorted_fields: Vec<&schema::FieldDescription> =
            schema.fields.iter().filter(|f| !f.id.is_empty()).collect();
        sorted_fields.sort_by(|a, b| {
            if a.name == "_docID" {
                std::cmp::Ordering::Less
            } else if b.name == "_docID" {
                std::cmp::Ordering::Greater
            } else {
                a.name.cmp(&b.name)
            }
        });

        let commitments = schema::Commitments::of(&schema);
        let mut field_cids = Vec::with_capacity(sorted_fields.len());
        for field in &sorted_fields {
            // Generate field block with priority=1 (matches Go)
            match schema::generate_field_block_with_priority_and_heads(
                field,
                1,
                &[],
                commitments.is_governed(),
            ) {
                Ok(block_with_cid) => {
                    blockstore
                        .set(&block_with_cid.cid.to_bytes(), &block_with_cid.bytes)
                        .await
                        .map_err(Error::from)?;
                    field_cids.push(block_with_cid.cid);
                }
                Err(e) => {
                    tracing::warn!(
                        field_name = %field.name,
                        error = %e,
                        "Failed to generate field block CID"
                    );
                }
            }
        }

        // Store the collection definition block.
        // For views, include query_select and query_transform so the stored block's
        // CID matches the version_id (which was computed with these fields).
        let (qs_bytes_for_block, qt_cid_for_block) = if let Some(ref qs) = schema.query {
            let select_json = schema::query_select_json_bytes(&qs.query).unwrap_or_default();
            let transform_cid = qs
                .transform
                .as_ref()
                .and_then(|t| cid::Cid::try_from(t.as_str()).ok());
            (Some(select_json), transform_cid)
        } else {
            (None, None)
        };
        match schema::generate_collection_block_full_with_query(
            Some(&schema.name),
            &field_cids,
            1,   // priority=1 for new collections
            &[], // no heads for new collections
            qs_bytes_for_block.as_deref(),
            qt_cid_for_block.as_ref(),
            commitments,
        ) {
            Ok(block_with_cid) => {
                blockstore
                    .set(&block_with_cid.cid.to_bytes(), &block_with_cid.bytes)
                    .await
                    .map_err(Error::from)?;
            }
            Err(e) => {
                tracing::warn!(
                    collection_name = %name,
                    error = %e,
                    "Failed to generate collection block"
                );
            }
        }

        if schema.is_embedded_only {
            if let Some(parsed) = parsed_version_id.as_deref() {
                store_embedded_type_block(&blockstore, &schema.name, &field_cids, parsed).await?;
            }
        }

        // 2. Store name -> version_id mapping at /collection/name/{name}
        let name_key = CollectionNameKey::new(&name);
        systemstore
            .set(&name_key.bytes(), version_id.as_bytes())
            .await
            .map_err(Error::from)?;

        // 3. Store version index at /collection/version/{collection_id}/{version_id}
        let version_index_key = CollectionVersionKey::new(collection_id.as_str(), version_id);
        systemstore
            .set(&version_index_key.bytes(), b"1")
            .await
            .map_err(Error::from)?;

        crate::document_projection::project_document(&(txn.datastore()?), &name, "").await?;

        if let Ok(cid) = cid::Cid::try_from(version_id.as_str()) {
            txn.stage_schema_head(collection_id.as_str(), cid, 1);
            let schema_heads = std::sync::Arc::clone(&self.schema_heads);
            let head_collection_id = collection_id.clone();
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                schema_heads.insert(head_collection_id, (vec![cid], 1));
            })))?;
        }

        // Add to transaction's cache
        // A collection created now has no history for a lens to be in; one
        // with no `CodesOnly` index is not asked.
        txn.cache_collection(
            Collection::new(schema.clone(), txn.crdts().clone())
                .with_lens_in_history(schema.has_codes_only_index().then_some(false)),
        );
        txn.mark_collection_created(&schema);

        tracing::info!(
            collection_name = %name,
            version_id = %version_id,
            collection_id = %collection_id,
            field_count = schema.fields.len(),
            "Created collection"
        );

        Ok(schema)
    }

    /// Create an AddView's view collections atomically, registering
    /// branchable ACP before commit when `document_acp` is given. It does not check
    /// `patch-collection`: the caller checks `add-view`, the one permission
    /// Go's `AddView` needs.
    pub async fn create_view_collections_as(
        &self,
        context: &defra_core::RequestContext,
        schemas: Vec<CollectionVersion>,
        document_acp: Option<std::sync::Arc<dyn acp::DocumentACP>>,
        creator: Option<identity::Did>,
    ) -> Result<Vec<CollectionVersion>> {
        // A view's collections skip the checks a collection's definition runs,
        // so a caller that does not come through `AddView` gets this one here.
        schema::definition_validation::validate_new_vector_indexes(&schemas)
            .map_err(Error::SchemaValidation)?;
        self.create_collections_atomic(context, schemas, document_acp, creator)
            .await
    }

    /// Every view or function transform in `schemas` names a lens whose config `txn`
    /// reads (Go: `lensCIDExists` on the transaction's lens store). The read
    /// is validated at commit, and the config commits before the in-memory
    /// lens store registers it, so a committed lens is never reported missing.
    /// Every lens the node holds has a config: added here (`add_lens`), in a
    /// transaction, as a migration, or fetched by P2P sync
    /// (`commit_synced_lens`).
    pub(crate) async fn require_lens_transforms(
        &self,
        txn: &crate::txn::DbTxn,
        schemas: &[CollectionVersion],
    ) -> Result<()> {
        self.require_transforms(txn, lens_transforms(schemas)).await
    }

    /// [`Self::require_lens_transforms`] for the listed transforms.
    pub(crate) async fn require_transforms(
        &self,
        txn: &crate::txn::DbTxn,
        transforms: Vec<&String>,
    ) -> Result<()> {
        for transform in transforms {
            let key = storage::keys::systemstore::LensConfigKey::new(transform.as_str());
            if txn
                .systemstore()?
                .get(&key.bytes())
                .await
                .map_err(Error::from)?
                .is_none()
            {
                return Err(Error::ViewTransformMissing(transform.clone()));
            }
        }
        Ok(())
    }

    pub(crate) async fn create_collections_atomic(
        &self,
        context: &defra_core::RequestContext,
        schemas: Vec<CollectionVersion>,
        document_acp: Option<std::sync::Arc<dyn acp::DocumentACP>>,
        creator: Option<identity::Did>,
    ) -> Result<Vec<CollectionVersion>> {
        let txn = self.new_txn(false).await?;
        let finalized_schemas = self
            .stage_new_collections(&txn, context, schemas, document_acp, creator)
            .await?;
        txn.commit().await?;
        for schema in &finalized_schemas {
            self.unforbid_collection_id(schema.collection_id.as_str())?;
        }

        Ok(finalized_schemas)
    }

    /// Stage the creation of `schemas` on `txn`, validated against the
    /// collections `txn` sees: their definitions, their branchable ACP
    /// registration, and their cache entries once `txn` commits. The caller
    /// commits, and then lifts any forbidden collection IDs.
    pub(crate) async fn stage_new_collections(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        schemas: Vec<CollectionVersion>,
        document_acp: Option<std::sync::Arc<dyn acp::DocumentACP>>,
        creator: Option<identity::Did>,
    ) -> Result<Vec<CollectionVersion>> {
        let existing = self.get_all_collection_versions_with_txn(txn).await?;
        let new = NewCollections {
            schemas,
            roots: None,
        };
        self.stage_beside(txn, context, new, &existing, document_acp, creator)
            .await
    }

    /// [`Self::stage_new_collections`], given the `existing` collections `txn`
    /// sees.
    pub(super) async fn stage_beside(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        new: NewCollections,
        existing: &[CollectionVersion],
        document_acp: Option<std::sync::Arc<dyn acp::DocumentACP>>,
        creator: Option<identity::Did>,
    ) -> Result<Vec<CollectionVersion>> {
        let NewCollections { schemas, mut roots } = new;
        schema::definition_validation::validate_new_collections_with_existing(&schemas, existing)
            .map_err(Error::SchemaValidation)?;
        self.require_lens_transforms(txn, &schemas).await?;

        // Track old collection_id -> new collection_id mappings.
        // When views are created, create_collection_with_txn regenerates CIDs to include
        // query source data. Sibling schemas' relation fields may reference the old CIDs
        // and need to be updated afterward (mirrors Go's substituteSecondaryRelationFieldKinds).
        let old_ids: Vec<(String, String)> = schemas
            .iter()
            .map(|s| (s.name.clone(), s.collection_id.clone()))
            .collect();

        let mut finalized_schemas = Vec::with_capacity(schemas.len());

        for schema in schemas {
            let finalized = self
                .create_collection_with_txn(txn, schema, roots.as_mut())
                .await?;
            finalized_schemas.push(finalized);
        }

        // Build old_collection_id -> new_collection_id mapping
        let mut id_remap: rapidhash::RapidHashMap<String, String> = rapidhash::RapidHashMap::new();
        for (name, old_id) in &old_ids {
            if let Some(finalized) = finalized_schemas.iter().find(|s| &s.name == name) {
                if *old_id != finalized.collection_id {
                    id_remap.insert(old_id.clone(), finalized.collection_id.clone());
                }
            }
        }

        // Also map by name -> new collection_id for Named field kinds
        let mut name_to_id: rapidhash::RapidHashMap<String, String> =
            rapidhash::RapidHashMap::new();
        for schema in &finalized_schemas {
            name_to_id.insert(schema.name.clone(), schema.collection_id.clone());
        }

        // Update relation field kinds that reference old CIDs and re-save affected schemas
        if !id_remap.is_empty() {
            let systemstore = txn.systemstore()?;
            for schema in &mut finalized_schemas {
                let mut changed = false;
                for field in &mut schema.fields {
                    match &field.kind {
                        schema::FieldKind::Relation {
                            collection_id,
                            is_array,
                        } => {
                            if let Some(new_id) = id_remap.get(collection_id) {
                                field.kind = schema::FieldKind::Relation {
                                    collection_id: new_id.clone(),
                                    is_array: *is_array,
                                };
                                changed = true;
                            }
                        }
                        schema::FieldKind::Named { name, is_array } => {
                            if let Some(new_id) = name_to_id.get(name) {
                                field.kind = schema::FieldKind::Relation {
                                    collection_id: new_id.clone(),
                                    is_array: *is_array,
                                };
                                changed = true;
                            }
                        }
                        _ => {}
                    }
                }
                if changed {
                    let collection_key = CollectionKey::new(&schema.version_id);
                    let data = crate::definition::stored_definition(schema)?;
                    systemstore
                        .set(&collection_key.bytes(), &data)
                        .await
                        .map_err(Error::from)?;
                }
            }
        }

        if let (Some(document_acp), Some(registration_creator)) = (document_acp, creator.clone()) {
            txn.stage_collection_acp_registration(
                context,
                document_acp,
                registration_creator,
                finalized_schemas.clone(),
            );
        }

        // The creator owns what it adds, written in the same transaction as the
        // collection definition: a DID that is not the node's identity and not
        // anonymous, while NAC is enabled. A P2P definition merge does not call
        // this, so a collection that arrives from a peer has no owner.
        if let Some(creator) = &creator {
            if self.node_did().as_ref() != Some(creator) && !creator.is_wildcard() {
                let ids: Vec<String> = finalized_schemas
                    .iter()
                    .map(|schema| schema.collection_id.clone())
                    .collect();
                self.record_collection_owners_in_txn(txn.acpstore()?, &ids, creator)
                    .await?;
            }
        }

        let mut collections = Vec::with_capacity(finalized_schemas.len());
        for schema in &finalized_schemas {
            collections
                .push(Collection::load_index_actions(schema.clone(), &txn.systemstore()?).await?);
        }
        let cache = std::sync::Arc::clone(&self.collections);
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            cache.publish_many(collections);
        })))?;
        Ok(finalized_schemas)
    }
}

/// The lens transforms `schemas` name: view and downsample sources and
/// function fields.
pub(crate) fn lens_transforms(schemas: &[CollectionVersion]) -> Vec<&String> {
    let mut transforms = Vec::new();
    for schema in schemas {
        for source in [&schema.query, &schema.downsample_source]
            .into_iter()
            .flatten()
        {
            if let Some(transform) = &source.transform {
                transforms.push(transform);
            }
        }
        for field in &schema.fields {
            if let Some(function) = &field.function {
                transforms.push(&function.transform);
            }
        }
    }
    transforms
}

/// Stores the definition block of an embedded type under the ID the view's
/// other types name it by: the type's definition without the view's query,
/// which is what the parser hashed. A peer that receives the view fetches the
/// type by that ID (`defra.view.sync.view_only.embedded_types`). It is the
/// same name and field blocks the type's own version links, so it changes no
/// ID; a block that does not hash to `parsed` is not stored.
async fn store_embedded_type_block(
    blockstore: &datastore::NamespaceView,
    name: &str,
    field_cids: &[cid::Cid],
    parsed: &str,
) -> Result<()> {
    match schema::generate_collection_block_full_with_query(
        Some(name),
        field_cids,
        1,
        &[],
        None,
        None,
        schema::Commitments::default(),
    ) {
        Ok(block) if block.cid.to_string() == parsed => blockstore
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .map_err(Error::from),
        Ok(block) => {
            tracing::warn!(
                collection_name = %name,
                parsed,
                rebuilt = %block.cid,
                "An embedded type's definition does not hash to the ID its view names it by"
            );
            Ok(())
        }
        Err(error) => {
            tracing::warn!(collection_name = %name, %error, "Failed to generate an embedded type's block");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn schema_head_is_not_published_when_collection_transaction_is_discarded() {
        workers::block_on(async {
            let db = std::sync::Arc::new(
                crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap(),
            );
            let schema = query::parse_sdl("type HeadPublicationProbe { value: String }")
                .unwrap()
                .remove(0);

            let txn = db.new_txn(false).await.unwrap();
            let created = db
                .create_collection_with_txn(&txn, schema, None)
                .await
                .unwrap();
            let id = &created.collection_id;
            assert!(db.schema_heads.get(id).is_none());
            txn.discard().unwrap();
            assert!(db.schema_heads.get(id).is_none());

            db.add_collection(
                &defra_core::RequestContext::ambient(),
                "type HeadPublicationProbe { value: String }",
            )
            .await
            .unwrap();
            assert!(db.schema_heads.get(id).is_some());
        })
        .unwrap()
    }
}
