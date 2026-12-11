use defra_core::block::CrdtDelta;
use defra_core::block_delta::LwwDeltaPayload;
use document::encoding::{cbor_to_normal_value, normal_value_to_cbor};
use document::{FieldOp, NormalValue};
use schema::{CType, FieldDescription};

use super::{DeltaParts, FieldCrdt, FieldCrdtError, FieldWrite, MergeResult};
use crate::stored::{Part, StoredField, ValueKind};

/// Last-write-wins register: every write restates the whole value, and of two
/// states the one with the higher priority wins, then the one with the greater
/// bytes. Empty bytes are a tombstone, ordered like any other value.
pub struct LwwField;

const WINNER_DIGEST_BYTES: usize = 32;

impl LwwField {
    /// The stored state of a register named `name` holding `value`: nothing
    /// for nil, its CBOR otherwise.
    pub fn stored(name: String, priority: u64, value: &NormalValue) -> crate::Result<StoredField> {
        let value = if value.is_nil() {
            Vec::new()
        } else {
            let mut bytes = Vec::with_capacity(value.cbor_size_hint());
            ciborium::into_writer(&normal_value_to_cbor(value)?, &mut bytes)
                .map_err(|error| document::Error::CborEncode(error.to_string()))?;
            bytes
        };
        Ok(StoredField {
            name,
            kind: ValueKind::Lww,
            priority,
            value,
        })
    }

    /// Build proof-profile state from a CID-verified BLAKE2s block. Every
    /// supported CID has the same prefix, so its digest orders as the CID.
    pub fn block_state_with_digest(
        &self,
        field: &FieldDescription,
        priority: u64,
        digest: &[u8; WINNER_DIGEST_BYTES],
        data: &[u8],
    ) -> crate::Result<StoredField> {
        let state = self.block_state(field, priority, data)?;
        let mut value = Vec::with_capacity(WINNER_DIGEST_BYTES + state.value.len());
        value.extend_from_slice(digest);
        value.extend_from_slice(&state.value);
        Ok(StoredField {
            kind: ValueKind::LwwCid,
            value,
            ..state
        })
    }

    pub fn winner_digest(state: Part<'_>) -> Option<&[u8; WINNER_DIGEST_BYTES]> {
        if state.kind != ValueKind::LwwCid {
            return None;
        }
        state.value.first_chunk()
    }
}

impl FieldCrdt for LwwField {
    fn ctype(&self) -> CType {
        CType::LwwRegister
    }

    fn replicates_ops(&self) -> bool {
        false
    }

    fn op(&self, input: NormalValue, _creating: bool) -> crate::Result<FieldOp> {
        Ok(FieldOp::Set(input))
    }

    fn apply(
        &self,
        _field: &FieldDescription,
        _current: Option<&NormalValue>,
        op: &FieldOp,
    ) -> crate::Result<NormalValue> {
        match op {
            FieldOp::Set(value) => Ok(value.clone()),
            op => Err(FieldCrdtError::UnsupportedOp {
                crdt: CType::LwwRegister,
                op: op.name(),
            }),
        }
    }

    fn write<'value>(
        &self,
        value: &'value NormalValue,
        _op: Option<&'value FieldOp>,
    ) -> FieldWrite<'value> {
        FieldWrite {
            data: value,
            merges: true,
        }
    }

    fn decode(&self, field: &FieldDescription, data: &[u8]) -> crate::Result<NormalValue> {
        if data.is_empty() {
            return Ok(NormalValue::Null);
        }
        ciborium::from_reader(data).map_err(|error| FieldCrdtError::Decode {
            field: field.name.clone(),
            message: error.to_string(),
        })
    }

    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: parts.field_name.to_owned(),
            priority: parts.priority,
            collection_version_id: parts.collection_version_id.to_owned(),
            data: parts.data,
        })
    }

    fn state(
        &self,
        field: &FieldDescription,
        priority: u64,
        value: &NormalValue,
    ) -> crate::Result<StoredField> {
        Self::stored(field.name.clone(), priority, value)
    }

    /// A block carries the register's state: its bytes are the state, and the
    /// tie-break orders them exactly as every replica received them. Bytes
    /// that are not one CBOR value are refused, whether or not they would win.
    fn block_state(
        &self,
        field: &FieldDescription,
        priority: u64,
        data: &[u8],
    ) -> crate::Result<StoredField> {
        let state = StoredField {
            name: field.name.clone(),
            kind: ValueKind::Lww,
            priority,
            value: data.to_vec(),
        };
        if self.materialize(state.part()).is_none() {
            return Err(FieldCrdtError::Decode {
                field: field.name.clone(),
                message: "invalid LWW state".into(),
            });
        }
        Ok(state)
    }

    fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
        let mut reader = match state.kind {
            ValueKind::Lww => state.value,
            ValueKind::LwwCid => state.value.get(WINNER_DIGEST_BYTES..)?,
            _ => return None,
        };
        if reader.is_empty() {
            return Some(NormalValue::Null);
        }
        let value = ciborium::from_reader(&mut reader).ok()?;
        if !reader.is_empty() {
            return None;
        }
        cbor_to_normal_value(value).ok()
    }

    fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
        if state.kind != incoming.kind {
            return None;
        }
        let wins_tie = if state.kind == ValueKind::LwwCid {
            let incoming_digest = Self::winner_digest(incoming.part())?;
            match Self::winner_digest(state.part()) {
                Some(digest) => incoming_digest > digest,
                None if state.priority == 0 && state.value.is_empty() => true,
                None => return None,
            }
        } else {
            incoming.value > state.value
        };
        if incoming.priority < state.priority {
            return Some(MergeResult::RejectedLowerPriority {
                current: state.priority,
                incoming: incoming.priority,
            });
        }
        if incoming.priority == state.priority && !wins_tie {
            return Some(MergeResult::RejectedTieBreak);
        }
        state.priority = incoming.priority;
        state.value = incoming.value;
        Some(MergeResult::Applied)
    }

    fn folds_exactly(&self, _state: Part<'_>) -> bool {
        true
    }
}
