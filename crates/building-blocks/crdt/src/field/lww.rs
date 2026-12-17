use defra_core::block::CrdtDelta;
use defra_core::block_delta::LwwDeltaPayload;
use document::encoding::{
    cbor_to_normal_value, lossless_float_json_to_cbor, normal_value_to_cbor, register_json_to_cbor,
};
use document::{FieldOp, NormalValue};
use schema::{CType, FieldDescription, FieldKind, ScalarKind};

mod projection;
use projection::project;

use super::{DeltaParts, FieldCrdt, FieldCrdtError, FieldWrite, MergeResult};
use crate::stored::{Part, StoredField, ValueKind};

/// Last-write-wins register: every write restates the whole value, and of two
/// states the one with the higher priority wins, then the one with the greater
/// bytes. Empty bytes are a tombstone, ordered like any other value.
pub struct LwwField;

impl LwwField {
    fn read_item(field: &FieldDescription, data: &[u8]) -> crate::Result<ciborium::Value> {
        if data.is_empty() {
            return Ok(ciborium::Value::Null);
        }
        let invalid = || FieldCrdtError::Decode {
            field: field.name.clone(),
            message: "invalid LWW state".into(),
        };
        let mut rest = data;
        let item = ciborium::from_reader(&mut rest).map_err(|_| invalid())?;
        if !rest.is_empty() {
            return Err(invalid());
        }
        Ok(item)
    }

    // Only a wire document carries FieldValue wrappers. A stored relation
    // already holds the field map, even if that map resembles an envelope.
    // The wire carries no child schema: preserve its JSON shape on both
    // paths. Absent keys stay absent, explicit nulls remain, and child
    // Blobs are number arrays, indistinguishable from integer lists.
    fn from_wire(
        field: &FieldDescription,
        priority: u64,
        item: ciborium::Value,
    ) -> crate::Result<StoredField> {
        let item = if field.kind.is_relation() {
            projection::document_fields(item)
        } else {
            item
        };
        let projected = project(field, item)?;
        Self::encode(field.name.clone(), priority, &projected, Some(&field.kind))
    }

    /// The stored state of a register named `name` holding `value`: nothing
    /// for nil, its CBOR otherwise.
    pub fn stored(name: String, priority: u64, value: &NormalValue) -> crate::Result<StoredField> {
        Self::encode(name, priority, value, None)
    }

    fn encode(
        name: String,
        priority: u64,
        value: &NormalValue,
        kind: Option<&FieldKind>,
    ) -> crate::Result<StoredField> {
        let value = if value.is_nil() {
            Vec::new()
        } else {
            let mut bytes = Vec::with_capacity(value.cbor_size_hint());
            use serde_json::Value as Json;
            let json = matches!(kind, Some(FieldKind::Scalar(k))
                if k.base_kind() == ScalarKind::NillableJson);
            let mut item = match value {
                NormalValue::Json(v @ (Json::Array(_) | Json::Object(_))) if json => {
                    register_json_to_cbor(v)?
                }
                // A child's number array may be a Blob. Keep the original
                // float vote wherever it can express the value exactly,
                // including when storing materialized values without a schema.
                NormalValue::Json(v) => lossless_float_json_to_cbor(v)?,
                NormalValue::JsonArray(items) => ciborium::Value::Array(
                    items
                        .iter()
                        .map(lossless_float_json_to_cbor)
                        .collect::<document::Result<_>>()?,
                ),
                _ => normal_value_to_cbor(value)?,
            };
            // NaN payloads and widths are not distinct register votes.
            match &mut item {
                ciborium::Value::Float(n) if n.is_nan() => *n = f64::NAN,
                ciborium::Value::Array(items) => {
                    for item in items {
                        if let ciborium::Value::Float(n) = item {
                            if n.is_nan() {
                                *n = f64::NAN;
                            }
                        }
                    }
                }
                _ => {}
            }
            ciborium::into_writer(&item, &mut bytes)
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

    /// The value the register holds, read as `field` declares it. The bytes
    /// are canonical state, which is what [`Self::state`] and
    /// [`Self::block_state`] both write, so a value read here and stored
    /// again is unchanged.
    fn decode(&self, field: &FieldDescription, data: &[u8]) -> crate::Result<NormalValue> {
        project(field, Self::read_item(field, data)?)
    }

    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: parts.field_name.to_owned(),
            priority: parts.priority,
            collection_version_id: parts.collection_version_id.to_owned(),
            data: parts.data,
        })
    }

    /// The state a local write leaves: the wire value read back as `field`
    /// declares it, then stored canonically. The read is what makes a local
    /// state and a replicated `block_state` of the same write the same bytes,
    /// which the equal-priority tie-break compares.
    fn state(
        &self,
        field: &FieldDescription,
        priority: u64,
        value: &NormalValue,
    ) -> crate::Result<StoredField> {
        // A relation read from storage is already a field map. Only a
        // typed document serializes with an extra FieldValue envelope.
        if field.kind.is_relation()
            && !matches!(
                value,
                NormalValue::Document(_)
                    | NormalValue::NillableDocument(_)
                    | NormalValue::DocumentArray(_)
                    | NormalValue::NillableDocumentArray(_)
                    | NormalValue::NillableDocumentElementArray(_)
            )
        {
            return Self::encode(field.name.clone(), priority, value, Some(&field.kind));
        }
        let item = ciborium::Value::serialized(value)
            .map_err(|error| FieldCrdtError::Encode(error.to_string()))?;
        Self::from_wire(field, priority, item)
    }

    /// Compare the declared value's canonical bytes, not its wire spelling.
    fn block_state(
        &self,
        field: &FieldDescription,
        priority: u64,
        data: &[u8],
    ) -> crate::Result<StoredField> {
        Self::from_wire(field, priority, Self::read_item(field, data)?)
    }

    fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
        if state.kind != ValueKind::Lww {
            return None;
        }
        if state.value.is_empty() {
            return Some(NormalValue::Null);
        }
        let mut reader = state.value;
        let value = ciborium::from_reader(&mut reader).ok()?;
        if !reader.is_empty() {
            return None;
        }
        cbor_to_normal_value(value).ok()
    }

    fn merge(&self, state: &mut StoredField, mut incoming: StoredField) -> Option<MergeResult> {
        // Only a legacy CBOR null can be identified without a schema.
        // Preserve all other bytes, in particular nullable typed arrays.
        for part in [&mut *state, &mut incoming] {
            if part.value == [0xf6] {
                part.value.clear();
            }
        }
        if incoming.priority < state.priority {
            return Some(MergeResult::RejectedLowerPriority {
                current: state.priority,
                incoming: incoming.priority,
            });
        }
        if incoming.priority == state.priority && incoming.value <= state.value {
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
