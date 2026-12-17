//! A state-based field's merge: the incoming state joins the field's register,
//! the datastore entry merges resolve against.
use super::*;
use crate::collection::value::{is_json_field, FieldOrder};
use crdt::field::LwwField;
use crdt::stored::{StoredField, StoredParts, ValueKind};
use crdt::FieldCrdt;
use defra_core::block::FieldDelta;
use storage::keys::CRDTValueKey;

use super::field::FieldMergeResult;

/// The register of one field of one document: its state's bytes and its
/// priority, under two datastore keys. Both reads are validated, since the
/// merge decides on them.
struct Register {
    value_key: Vec<u8>,
    priority_key: Vec<u8>,
}

impl Register {
    fn new(collection_version_id: &str, doc_id: &str, field_name: &str) -> Self {
        let value_key = CRDTValueKey::new(
            collection_version_id.to_owned(),
            doc_id.as_bytes().to_vec(),
            field_name.to_owned(),
        );
        Self {
            priority_key: value_key.priority_key().bytes(),
            value_key: value_key.bytes(),
        }
    }

    /// The register's state; a register never written holds its type's
    /// starting state at priority 0.
    async fn read(
        &self,
        datastore: &NamespaceView,
        start: StoredField,
    ) -> std::result::Result<StoredField, MergeError> {
        let priority = datastore
            .get(&self.priority_key)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?
            .map_or(0, |bytes| {
                crate::block::builder::decode_priority_varint(&bytes)
            });
        let value = datastore
            .get(&self.value_key)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?
            .map(|bytes| bytes.to_vec())
            .unwrap_or_default();
        Ok(StoredField {
            priority,
            value,
            ..start
        })
    }

    /// Store `state`; empty bytes remove the value key.
    async fn write(
        &self,
        datastore: &NamespaceView,
        state: &StoredField,
    ) -> std::result::Result<(), MergeError> {
        if state.value.is_empty() {
            datastore
                .delete(&self.value_key)
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?;
        } else {
            datastore
                .set(&self.value_key, &state.value)
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?;
        }
        datastore
            .set(
                &self.priority_key,
                &crate::block::builder::encode_priority_varint(state.priority),
            )
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))
    }
}

impl<B> DbMergeHandler<B>
where
    B: blockstore::Blockstore,
{
    /// Join the state of the document value into `state` when the headstore
    /// is ahead of the register.
    ///
    /// Two priority stores can disagree for a field: the headstore tracks the
    /// authoritative current priority (advanced by BOTH local writes and
    /// merges), while the register is advanced ONLY by merges. A local write
    /// therefore pushes the headstore (and materialized doc) ahead of a stale
    /// register. When the headstore is ahead, the document's value at the
    /// headstore priority joins the register, so the merge resolves against
    /// the true current state instead of the stale entry (otherwise a
    /// re-walked ancestor delta clobbers a concurrent local write and replicas
    /// diverge). Returns whether the document exists, and whether `state`
    /// changed.
    #[allow(clippy::too_many_arguments)]
    async fn reseed_from_document(
        &self,
        headstore: &NamespaceView,
        datastore: &NamespaceView,
        crdt: &dyn FieldCrdt,
        field: &FieldDescription,
        collection: Option<&Collection>,
        state: &mut StoredField,
        doc_id_str: &str,
        doc_short_id: u64,
        reads: &mut super::block_reads::BlockReads,
    ) -> std::result::Result<(bool, bool), MergeError> {
        let Some(collection) = collection else {
            return Ok((false, false));
        };
        if state.kind == ValueKind::LwwCid {
            let bytes = datastore
                .get_parts(&collection.doc_key(doc_short_id), &[])
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?;
            let Some(bytes) = bytes else {
                return Ok((false, false));
            };
            let parts = StoredParts::decode(&bytes).ok_or_else(|| {
                MergeError::BlockDecode("invalid proof-profile document state".into())
            })?;
            let Some(seed) = parts.fields.values().find(|part| part.name == field.name) else {
                return Ok((true, false));
            };
            let seeded = crdt
                .merge(state, seed.to_field())
                .ok_or_else(|| {
                    MergeError::BlockDecode("invalid proof-profile register state".into())
                })?
                .was_applied();
            return Ok((true, seeded));
        }
        let hs_priority = reads
            .field_priority(headstore, doc_short_id, &field.name)
            .await
            .map_err(|e| MergeError::Storage(e.to_string()))?;
        // Fast path: the register is strictly ahead of the headstore, so
        // nothing in the materialized doc can improve it. Equal priority
        // still needs the merge below to apply the tie-break.
        if state.priority != 0 && state.priority > hs_priority {
            return Ok((true, false));
        }
        let Ok(doc_id) = DocID::from_string(doc_id_str) else {
            return Ok((false, false));
        };
        let Some(existing_doc) = reads
            .document(collection, datastore, doc_short_id, &doc_id)
            .await?
        else {
            return Ok((false, false));
        };
        let Some(field_value) = existing_doc.get(&field.name) else {
            return Ok((true, false));
        };
        if hs_priority == 0 {
            return Ok((true, false));
        }
        let failed = |error: crdt::FieldCrdtError| MergeError::MergeFailed(error.to_string());
        let seed =
            if state.kind == ValueKind::Lww && (is_json_field(field) || field.kind.is_relation()) {
                // Rebuild the local vote before a schema-blind conversion can
                // round nested integers. A stored relation is already a field
                // map: unlike block_state, state does not unwrap it again.
                match crdt.state(field, hs_priority, field_value) {
                    Err(crdt::FieldCrdtError::Decode { .. }) => {
                        // A legacy non-finite array is readable but not valid JSON.
                        crdt::field::LwwField::stored(field.name.clone(), hs_priority, field_value)
                            .map_err(failed)?
                    }
                    result => result.map_err(failed)?,
                }
            } else if state.kind == ValueKind::Lww {
                // Start from storage, not the untagged wire encoding: even a
                // successful projection can mistake a byte string for integers.
                let stored =
                    crdt::field::LwwField::stored(field.name.clone(), hs_priority, field_value)
                        .map_err(failed)?;
                match crdt.block_state(field, hs_priority, &stored.value) {
                    Ok(seed) => seed,
                    Err(crdt::FieldCrdtError::Decode { .. }) => stored,
                    Err(error) => return Err(failed(error)),
                }
            } else {
                let bytes = crdt.encode(field_value).map_err(failed)?;
                crdt.block_state(field, hs_priority, &bytes)
                    .map_err(failed)?
            };
        // Older registers may contain a wire document. Only the document
        // at this priority can distinguish it from a legitimate field map
        // that happens to look like an envelope.
        if state.kind == ValueKind::Lww
            && field.kind.is_relation()
            && state.priority == hs_priority
            && state.value != seed.value
            && crdt
                .block_state(field, hs_priority, &state.value)
                .is_ok_and(|part| part.value == seed.value)
        {
            *state = seed;
            return Ok((true, true));
        }
        let seeded = crdt
            .merge(state, seed)
            .ok_or_else(|| MergeError::MergeFailed("malformed register state".into()))?
            .was_applied();
        Ok((true, seeded))
    }

    /// Join a block's state into the field's register and report the winner.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn merge_field_state(
        &self,
        datastore: &mut NamespaceView,
        headstore: &NamespaceView,
        crdt: &dyn FieldCrdt,
        field: &FieldDescription,
        delta: &FieldDelta<'_>,
        cid: &Cid,
        collection: Option<&Collection>,
        doc_id_str: &str,
        doc_short_id: u64,
        reads: &mut super::block_reads::BlockReads,
    ) -> std::result::Result<FieldMergeResult, MergeError> {
        let failed = |error: crdt::FieldCrdtError| MergeError::MergeFailed(error.to_string());
        let incoming = if collection.is_some_and(|collection| collection.schema().proof_history) {
            let profile = defra_core::BlockCidProfile::Blake2s256;
            if crdt.ctype() != CType::LwwRegister
                || cid.codec() != defra_core::DAG_CBOR_CODEC
                || cid.hash().code() != profile.multihash_code()
            {
                return Err(MergeError::UnsupportedDelta(
                    "invalid proof-profile field block".into(),
                ));
            }
            let digest = cid.hash().digest().try_into().map_err(|_| {
                MergeError::UnsupportedDelta("invalid proof-profile field CID digest".into())
            })?;
            LwwField
                .block_state_with_digest(field, delta.priority, digest, delta.data)
                .map_err(failed)?
        } else {
            match crate::collection::value::replay_block_state(crdt, field, delta) {
                Ok(state) => state,
                Err(error @ crdt::FieldCrdtError::Decode { .. })
                    if crdt.ctype() == schema::CType::LwwRegister =>
                {
                    return Err(MergeError::BlockDecode(error.to_string()));
                }
                Err(error) => return Err(failed(error)),
            }
        };
        let start = StoredField {
            name: incoming.name.clone(),
            kind: incoming.kind,
            priority: 0,
            value: Vec::new(),
        };
        let register = Register::new(delta.collection_version_id, doc_id_str, &field.name);
        let mut state = register.read(datastore, start.clone()).await?;
        // Older LWW registers hold the wire spelling. Normalize it before
        // comparing with either the document seed or the peer's block.
        let mut repaired = false;
        if state.kind == ValueKind::Lww
            && !field.kind.is_relation()
            && !state.value.is_empty()
            && state.priority >= incoming.priority
        {
            match crdt.block_state(field, state.priority, &state.value) {
                Ok(canonical) => {
                    repaired = state.value != canonical.value;
                    state = canonical;
                }
                Err(error @ crdt::FieldCrdtError::Decode { .. }) => {
                    let value = crdt
                        .materialize(state.part())
                        .ok_or_else(|| failed(error))?;
                    let canonical =
                        crdt::field::LwwField::stored(field.name.clone(), state.priority, &value)
                            .map_err(failed)?;
                    repaired = state.value != canonical.value;
                    state = canonical;
                }
                Err(error) => return Err(failed(error)),
            }
        }
        let (doc_exists, seeded) = self
            .reseed_from_document(
                headstore,
                datastore,
                crdt,
                field,
                collection,
                &mut state,
                doc_id_str,
                doc_short_id,
                reads,
            )
            .await?;
        // A document's first block resolves against nothing: the register
        // holds no state of a document that does not exist yet.
        if delta.priority == 1 && !doc_exists {
            state = start;
        }
        let repeated = state.priority == incoming.priority && state.value == incoming.value;
        let applied = crdt
            .merge(&mut state, incoming)
            .ok_or_else(|| MergeError::MergeFailed("malformed register state".into()))?
            .was_applied();
        if applied || seeded || repaired {
            register.write(datastore, &state).await?;
        }
        let value = state
            .part()
            .materialize_for(crdt, crdt::stored::PartSchema::Field(field))
            .ok_or_else(|| {
                MergeError::BlockDecode(format!("undecodable state of field {}", field.name))
            })?;
        let winner_digest = LwwField::winner_digest(state.part()).copied();
        let raw_value = match winner_digest {
            Some(digest) => state.value.split_off(digest.len()),
            None => state.value,
        };
        Ok(FieldMergeResult {
            applied,
            value: Some(value),
            order: Some(FieldOrder {
                priority: state.priority,
                raw_value: Some(raw_value),
                winner_digest,
            }),
            deferred: false,
            op: None,
            parked: None,
            superseded: !applied && !repeated,
            active_result: false,
        })
    }
}
