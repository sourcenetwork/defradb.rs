use super::*;
use storage::corekv::OnCommit;

impl DbMergeHandler {
    /// Process a CollectionDefinition delta - register synced collection schema in systemstore.
    ///
    /// When a peer receives collection definition blocks via block sync, this method
    /// reconstructs the `CollectionVersion` from the definition deltas and stores it
    /// in systemstore so `set_active_collection_version` can find and activate it.
    pub async fn process_collection_definition_delta(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &CollectionDefinitionDeltaPayload,
        _metadata: &BlockMetadata<'_>,
    ) -> crate::Result<MergeOutcome> {
        self.process_collection_definition_delta_merge(cid, block, payload, _metadata)
            .await
            .map_err(crate::Error::from)
    }

    pub(crate) async fn process_collection_definition_delta_merge(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &CollectionDefinitionDeltaPayload,
        metadata: &BlockMetadata<'_>,
    ) -> Result<MergeOutcome, MergeError> {
        // The version_id is the CID of this collection definition block
        let version_id = cid.to_string();

        // A patch names its collection only when it renames it. Either way the
        // collection_id comes from the previous version via block.heads.
        let has_heads = block.heads.as_ref().is_some_and(|heads| !heads.is_empty());
        let (collection_name, collection_id, prev_fields, previous) = match &payload.name {
            // A named patch renames its collection. It stays a patch, so the
            // rename meets the rules a patch follows.
            Some(name) if has_heads => {
                match self.resolve_previous_collection_version(block).await? {
                    Some(prev) => (
                        name.clone(),
                        prev.collection_id.clone(),
                        prev.fields.clone(),
                        Some(prev),
                    ),
                    None => {
                        return Ok(MergeOutcome::retryable_skip(
                            "collection predecessor definition is not yet available",
                        ))
                    }
                }
            }
            Some(name) => {
                // Initial version: the name is explicit and the collection ID
                // is this block's own CID, except that a policy reaches the
                // version and not the collection, so a policied block is named
                // by its version ID alone and the collection ID has to be
                // derived from the same block without it.
                (
                    name.clone(),
                    collection_id_of(cid, block)?,
                    Vec::new(),
                    None,
                )
            }
            None => {
                // Patched version: look up previous version from heads
                let prev_version = self.resolve_previous_collection_version(block).await?;
                match prev_version {
                    Some(prev) => {
                        let name = prev.name.clone();
                        let col_id = prev.collection_id.clone();
                        let fields = prev.fields.clone();
                        (name, col_id, fields, Some(prev))
                    }
                    None => {
                        if has_heads {
                            return Ok(MergeOutcome::retryable_skip(
                                "collection predecessor definition is not yet available",
                            ));
                        }
                        tracing::debug!(cid = %cid, "CollectionDefinition has no name and no resolvable previous version - skipping");
                        return Ok(MergeOutcome::terminal_skip(
                            "collection definition has no name and no previous version",
                        ));
                    }
                }
            }
        };

        tracing::info!(
            cid = %cid,
            collection_name = %collection_name,
            version_id = %version_id,
            "Processing collection definition delta"
        );

        // Load and decode linked field definition blocks (new and changed fields for this version).
        let mut changed_fields = Vec::new();
        if let Some(links) = &block.links {
            for link in links.iter() {
                let field_cid = &link.link;
                let field_bytes = self
                    .blockstore
                    .get(field_cid)
                    .await
                    .map_err(|e| MergeError::Storage(format!("Failed to load field block: {}", e)))?
                    .ok_or_else(|| {
                        MergeError::Storage(format!("Field block not found: {}", field_cid))
                    })?;

                let field_block = Block::from_dag_cbor(&field_bytes).map_err(|e| {
                    MergeError::BlockDecode(format!("Failed to decode field block: {}", e))
                })?;

                if let CrdtDelta::FieldDefinition(field_payload) = &field_block.delta {
                    let field_id = field_block
                        .heads
                        .as_ref()
                        .into_iter()
                        .flatten()
                        .map(ToString::to_string)
                        .find(|head| prev_fields.iter().any(|field| field.id == *head))
                        .unwrap_or_else(|| field_cid.to_string());
                    // A field the previous version held with no ID — a primary
                    // self-reference the parser leaves out — has no block for
                    // a head to name, so its patch writes a block with no
                    // heads. That block's ID is its own CID, and the field it
                    // supersedes is the unnamed one of the same name: without
                    // it the block's omitted kind and relation would default
                    // to `Scalar(None)` and overwrite the self-reference.
                    let replaced = prev_fields
                        .iter()
                        .find(|field| field.id == field_id)
                        .or_else(|| {
                            let name = field_payload.name.as_deref()?;
                            prev_fields
                                .iter()
                                .find(|field| field.id.is_empty() && field.name == name)
                        });
                    let field_desc =
                        self.field_definition_to_description(field_payload, &field_id, replaced)?;
                    changed_fields.push(field_desc);
                } else {
                    tracing::warn!(
                        field_cid = %field_cid,
                        "Linked block is not a FieldDefinition - skipping"
                    );
                }
            }
        }

        // Overlay changed fields by stable identity, then append genuinely
        // new fields. A changed field's description starts from the field it
        // replaces and carries only what its block states, so a block that
        // omits a member keeps the value the field already holds and only an
        // initial definition takes the defaults. A new field whose name an
        // existing field already has is dropped, as before field changes
        // existed.
        let mut fields = prev_fields;
        for field in changed_fields {
            if let Some(existing) = fields.iter_mut().find(|existing| existing.id == field.id) {
                *existing = field;
            } else if let Some(existing) = fields
                .iter_mut()
                .find(|existing| existing.id.is_empty() && existing.name == field.name)
            {
                // A field no block ever stated holds no ID: a primary
                // self-reference inside a set, whose block the parser leaves
                // out, is one. A patch numbers such a field and writes it a
                // block, and that block is the same field, so it takes the
                // place the version already gives it rather than being
                // dropped for a name it shares.
                *existing = field;
            } else if !fields.iter().any(|existing| existing.name == field.name) {
                fields.push(field);
            }
        }

        // Ensure _docID is first in the fields list (Go expects this ordering)
        if let Some(docid_pos) = fields.iter().position(|f| f.name == "_docID") {
            if docid_pos > 0 {
                let docid_field = fields.remove(docid_pos);
                fields.insert(0, docid_field);
            }
        }

        // Build the CollectionVersion by overlaying the delta onto the version
        // it supersedes, rather than by rebuilding from the delta alone.
        //
        // A delta carries a name, and per field a name, kind and CRDT type; it
        // also carries the governance root, whether the history is branchable
        // and whether there is one, which only the merge of an initial version
        // reads. It
        // carries none of the rest — the policy, the indexes in all four of
        // their flavours, the embeddings, the downsample configuration, the
        // collection set, or whether the collection is embedded-only. Listing
        // what to rescue gets one more entry wrong every time
        // `CollectionVersion` grows a field, so start from everything the
        // previous version held and overlay only what this block actually says.
        //
        // Synced versions arrive inactive; a user activates one explicitly.
        let mut schema = match &previous {
            Some(previous) => {
                let mut schema = previous.clone();
                schema.name.clone_from(&collection_name);
                schema.version_id.clone_from(&version_id);
                schema.collection_id.clone_from(&collection_id);
                schema.fields = fields;
                // A patch may rename an existing field, and the block names
                // the fields it replaces by identity. Its indexes carried the
                // old name in the version it supersedes, so they follow the
                // field to its new name here exactly as the author's patch did.
                let renames = schema::field_renames(previous, &schema);
                schema::carry_field_renames(&mut schema, &renames);
                schema
            }
            None => CollectionVersion::new(&collection_name, &version_id, &collection_id, fields),
        };
        schema.is_active = false;
        // The bitmap is node-local and never replicated, so a synced version
        // never takes the peer's setting: the overlay above carries this node's
        // own value, because the bitmap is keyed by the root and every version
        // of a root shares it. A new root starts without one. The value is read
        // again in the write transaction below, which a patch may precede.
        // This block is a definition, whatever stood in for it before.
        schema.is_placeholder = false;
        // A type a view's output embeds is held as the node that added the
        // view holds it: reachable only through the view's fields.
        schema.is_embedded_only |= metadata.is_embedded_type;
        // All three are in the delta and in the identity, so a record rebuilt from
        // one that dropped them would describe a different collection from the
        // one the block names. Being in the identity is also why a patch writes
        // the same values as the version it supersedes: changing one would
        // change the collection ID.
        if previous.is_none() {
            schema.is_branchable = payload.is_branchable;
            schema.is_dagless = payload.is_dagless;
            schema.governance_root.clone_from(&payload.governance_root);
        }
        // Every version's block carries the `@chunk` settings, so this peer
        // cuts text the same way the author does. A patch must restate the
        // settings it supersedes, which is checked below.
        schema.chunked_fields = payload
            .chunked_fields
            .iter()
            .map(schema::ChunkedField::from)
            .collect();
        schema.chunk_of = payload.chunk_of.as_deref().map(schema::ChunkSource::from);
        if let Some(generation) = payload.embedding_generation.as_ref() {
            schema.embedding_generation = Some(generation.clone());
        }
        if !payload.vector_embeddings.is_empty() {
            if let Some(previous) = previous.as_ref() {
                if previous.vector_embeddings.len() == payload.vector_embeddings.len()
                    && previous.vector_embeddings.iter().all(|prev| {
                        payload
                            .vector_embeddings
                            .iter()
                            .any(|delta| delta.field_name == prev.field_name)
                    })
                {
                    schema.vector_embeddings = previous
                        .vector_embeddings
                        .iter()
                        .map(|prev| {
                            let delta = payload
                                .vector_embeddings
                                .iter()
                                .find(|d| d.field_name == prev.field_name)
                                .expect("checked above");
                            schema::VectorEmbeddingDescription::from(delta)
                        })
                        .collect();
                } else {
                    schema.vector_embeddings = payload
                        .vector_embeddings
                        .iter()
                        .map(schema::VectorEmbeddingDescription::from)
                        .collect();
                }
            } else {
                schema.vector_embeddings = payload
                    .vector_embeddings
                    .iter()
                    .map(schema::VectorEmbeddingDescription::from)
                    .collect();
            }
        }
        if !payload.vector_index_dimensions.is_empty() {
            for update in &payload.vector_index_dimensions {
                if let Some(index) = schema.indexes.iter_mut().find(|i| i.name == update.name) {
                    if let Some(mut vector) = index.vector().copied() {
                        vector.dimensions = update.dimensions;
                        *index = index.clone().as_vector(vector);
                    }
                }
            }
        }
        // The version ID binds the policy by a CID over its reference. The
        // record keeps the binding, and the policy itself only when a version
        // this node holds of the same collection supplies the reference the
        // CID names; without it the record cannot be activated.
        if let Some(policy_cid) = &payload.policy_cid {
            schema.policy_cid = Some(policy_cid.to_string());
            schema.policy = self.held_policy(
                &collection_name,
                &collection_id,
                previous.as_ref().and_then(|prev| prev.policy.clone()),
                policy_cid,
            );
        }

        if let Some(head_cid) = block
            .heads
            .as_ref()
            .and_then(|heads| heads.first())
            .map(|head| head.to_string())
        {
            schema.previous_version = Some(CollectionSource::new(head_cid));
        }

        // Views (collections with a query_select) carry query metadata. Their
        // local settings are taken from the version active here, in the
        // transaction that stores this one (`defra.view.settings.local`).
        if let Some(ref query_bytes) = payload.query_select {
            if let Ok(query_value) = serde_json::from_slice::<serde_json::Value>(query_bytes) {
                let mut source = QuerySource::new(query_value);
                if let Some(ref transform_cid) = payload.query_transform {
                    source.transform = Some(transform_cid.to_string());
                }
                schema.query = Some(source);
            } else {
                tracing::warn!(
                    cid = %cid,
                    "Failed to decode query_select JSON bytes for view collection"
                );
            }
        }
        if let Some(refusal) = schema
            .query
            .as_ref()
            .and_then(|source| schema::query_select_refusal(&source.query))
        {
            tracing::warn!(
                cid = %cid,
                collection_name = %collection_name,
                "Synced collection definition rejected: its source query names a name that is not a GraphQL name"
            );
            return Ok(MergeOutcome::rejected(refusal));
        }

        if let Some(error) = definition_chunks::chunk_settings_error(previous.as_ref(), &schema) {
            return Ok(definition_chunks::reject_chunk_settings(&schema, &error));
        }
        // A `Blob`'s pieces are in its field's identity and the pieces already
        // cut were cut with them, so a peer's block cannot set other sizes on a
        // field this node holds, exactly as a local patch cannot.
        if let Some(error) = definition_pieces::piece_settings_error(previous.as_ref(), &schema) {
            return Ok(definition_pieces::reject_piece_settings(&schema, &error));
        }
        // The fields it carries replace the ones they name by identity, and
        // its indexes follow them over a rename above. An index still naming a
        // field this version does not have describes another collection, so it
        // is refused rather than served with an index that cannot answer.
        if let Some(missing) = schema.missing_index_fields().into_iter().next() {
            tracing::warn!(
                collection_name = %schema.name,
                version_id = %schema.version_id,
                %missing,
                "Synced collection definition rejected: an index names a field it does not carry"
            );
            return Ok(MergeOutcome::rejected(missing));
        }
        let node_embedding_url = self.db.options().embedding_config().url;
        if let Some(reason) = definition_chunks::validate_synced_embedding_switch(
            previous.as_ref(),
            payload,
            &schema,
            &node_embedding_url,
        ) {
            tracing::warn!(
                collection_name = %schema.name,
                version_id = %schema.version_id,
                reason = %reason,
                "Synced collection definition rejected: invalid chunk embedding switch"
            );
            return Ok(MergeOutcome::rejected(reason));
        }
        if let Err(error) = schema::check_synced_policy_bindings(&schema) {
            tracing::warn!(
                collection_name = %schema.name,
                version_id = %schema.version_id,
                %error,
                "Synced collection definition rejected: a @policy(relation:) binding breaks the schema rules"
            );
            return Ok(MergeOutcome::rejected(error.to_string()));
        }

        // The version holds GraphQL names only, as the author's own definition
        // had to: a peer's block that leaves it holding others, its own or
        // those it inherits, is quarantined and no version of it is stored.
        if let Err(schema::SchemaError::DefinitionValidation(refusal)) = schema.validate_names() {
            tracing::warn!(
                cid = %cid,
                collection_name = %collection_name,
                "Synced collection definition rejected: a name is not a GraphQL name"
            );
            return Ok(MergeOutcome::rejected(refusal));
        }

        // Store in systemstore
        let txn = self.db.new_txn(false).await.map_err(MergeError::Database)?;
        {
            let systemstore = txn.systemstore().map_err(MergeError::Database)?;
            let existing =
                crate::definition::loader::get_collection_by_version_id(&systemstore, &version_id)
                    .await
                    .map_err(MergeError::Database)?;
            // A held definition carries local commitments the delta cannot rebuild.
            if existing
                .as_ref()
                .is_some_and(|existing| !existing.is_placeholder)
            {
                return Ok(MergeOutcome::Merged);
            }
            if let (Some(placeholder), Some(source)) =
                (existing.as_ref(), schema.previous_version.as_mut())
            {
                source.transform = placeholder
                    .previous_version
                    .as_ref()
                    .filter(|previous| previous.source_collection_id == source.source_collection_id)
                    .and_then(|previous| previous.transform.clone());
            }
            // The predecessor can disappear before this transaction, and a
            // governed initial definition can join an existing root.
            schema.docid_bitmap = crate::definition::loader::get_collections_by_collection_id(
                &systemstore,
                &collection_id,
            )
            .await
            .map_err(MergeError::Database)?
            .into_iter()
            .find(|version| !version.is_placeholder)
            .is_some_and(|version| version.docid_bitmap);
            if let Some(error) = self.chunk_parent_error(&systemstore, &schema).await? {
                return Ok(definition_chunks::reject_chunk_settings(&schema, &error));
            }
            let settings = if schema.query.is_some() {
                active_view_settings(&systemstore, &collection_id)
                    .await
                    .map_err(MergeError::Database)?
            } else {
                schema::ViewSettings::default()
            };
            schema.view_storage = settings.storage;
            schema.view_head_merge = settings.head_merge;
            schema.view_source_retention = settings.source_retention;
            schema.root_id = self
                .db
                .ensure_persisted_collection_short_id(&systemstore, &collection_id)
                .await
                .map_err(MergeError::Database)?;

            crate::collection::parts::prepare(self.db.store().as_ref(), &systemstore, &schema)
                .await
                .map_err(MergeError::Database)?;

            // 1. Store full schema at /collection/id/{version_id}
            let collection_key = CollectionKey::new(&version_id);
            let data =
                crate::definition::stored_definition(&schema).map_err(MergeError::Database)?;
            systemstore
                .set(&collection_key.bytes(), &data)
                .await
                .map_err(|e| MergeError::Storage(format!("Failed to store collection: {}", e)))?;

            // 2. Store version index at /collection/version/{collection_id}/{version_id}
            let version_key = CollectionVersionKey::new(&collection_id, &version_id);
            systemstore
                .set(&version_key.bytes(), b"1")
                .await
                .map_err(|e| {
                    MergeError::Storage(format!("Failed to store version index: {}", e))
                })?;

            if let Some(replaced) =
                existing.filter(|existing| existing.collection_id != collection_id)
            {
                let stale_index_key =
                    CollectionVersionKey::new(&replaced.collection_id, &version_id);
                systemstore
                    .delete(&stale_index_key.bytes())
                    .await
                    .map_err(|e| {
                        MergeError::Storage(format!("Failed to remove stale version index: {}", e))
                    })?;
            }
        }
        // Add to runtime cache so it's visible via list_collections/get_collection.
        // Synced collections are inactive but still need to be in the cache for
        // GetCollections with GetInactive=true to find them.
        //
        // Two things can stop the write. The cache refuses a name another
        // collection already holds, which `Cached` reports. Before that, a
        // record committing to what the delta cannot carry is not rebuilt
        // from one: the synced version stays stored under its own version ID
        // either way.
        //
        // A patch is already an overlay onto the version it supersedes, so it
        // carries those commitments by construction and only a rebuild from
        // scratch can strip them.
        let uncarried = match previous {
            Some(_) => Vec::new(),
            None => self
                .db
                .get_collection(&collection_name)
                .map_err(MergeError::Database)?
                .as_ref()
                .map(|existing| uncarried_commitments(existing.schema(), &schema))
                .unwrap_or_default(),
        };
        let is_embedding_switch = schema.is_generated() && payload.embedding_generation.is_some();
        let cache_result = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        if uncarried.is_empty() {
            let collection = crate::collection::Collection::load_index_actions(
                schema.clone(),
                &txn.systemstore().map_err(MergeError::Database)?,
            )
            .await
            .map_err(MergeError::Database)?;
            let collections = std::sync::Arc::clone(&self.db.collections);
            let cache_result_for_commit = cache_result.clone();
            let lensed = schema
                .previous_version
                .as_ref()
                .is_some_and(|source| source.transform.is_some());
            // Awaited by the commit: a write right after it reads a lens this
            // version brings from this cache.
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                collections.rcu(|old| {
                    // Never displace an active chunk collection version in the runtime
                    // cache with an inactive synced embedding-switch version: activation
                    // (`SetActiveCollectionVersion`) swaps the cache atomically with
                    // chunk replacement and index rebuild.
                    if is_embedding_switch
                        && old
                            .by_id(collection.collection_id())
                            .is_some_and(|existing| existing.schema().is_active)
                    {
                        cache_result_for_commit.store(false, std::sync::atomic::Ordering::Release);
                        return old.clone();
                    }
                    let mut cache = old.clone();
                    let offered = cache.offer(
                        collection
                            .with_current_index_actions(old.by_id(collection.collection_id()), &[]),
                    );
                    cache_result_for_commit.store(
                        offered == crate::collection::Cached::Taken,
                        std::sync::atomic::Ordering::Release,
                    );
                    // A transform on a version the cache does not hold still
                    // puts a lens in the history of the one it does.
                    if lensed {
                        cache.note_lens(collection.collection_id());
                    }
                    cache
                });
            })))
            .map_err(MergeError::Database)?;
        } else {
            tracing::warn!(
                collection_name = %collection_name,
                version_id = %version_id,
                commitments = %uncarried.join(", "),
                "Synced collection definition kept out of the cache: it cannot carry what the \
                 collection of that name already commits to"
            );
        }
        txn.commit().await.map_err(MergeError::Database)?;
        let cached = cache_result.load(std::sync::atomic::Ordering::Acquire);

        tracing::debug!(
            collection_name = %collection_name,
            version_id = %version_id,
            is_active = schema.is_active,
            view_storage = ?schema.view_storage,
            "Stored synced collection schema"
        );

        tracing::info!(
            collection_name = %collection_name,
            version_id = %version_id,
            field_count = schema.fields.len(),
            cached,
            "Registered synced collection schema in systemstore (inactive, requires manual \
             activation); cached unless the name already holds another collection"
        );

        Ok(MergeOutcome::Merged)
    }

    /// The policy reference `policy_cid` names, if a version this node holds
    /// of collection `collection_id` carries it: the version the block
    /// patches, or the local record of the same name.
    fn held_policy(
        &self,
        collection_name: &str,
        collection_id: &str,
        prev_policy: Option<schema::PolicyDescription>,
        policy_cid: &Cid,
    ) -> Option<schema::PolicyDescription> {
        let local = self
            .db
            .get_collection(collection_name)
            .ok()
            .flatten()
            .filter(|local| local.schema().collection_id == collection_id)
            .and_then(|local| local.schema().policy.clone());
        [prev_policy, local]
            .into_iter()
            .flatten()
            .find(|policy| schema::generate_policy_cid(policy).ok().as_ref() == Some(policy_cid))
    }

    /// Convert a FieldDefinitionDeltaPayload to a FieldDescription.
    ///
    /// `replaced` is the field this block supersedes, when the peer's block is
    /// a change rather than an initial definition. A member the payload omits
    /// keeps the value that field holds; only an initial definition falls back
    /// to the defaults, because a partial block must not rewrite a field it
    /// only partly restates.
    pub(crate) fn field_definition_to_description(
        &self,
        payload: &FieldDefinitionDeltaPayload,
        field_id: &str,
        replaced: Option<&FieldDescription>,
    ) -> Result<FieldDescription, MergeError> {
        let name = payload
            .name
            .clone()
            .or_else(|| replaced.map(|field| field.name.clone()))
            .unwrap_or_else(|| format!("field_{}", field_id));

        // A block states a list relation with `isArray`. A block written
        // before that key existed states none, and a relation's list-ness
        // never changes in a patch, so the replaced field's still counts.
        let existing_is_array = replaced.is_some_and(|field| match &field.kind {
            FieldKind::Relation { is_array, .. } | FieldKind::SelfRef { is_array, .. } => *is_array,
            _ => false,
        });
        let is_array = payload.is_array || existing_is_array;
        let kind = if let Some(collection_id) = &payload.collection_id {
            FieldKind::Relation {
                collection_id: collection_id.clone(),
                is_array,
            }
        } else if let Some(relative_id) = payload.relative_id {
            FieldKind::SelfRef {
                relative_id: relative_id.to_string(),
                is_array,
            }
        } else if let Some(scalar_kind_u8) = payload.scalar_kind {
            FieldKind::from_numeric_kind(scalar_kind_u8)
        } else {
            replaced
                .map(|field| field.kind.clone())
                .unwrap_or(FieldKind::Scalar(ScalarKind::None))
        };

        // Determine CRDT type
        let crdt_type = payload
            .crdt
            .map(|code| CType::from_definition(code, payload.custom_crdt.as_deref()))
            .or_else(|| replaced.map(|field| field.crdt_type))
            .unwrap_or(CType::None);

        let mut field = replaced.cloned().unwrap_or_else(|| {
            FieldDescription::new(field_id.to_string(), name.clone(), kind.clone(), crdt_type)
        });
        field.id = field_id.to_string();
        field.name.clone_from(&name);
        field.kind = kind;
        field.crdt_type = crdt_type;
        // Immutability and a policy relation binding are in the field's own
        // identity, so they round-trip; an absent one keeps what the field
        // holds, since neither is a change a patch may make.
        field.immutable |= payload.immutable;
        if payload.policy_relation.is_some() {
            field.policy_relation.clone_from(&payload.policy_relation);
        }
        // A `Blob`'s pieces are in its identity too. They always travel whole,
        // since setting one field without the others would make another cutter.
        if let Some(ref pieces) = payload.pieces {
            field.pieces = Some(schema::PieceSettings::from(pieces));
        }
        Ok(field)
    }
}

/// The local settings of the version of `collection_id` active on this node,
/// read with validated gets, so a patch of them that commits first aborts the
/// merge and its re-run copies the patched values. With no version active here,
/// as for a view's first version received, `ViewSettings.received`.
async fn active_view_settings(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> crate::Result<schema::ViewSettings> {
    let versions =
        crate::definition::loader::get_collections_by_collection_id(systemstore, collection_id)
            .await?;
    Ok(versions
        .iter()
        .find(|version| version.is_active && !version.is_placeholder)
        .map(|version| schema::ViewSettings {
            storage: version.view_storage,
            head_merge: version.view_head_merge,
            source_retention: version.view_source_retention,
        })
        .unwrap_or(schema::ViewSettings {
            storage: schema::ViewStorage::RECEIVED,
            ..Default::default()
        }))
}

/// The collection ID a definition block's initial version carries.
///
/// The block is hashed over a delta that includes the policy, so its CID is
/// the version ID. The collection ID is the CID of the same delta without it,
/// which is what the author derived and what peers must agree on: a policy
/// mints a new version of the same collection, never a different one.
///
/// Only a governed block splits the two. A policy reaches the delta solely
/// under a declared root, so an ungoverned block carries no `policy_cid` from
/// this tree and reads its collection ID off its own CID exactly as it always
/// has. Requiring the root as well as the policy keeps that true of a block
/// from anywhere else: a writer that put a `policy` link on an ungoverned
/// definition would otherwise have us derive a collection ID no author ever
/// derived, and silently stop being its replica.
fn collection_id_of(version_id: &Cid, block: &Block) -> Result<String, MergeError> {
    let CrdtDelta::CollectionDefinition(payload) = &block.delta else {
        return Ok(version_id.to_string());
    };
    if payload.governance_root.is_none() || payload.policy_cid.is_none() {
        return Ok(version_id.to_string());
    }
    let mut without_policy = block.clone();
    if let CrdtDelta::CollectionDefinition(payload) = &mut without_policy.delta {
        payload.policy_cid = None;
    }
    without_policy
        .generate_cid()
        .map(|cid| cid.to_string())
        .map_err(|error| MergeError::MergeFailed(error.to_string()))
}

/// What `stored` commits to that `incoming` does not carry.
///
/// A definition's delta carries its governance root, its branchable flag and —
/// for a governed collection — its fields' immutability. A rebuilt record
/// restores what the delta carries, and what it cannot is a reason to refuse
/// the rebuild. Three things are.
///
/// A policy survives only as a CID over its reference, which is enough to bind
/// the version but not to reconstruct the reference itself, so a record
/// holding one must not be rebuilt from a delta.
///
/// A differing governance root means the incoming definition describes a
/// different collection that merely shares a name — their collection IDs
/// differ by construction — and the name-keyed cache would otherwise let it
/// take the local one's place. The same root with a differing collection ID
/// is the same situation: a governed identity also commits to the fields'
/// immutability and to branchability, so a definition under the local root
/// that drops either is a different collection too, and must not displace
/// the record that holds them.
///
/// An ungoverned collection's identity commits to branchability but not to its
/// fields' immutability, which stays behind the root, so a rebuild of one drops
/// the immutable flags. Branchability needs no entry here: an ungoverned delta
/// carries the flag, and two definitions of one collection ID agree on it.
fn uncarried_commitments(
    stored: &CollectionVersion,
    incoming: &CollectionVersion,
) -> Vec<&'static str> {
    let mut commitments = Vec::new();
    if stored.policy.is_some() {
        commitments.push("an access control policy");
    }
    if stored.governance_root != incoming.governance_root {
        commitments.push("a different governance root");
    } else if stored.governance_root.is_some() && stored.collection_id != incoming.collection_id {
        commitments.push("a different collection ID under the same root");
    }
    if stored.governance_root.is_none() && stored.fields.iter().any(|field| field.immutable) {
        commitments.push("@immutable fields");
    }
    commitments
}
