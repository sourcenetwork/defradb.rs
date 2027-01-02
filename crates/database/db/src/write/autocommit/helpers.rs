use super::*;
use bytes::Bytes;
use defra_core::cid_encoding::CidText;
use document::{FieldOp, NormalValue};

use crate::block::builder::BlockResult;
use crate::collection::Collection;
use datastore::NamespaceView;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_branchable_collection_block(
    _db: &crate::database::DB,
    collection_name: &str,
    collection: &Collection,
    blockstore: &NamespaceView,
    headstore: &NamespaceView,
    doc_cid: Cid,
    _doc_short_id: u64,
    context: &RequestContext,
    prepared_inputs: Option<&query::prepared::PreparedInputMemo>,
) -> query::error::Result<Option<(Cid, Bytes)>> {
    if !collection.schema().is_branchable {
        return Ok(None);
    }

    let written = write_collection_block_with_inputs(
        blockstore,
        headstore,
        collection.resolved_root_id(),
        collection.version_id(),
        doc_cid,
        context.signing(),
        context.batch_session(),
        prepared_inputs,
    )
    .await
    .map(Some)
    .map_err(|error| error.into_query_error_in(&format!("failed to write collection block for branchable mutation on collection {collection_name}")))?;

    Ok(written)
}

/// Persist a local UPDATE: write the document's changed parts and maintain
/// indexes. A counter increment is a blind operand on the counter's part of
/// the document value, its only stored copy. Embeddings over changed fields
/// use the final field values, and come from `prepared_inputs`: an embedding
/// is a remote input, so a miss ends the attempt with
/// [`query::error::QueryError::NeedsInput`] before anything is written, and
/// the caller fetches it outside the transaction and runs the update again.
/// `heads` is the snapshot the update also builds its blocks from, so the
/// document is scanned for its heads once. The caller has read the
/// collection's definition in this transaction (an attempt's
/// `load_collection_for_write_attempt`, or `validate_collection_for_write`),
/// which is what a definition change conflicts with.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_local_update(
    datastore: &NamespaceView,
    collection: &Collection,
    doc: &mut Document,
    doc_short_id: u64,
    index_manager: &IndexManager,
    modified_fields: &mut rapidhash::RapidHashSet<String>,
    heads: &crate::block::builder::DocHeadsSnapshot,
    run: query::update_parts::Run,
    embedding_config: &crate::search::EmbeddingClientConfig,
    prepared_inputs: &query::prepared::PreparedInputMemo,
) -> query::error::Result<()> {
    apply_field_ops(datastore, collection, doc, doc_short_id, modified_fields).await?;
    crate::write::blob_cut::keep_immutable_seals(
        datastore,
        collection,
        doc,
        doc_short_id,
        modified_fields,
    )
    .await?;
    prepare_tagged_writes(
        datastore,
        collection,
        doc,
        doc_short_id,
        modified_fields,
        heads,
        prepared_inputs,
    )
    .await?;
    let generated = crate::search::embedding::set_embedding_from_inputs(
        &collection.schema().vector_embeddings,
        doc,
        false,
        modified_fields,
        embedding_config,
        prepared_inputs,
    )?;
    modified_fields.extend(generated);
    collection
        .update_with_indexes_parts(
            datastore,
            doc,
            doc_short_id,
            index_manager,
            Some((&*modified_fields, heads, run)),
        )
        .await
        .map_err(|e| match e {
            crate::error::Error::DocumentNotFound(id) => {
                query::error::QueryError::document_not_found(id)
            }
            other => crate::error::index_write_query_error("update", other),
        })
}

/// Persist a local CREATE: write the document + maintain indexes. A counter's
/// initial value is its part of the document value. The caller has read the
/// collection's definition in this transaction, as for [`write_local_update`].
pub(crate) async fn write_local_create(
    datastore: &NamespaceView,
    collection: &Collection,
    doc: &Document,
    doc_short_id: u64,
    index_manager: &IndexManager,
) -> query::error::Result<()> {
    collection
        .create_with_indexes(datastore, doc, doc_short_id, index_manager)
        .await
        .map(|_| ())
        .map_err(|e| crate::error::index_write_query_error("create", e))
}

/// The heads of the document an update writes, read once for both its value
/// operands and its blocks.
pub(crate) async fn load_update_heads(
    collection: &Collection,
    datastore: &NamespaceView,
    doc_short_id: u64,
) -> query::error::Result<crate::block::builder::DocHeadsSnapshot> {
    if collection.schema().is_dagless {
        return crate::write::dagless::load_update_heads(collection, datastore, doc_short_id).await;
    }
    crate::block::builder::DocHeadsSnapshot::load(
        &datastore.sibling(storage::namespace::Namespace::Headstore),
        doc_short_id,
    )
    .await
    .map_err(|error| {
        query::error::QueryError::execution(format!("failed to read document heads: {error}"))
    })
}

fn signing_did(
    signing: &defra_core::signing::SigningConfig,
) -> query::error::Result<identity::Did> {
    use defra_core::signing::SigningKeyType;

    let key_type = match signing.key_type {
        SigningKeyType::Ed25519 => crypto::KeyType::Ed25519,
        SigningKeyType::Secp256k1 => crypto::KeyType::Secp256k1,
        SigningKeyType::Secp256r1 => crypto::KeyType::Secp256r1,
        SigningKeyType::BlsAugV1 => crypto::KeyType::Bls12381,
        SigningKeyType::MlDsa65 => crypto::KeyType::MlDsa65,
        other => {
            return Err(query::error::QueryError::execution(format!(
                "unsupported signing key type for document ownership: {other}"
            )))
        }
    };
    let public = crypto::public_key_from_string(key_type, &signing.public_key_hex)
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    let did = crypto::PublicKey::did(public.as_ref())
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    identity::Did::new(did).map_err(|error| query::error::QueryError::execution(error.to_string()))
}

/// Register the identity of a freshly created document (Go `save()` isAdd):
/// duplicate-check the derived DocID against the mapping, persist the
/// short-ID <-> DocID mapping, register `creator` as the document's ACP owner
/// (or, for a signed local create with no creator, its signing identity), and
/// record block ownership for the genesis composite, field, and encryption
/// blocks. Returns the parsed DocID.
///
/// A provider that cannot join the transaction is owed the registration.
/// Its record keeps what lets the node send it as the creator once the
/// request `context` serves is gone: the node's key for the creator, or the
/// delegation the request itself carries, asked about this registration as
/// a verified create is asked when it is admitted. With neither, the record
/// says the registration waits for authority. The same transaction owes the
/// reader `doc`'s genesis asks for, when its collection opted in
/// ([`crate::write::genesis_reader`]).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn register_created_doc(
    acp: Option<&Arc<dyn acp::DocumentACP>>,
    context: &defra_core::RequestContext,
    systemstore: &NamespaceView,
    datastore: &NamespaceView,
    collection: &Collection,
    doc: &Document,
    doc_short_id: u64,
    block_result: &BlockResult,
    gate: crate::collection::create_gate::CreateGate,
) -> query::error::Result<DocID> {
    let relationships = gate.derived.clone();
    let doc_id_str = &block_result.doc_id;

    if let Some(existing_id) = crate::docid::map::get_doc_id(systemstore, doc_short_id)
        .await
        .map_err(|e| query::error::QueryError::execution(e.to_string()))?
    {
        return Err(query::error::QueryError::execution(format!(
            "a document with the given ID already exists. DocID: {existing_id}"
        )));
    }

    let existing = crate::docid::map::get_doc_ref(systemstore, doc_id_str)
        .await
        .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
    if let Some(doc_ref) = existing {
        let is_deleted = collection
            .is_deleted(datastore, doc_ref.doc_short_id)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        if is_deleted {
            return Err(query::error::QueryError::DocumentDeleted(
                doc_id_str.to_string(),
            ));
        }
        return Err(query::error::QueryError::DocumentAlreadyExists(
            doc_id_str.to_string(),
        ));
    }

    let root_id = collection.resolved_root_id();
    if collection.schema().is_dagless {
        // No merge adds an alias, so the canonical pair is the whole mapping.
        crate::docid::map::set_canonical_doc_id(systemstore, root_id, doc_short_id, doc_id_str)
            .await
    } else {
        crate::docid::map::set_doc_id_mapping(systemstore, root_id, doc_short_id, doc_id_str).await
    }
    .map_err(|e| query::error::QueryError::execution(e.to_string()))?;

    let first_block = defra_core::Block::from_dag_cbor(&block_result.block).ok();
    let states_no_owner = first_block
        .as_ref()
        .is_some_and(defra_core::Block::states_no_owner);

    // A document added without an identity on a node in Vera mode says so
    // in its signed first block. The statement is recorded with the block,
    // so the document is public here from this commit on. A block that
    // makes the statement for a document somebody creates would tell every
    // peer a document with an owner is public: it is never committed.
    if let (Some(provider), Some(policy)) = (acp, collection.schema().policy.as_ref()) {
        let no_owner = if collection.schema().is_dagless {
            context.creator().is_none()
        } else {
            states_no_owner
        };
        if provider.vera_mode() && no_owner {
            if let Some(creator) = context.creator() {
                return Err(query::error::QueryError::execution(format!(
                    "the first block of document {doc_id_str} states it has no owner, but {creator} creates it"
                )));
            }
            provider
                .record_unowned(
                    &systemstore.sibling(storage::namespace::Namespace::Acpstore),
                    &policy.id,
                    &policy.resource_name,
                    doc_id_str,
                )
                .await
                .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        }
    }

    // Registration happens only here, on the create branch. A signed local
    // genesis without an explicit creator is owned by its verified signer on
    // replicas, so register that same signer here. An external provider cannot
    // join this transaction, so the registration it is owed is recorded here
    // and settled after the commit.
    let signed_creator = if context.creator().is_none()
        && !states_no_owner
        && acp.is_some_and(|provider| provider.supports_transactions())
        && first_block
            .as_ref()
            .is_some_and(|block| block.signature.is_some())
    {
        context
            .signing()
            .map(signing_did)
            .transpose()?
            .map(|did| did.to_string())
    } else {
        None
    };
    if let (Some(provider), Some(policy), Some(creator)) = (
        acp,
        collection.schema().policy.as_ref(),
        context.creator().map(str::to_owned).or(signed_creator),
    ) {
        let creator = identity::Did::new(&creator)
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        // Under a policy another deployment owns, the owner's home is the
        // only one that registers: nothing is owed to this node's provider.
        if provider.is_foreign_policy(&policy.id) {
            return Err(query::error::QueryError::from_acp(
                acp::Error::ForeignPolicy {
                    policy: policy.id.clone(),
                    operation: "creating a document".into(),
                },
            ));
        }
        let acpstore = systemstore.sibling(storage::namespace::Namespace::Acpstore);
        match provider.bind_transaction(acpstore.clone()) {
            Some(scoped) => {
                // The local engine decides `create` in this transaction, on
                // reads the commit validates, before it registers.
                if let Some(create) = gate.create.as_deref().filter(|_| !context.dac_bypass()) {
                    let allowed = acp::authorize_create_through(
                        scoped.as_ref(),
                        &creator,
                        &policy.id,
                        create,
                        &relationships,
                    )
                    .await
                    .map_err(query::error::QueryError::from_acp)?;
                    if !allowed {
                        return Err(query::error::QueryError::from_acp(
                            acp::Error::CreateNotAuthorized {
                                doc_id: doc_id_str.to_owned(),
                                reason: format!(
                                    "{creator} may not create {}/{doc_id_str} in its collection",
                                    policy.resource_name
                                ),
                            },
                        ));
                    }
                }
                scoped
                    .register_doc_object(
                        &creator,
                        &policy.id,
                        &policy.resource_name,
                        doc_id_str,
                        &relationships,
                    )
                    .await
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?
            }
            None => {
                // What is recorded is used when no request is there: a
                // bearer this request carries for the creator, or a key the
                // node holds. A request that carries none records none.
                let authority = acp::bound_to_request(provider, context).command_authority(
                    &creator,
                    acp::ProviderCommand::RegisterObject {
                        policy_id: &policy.id,
                        resource: &policy.resource_name,
                        object: doc_id_str,
                        relationships: &relationships,
                    },
                );
                acp::PendingRegistrations::new(&acpstore)
                    .record(
                        &acp::PendingRegistration::new(
                            creator.clone(),
                            &policy.id,
                            &policy.resource_name,
                            doc_id_str,
                        )
                        .with_relationships(relationships)
                        .gated(gate.gated)
                        .after(gate.after)
                        .with_local_create(doc_short_id)
                        .with_authority(authority, context.bearer_names_request())
                        .in_transaction(context.txn().map(|txn| txn.route)),
                    )
                    .await
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
                crate::write::genesis_reader::stage_genesis_reader(
                    provider, context, datastore, collection, doc, &creator, doc_id_str,
                )
                .await?
            }
        }
    }

    register_piece_owners(systemstore, doc.cut_roots(), doc_id_str).await?;
    if !collection.schema().is_dagless {
        register_block_doc_id_mappings(systemstore, block_result, doc_id_str).await?;
        crate::event::arrivals::record(systemstore, collection.resolved_root_id(), doc_id_str)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
    }

    DocID::from_string(doc_id_str)
        .map_err(|e| query::error::QueryError::execution(format!("invalid derived DocID: {}", e)))
}

/// Record block ownership (`/d/b/{cid}/{docID}`) for every block produced by
/// a mutation: the composite, each field block, and each encryption block.
pub(crate) async fn register_block_doc_id_mappings(
    systemstore: &NamespaceView,
    block_result: &BlockResult,
    doc_id: &str,
) -> query::error::Result<()> {
    let mut cids = Vec::with_capacity(1 + block_result.field_cids.len());
    cids.push(block_result.cid);
    cids.extend(block_result.field_cids.iter().copied());
    cids.extend(block_result.encryption_cids.iter().copied());
    for cid in cids {
        crate::docid::map::set_block_doc_id_mapping(systemstore, &CidText::new(&cid), doc_id)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
    }
    Ok(())
}

/// Record that `doc_id` owns the pieces of every Blob list this write cut.
pub(crate) async fn register_piece_owners(
    systemstore: &NamespaceView,
    roots: &[defra_core::ListRoot],
    doc_id: &str,
) -> query::error::Result<()> {
    for root in roots {
        crate::docid::map::set_piece_owner(systemstore, root, doc_id)
            .await
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
    }
    Ok(())
}

/// Give each field this update writes through an operation the value it
/// takes, as this transaction sees it: the operation applied to the stored
/// value. An increment stays a blind operand, so its stored value is read
/// without validation: whatever rests on the result validates its own
/// dependency (an index on the counter reads its part with validation, a
/// whole-document put is validated as a write).
///
/// A causal field's operation counts in the stored value, so that value is
/// read validated: a concurrent write of the field conflicts, and the attempt
/// runs again against the value that won. A write that sets such a field is
/// expressed as the operation from the stored value to the new one.
///
/// A document stored at an older version was read through its lens, and this
/// write moves it to the current one. A causal value is the replay of its
/// blocks, so a lens change to a causal field the write does not name reaches
/// the stored value here, as the edits from the stored value in this write's
/// block; such a field joins `modified_fields`.
async fn apply_field_ops(
    datastore: &NamespaceView,
    collection: &Collection,
    doc: &mut Document,
    doc_short_id: u64,
    modified_fields: &mut rapidhash::RapidHashSet<String>,
) -> query::error::Result<()> {
    let execution =
        |error: &dyn std::fmt::Display| query::error::QueryError::execution(error.to_string());
    let mut blind = Vec::new();
    let mut causal = Vec::new();
    let mut unnamed = Vec::new();
    for field in &collection.schema().fields {
        let Some(crdt) = collection
            .crdts()
            .field(field.crdt_type)
            .filter(|crdt| crdt.tagged().is_none())
        else {
            continue;
        };
        let op = doc.pending_op(&field.name).cloned();
        match crdt.causal() {
            Some(replay) if op.is_some() || modified_fields.contains(&field.name) => {
                causal.push((field, crdt, replay, op, true))
            }
            None => blind.extend(op.map(|op| (field, crdt, op))),
            Some(replay) if doc.get(&field.name).is_some() => {
                unnamed.push((field, crdt, replay, None, false))
            }
            Some(_) => {}
        }
    }
    if !unnamed.is_empty()
        && collection
            .load_version(datastore, doc_short_id)
            .await
            .map_err(|e| execution(&e))?
            .as_deref()
            != Some(collection.version_id())
    {
        causal.extend(unnamed);
    }
    if !blind.is_empty() {
        let stored = collection
            .read_document_unvalidated(datastore, doc_short_id)
            .await
            .map_err(|e| execution(&e))?;
        for (field, crdt, op) in blind {
            let value = crdt
                .apply(
                    field,
                    stored.as_ref().and_then(|stored| stored.get(&field.name)),
                    &op,
                )
                .map_err(|e| execution(&e))?;
            doc.set(field.name.clone(), value)
                .map_err(|e| execution(&e))?;
            doc.edit(field.name.clone(), op)
                .map_err(|e| execution(&e))?;
        }
    }
    if causal.is_empty() {
        return Ok(());
    }
    let doc_id = doc
        .id()
        .cloned()
        .ok_or_else(|| query::error::QueryError::execution("update without a DocID"))?;
    let names = causal
        .iter()
        .map(|(field, ..)| field.name.clone())
        .collect();
    let stored = collection
        .get_with_datastore_fields(datastore, doc_short_id, &doc_id, &names)
        .await
        .map_err(|e| execution(&e))?;
    for (field, crdt, replay, op, named) in causal {
        let current = stored.as_ref().and_then(|stored| stored.get(&field.name));
        if !named {
            if current == doc.get(&field.name) {
                continue;
            }
            modified_fields.insert(field.name.clone());
        }
        // A write of a whole value keeps that value, null included, and is
        // expressed as the edits that make it from the stored one.
        let (value, op) = match op {
            Some(op) => (
                crdt.apply(field, current, &op).map_err(|e| execution(&e))?,
                op,
            ),
            None => {
                let value = doc.get(&field.name).cloned().unwrap_or(NormalValue::Null);
                let op = replay.diff(current, &value).map_err(|e| execution(&e))?;
                (value, op)
            }
        };
        doc.set(field.name.clone(), value)
            .map_err(|e| execution(&e))?;
        // Setting the value drops the pending op; the block still carries it.
        doc.edit(field.name.clone(), op)
            .map_err(|e| execution(&e))?;
    }
    Ok(())
}

/// Prepare each write of a tagged field against its stored state, read
/// without validation: the write's block acts only on the operations that
/// state records, all in its past, so it decides nothing on the state and
/// a concurrent writer of the field never conflicts with it. A write that
/// names no operation sets the field's value. The block's parents are the
/// field's heads in `heads`, the snapshot the update builds its blocks from,
/// one priority above them. The document then holds the value the write
/// leaves and the prepared write ([`FieldOp::Operand`]).
///
/// A document stored at an older version was read through its lens, and this
/// write moves it to the current one. A lens change to a tagged field the
/// write does not name reaches the stored state here, as a set in this
/// write's block, since a tagged state only changes through blocks every peer
/// merges; such a field joins `modified_fields`.
///
/// Each write's data carries a nonce, drawn once per document, field and
/// heads and memoized in `prepared_inputs`, so an attempt that runs again
/// writes the same block, and two peers' equal writes stay two operations.
async fn prepare_tagged_writes(
    datastore: &NamespaceView,
    collection: &Collection,
    doc: &mut Document,
    doc_short_id: u64,
    modified_fields: &mut rapidhash::RapidHashSet<String>,
    heads: &crate::block::builder::DocHeadsSnapshot,
    prepared_inputs: &query::prepared::PreparedInputMemo,
) -> query::error::Result<()> {
    let execution =
        |error: &dyn std::fmt::Display| query::error::QueryError::execution(error.to_string());
    let tagged_fields = collection.schema().fields.iter().filter_map(|field| {
        Some((
            field,
            collection
                .crdts()
                .field(field.crdt_type)
                .and_then(|crdt| crdt.tagged())?,
        ))
    });
    let migrating = tagged_fields.clone().any(|(field, _)| {
        doc.pending_op(&field.name).is_none() && !modified_fields.contains(&field.name)
    }) && collection
        .load_version(datastore, doc_short_id)
        .await
        .map_err(|e| execution(&e))?
        .as_deref()
        != Some(collection.version_id());
    for (field, tagged) in tagged_fields {
        let named = doc.pending_op(&field.name).is_some() || modified_fields.contains(&field.name);
        if !named && !(migrating && doc.get(&field.name).is_some()) {
            continue;
        }
        let state = collection
            .read_part_unvalidated(datastore, doc_short_id, &field.name)
            .await
            .map_err(|e| execution(&e))?;
        let op = match doc.pending_op(&field.name) {
            Some(op) => op.clone(),
            None => FieldOp::Set(doc.get(&field.name).cloned().unwrap_or(NormalValue::Null)),
        };
        if !named {
            let stored = state
                .as_ref()
                .and_then(|state| tagged.materialize(state.part()));
            if stored.as_ref() == doc.get(&field.name) {
                continue;
            }
            modified_fields.insert(field.name.clone());
        }
        let parents: Vec<Vec<u8>> = heads
            .field_heads(&field.name)
            .iter()
            .map(Cid::to_bytes)
            .collect();
        let priority =
            crate::block::builder::next_block_priority(heads.field_max_priority(&field.name))
                .ok_or_else(|| execution(&"field priority overflow"))?;
        let nonce = crate::block::builder::fresh_nonce(
            Some(prepared_inputs),
            (
                "json-nonce-v1",
                collection.collection_id(),
                doc_short_id,
                &field.name,
                priority,
                &parents,
            ),
        )
        .map_err(|e| execution(&e))?;
        let write = crdt::field::tagged::local_write(
            tagged,
            field,
            state.as_ref(),
            &op,
            priority,
            &parents,
            nonce,
        )
        .map_err(|e| execution(&e))?;
        let prepared = write
            .op()
            .ok_or_else(|| execution(&"the prepared operand does not encode"))?;
        doc.set(field.name.clone(), write.value)
            .map_err(|e| execution(&e))?;
        // Setting the value drops the pending op; the block still carries it.
        doc.edit(field.name.clone(), prepared)
            .map_err(|e| execution(&e))?;
    }
    Ok(())
}

pub(crate) fn ensure_collection_is_active(
    db: &DB,
    collection_name: &str,
    collection: &Collection,
) -> query::error::Result<()> {
    let is_active = db
        .find_collection_by_id(collection.collection_id())
        .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
        .is_some();

    if is_active {
        Ok(())
    } else {
        Err(query::error::QueryError::collection_not_found(
            collection_name,
        ))
    }
}

impl AutoCommitMutator {
    /// The collection's read guard, then its definition: resolved after the
    /// guard, so a patch or an index committed under the write guard is the
    /// definition this write uses.
    pub(super) async fn guarded_collection(
        &self,
        context: &RequestContext,
        collection_name: &str,
    ) -> query::error::Result<((), Collection)> {
        let collection = self.collection_for(context, collection_name).await?;
        ensure_collection_is_active(&self.db, collection_name, &collection)?;
        crate::chunk::user_writes::ensure_user_writable(collection.schema())?;
        Ok(((), collection))
    }

    /// The collection `collection_name` as `context` works through it: the
    /// version it selects when that version carries the name (possibly
    /// inactive, as Go writes through the selected collection), otherwise the
    /// active one.
    pub(super) async fn collection_for(
        &self,
        context: &RequestContext,
        collection_name: &str,
    ) -> query::error::Result<Collection> {
        if let Some(version_id) = context.collection_version() {
            let selected = self
                .db
                .get_collection_by_version_id_full(version_id)
                .await
                .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?;
            if let Some(collection) = selected.filter(|c| c.name() == collection_name) {
                return Ok(collection);
            }
        }
        self.get_collection_or_err(collection_name)
    }

    /// Get collection from DB cache or return a not-found error.
    pub(crate) fn get_collection_or_err(
        &self,
        collection_name: &str,
    ) -> query::error::Result<Collection> {
        self.db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))
    }
}

/// A delete keeps the document's ACP object: its owner and relationships
/// still decide who reads the history the node retains (`_commits`, blocks,
/// P2P serving), as Go keeps them, and a later revocation still applies.
/// Only purging that history removes the object; a truncate keeps it, as
/// Go's does.
/// A remote provider that archives a deleted document's object
/// ([`acp::DocumentACP::stages_archive_on_delete`], vera.rs) reads a missing
/// object as denied, and is owed the archive in this transaction, made as
/// the object's owner whoever `context`'s identity is, so the delete and the
/// archive commit together; the delete is refused, and nothing is deleted,
/// when the archive cannot be staged (no identity, no owner, or the owner
/// cannot be learned now) ([`acp::TransactionOutbox::stage_archive`],
/// `proofs/tla/ArchiveOnDelete.tla`). Any other remote provider keeps the
/// object too: its registration, owed or held, stays, so the delete and
/// every earlier change replicate to nodes that wait for the provider to
/// hold the document.
/// A `@dagless` document leaves no history to decide about: a provider that
/// joins the transaction drops its object and grants, so the same content
/// created again takes no earlier owner or reader.
pub(crate) async fn archive_deleted_doc(
    provider: Option<&Arc<dyn acp::DocumentACP>>,
    systemstore: &NamespaceView,
    collection: &Collection,
    doc_id: &DocID,
    context: &defra_core::RequestContext,
    staged: acp::StagedCount,
) -> query::error::Result<()> {
    let (Some(provider), Some(policy)) = (provider, collection.schema().policy.as_ref()) else {
        return Ok(());
    };
    if collection.schema().is_dagless {
        let acpstore = systemstore.sibling(storage::namespace::Namespace::Acpstore);
        let doc_id = doc_id.to_string();
        let unowned = acp::UnownedDocuments::new(&acpstore);
        if unowned
            .contains(&policy.id, &policy.resource_name, &doc_id)
            .await
            .map_err(query::error::QueryError::from_acp)?
        {
            return unowned
                .forget(&policy.id, &policy.resource_name, &doc_id)
                .await
                .map_err(query::error::QueryError::from_acp);
        }
        crate::collection::acp::release_purged_doc_objects(
            Some(provider),
            acpstore,
            collection.schema(),
            [doc_id.as_str()],
        )
        .await
        .map_err(query::error::QueryError::from_acp)?;
    }
    // A foreign policy's registration stays on its home deployment.
    if !provider.stages_archive_on_delete() || provider.is_foreign_policy(&policy.id) {
        return Ok(());
    }
    let acpstore = systemstore.sibling(storage::namespace::Namespace::Acpstore);
    if acp::UnownedDocuments::new(&acpstore)
        .contains(&policy.id, &policy.resource_name, &doc_id.to_string())
        .await
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?
    {
        return Ok(());
    }
    let refused =
        |error: acp::Error| query::error::QueryError::permission_denied(error.to_string());
    let actor = context
        .identity()
        .map(identity::Did::new)
        .transpose()
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?
        .ok_or_else(|| {
            refused(acp::Error::NotOwner {
                operation: "archive the deleted document's object without an identity".into(),
            })
        })?;
    let bound = provider
        .bind_request(context)
        .unwrap_or_else(|| Arc::clone(provider));
    let Some(outbox) = bound.transaction_outbox(&acpstore, staged) else {
        return Ok(());
    };
    outbox
        .stage_archive(acp::StageArchive {
            txn: context.txn().map(|txn| txn.route),
            actor: &actor,
            policy_id: &policy.id,
            resource: &policy.resource_name,
            object: &doc_id.to_string(),
        })
        .await
        .map_err(|error| match error {
            acp::Error::ProviderUnavailable(_) | acp::Error::OwedCheckUnavailable { .. } => {
                query::error::QueryError::execution(error.to_string())
            }
            other => refused(other),
        })?;
    Ok(())
}
