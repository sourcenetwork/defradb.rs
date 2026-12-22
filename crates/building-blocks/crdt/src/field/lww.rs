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

const WINNER_DIGEST_BYTES: usize = 32;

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

    /// Build proof-profile state from a CID-verified BLAKE2s block carrying
    /// wire data. Every supported CID has the same prefix, so its digest
    /// orders as the CID.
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

    /// Build proof-profile state from stored canonical bytes. The proof CID
    /// authenticates these exact bytes, so they are kept as they are; the
    /// declared kind is still checked.
    pub fn stored_state_with_digest(
        &self,
        field: &FieldDescription,
        priority: u64,
        digest: &[u8; WINNER_DIGEST_BYTES],
        data: &[u8],
    ) -> crate::Result<StoredField> {
        // Check the kind without the wire path, which would project a stored
        // relation map that resembles a FieldValue envelope.
        project(field, Self::read_item(field, data)?)?;
        let mut value = Vec::with_capacity(WINNER_DIGEST_BYTES + data.len());
        value.extend_from_slice(digest);
        value.extend_from_slice(data);
        Ok(StoredField {
            name: field.name.clone(),
            kind: ValueKind::LwwCid,
            priority,
            value,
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
        let mut reader = match state.kind {
            ValueKind::Lww => state.value,
            ValueKind::LwwCid => state.value.get(WINNER_DIGEST_BYTES..)?,
            _ => return None,
        };
        if reader.is_empty() {
            return Some(NormalValue::Null);
        }
        if let Some(floats) = decode_f64_array(reader) {
            return Some(NormalValue::Float64Array(floats));
        }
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

/// A non-empty CBOR array whose items are all half-, single- or double-precision
/// floats, read straight into a `Vec<f64>`: the layout of an embedding (a
/// `Float32` field stores each value in the narrowest width that holds it
/// exactly, so `0.0`, `-0.0`, `0.5`, `1.0` and `2.0` are 3-byte binary16 items
/// and most others are 5-byte binary32 items). The generic path builds a
/// `ciborium::Value` per item, then a `Vec<Option<f64>>`, then this; the result
/// is the same `Float64Array`. Anything else (nulls, integers, trailing bytes)
/// is left to the generic path.
fn decode_f64_array(bytes: &[u8]) -> Option<Vec<f64>> {
    let (&head, mut rest) = bytes.split_first()?;
    if head >> 5 != 4 {
        return None;
    }
    let len = match head & 0x1f {
        len @ 0..=23 => usize::from(len),
        24 => {
            let (&len, tail) = rest.split_first()?;
            rest = tail;
            usize::from(len)
        }
        25 => {
            let (len, tail) = rest.split_at_checked(2)?;
            rest = tail;
            usize::from(u16::from_be_bytes(len.try_into().ok()?))
        }
        26 => {
            let (len, tail) = rest.split_at_checked(4)?;
            rest = tail;
            u32::from_be_bytes(len.try_into().ok()?) as usize
        }
        _ => return None,
    };
    // Every item is at least three bytes, so a length the bytes cannot hold is
    // refused before anything is allocated for it.
    if len == 0 || rest.len() / 3 < len {
        return None;
    }
    let mut floats = Vec::with_capacity(len);
    for _ in 0..len {
        let (&tag, tail) = rest.split_first()?;
        match tag {
            0xf9 => {
                let (bits, tail) = tail.split_at_checked(2)?;
                floats.push(f64::from(half::f16::from_be_bytes(bits.try_into().ok()?)));
                rest = tail;
            }
            0xfa => {
                let (bits, tail) = tail.split_at_checked(4)?;
                floats.push(f64::from(f32::from_be_bytes(bits.try_into().ok()?)));
                rest = tail;
            }
            0xfb => {
                let (bits, tail) = tail.split_at_checked(8)?;
                floats.push(f64::from_be_bytes(bits.try_into().ok()?));
                rest = tail;
            }
            _ => return None,
        }
    }
    rest.is_empty().then_some(floats)
}

#[cfg(test)]
mod f64_array_fast_path_tests {
    use super::decode_f64_array;
    use document::encoding::cbor_to_normal_value;

    fn generic(bytes: &[u8]) -> Option<document::NormalValue> {
        let value: ciborium::Value = ciborium::from_reader(bytes).ok()?;
        cbor_to_normal_value(value).ok()
    }

    /// An array header for `len` items, then the items: single-precision for
    /// even indexes, double for odd ones, as a mixed-width embedding stores them.
    fn mixed_width_array(len: usize) -> Vec<u8> {
        let mut bytes = match len {
            0..=23 => vec![0x80 | len as u8],
            24..=255 => vec![0x98, len as u8],
            256..=65535 => [vec![0x99], (len as u16).to_be_bytes().to_vec()].concat(),
            _ => [vec![0x9a], (len as u32).to_be_bytes().to_vec()].concat(),
        };
        for i in 0..len {
            let value = i as f32 * 0.37 - 5.0;
            if i % 2 == 0 {
                bytes.push(0xfa);
                bytes.extend_from_slice(&value.to_be_bytes());
            } else {
                bytes.push(0xfb);
                bytes.extend_from_slice(&(f64::from(value) * 1.000_000_1).to_be_bytes());
            }
        }
        bytes
    }

    #[test]
    fn fast_path_matches_the_generic_decoder_for_every_header_width() {
        for len in [1usize, 23, 24, 255, 256, 768, 70_000] {
            let bytes = mixed_width_array(len);
            let fast = decode_f64_array(&bytes).expect("all-float array takes the fast path");
            assert_eq!(
                generic(&bytes),
                Some(document::NormalValue::Float64Array(fast)),
                "len {len}"
            );
        }
    }

    #[test]
    fn half_float_arrays_take_the_fast_path() {
        let values = [0.0_f32, -0.0, 0.5, 1.0, 2.0, -1.5, 0.1];
        let mut bytes = vec![0x80 | values.len() as u8];
        for value in values {
            let bits = half::f16::from_f32(value).to_be_bytes();
            bytes.push(0xf9);
            bytes.extend_from_slice(&bits);
        }
        // `0.1` is not binary16-exact: half widening matches the generic path.
        let fast = decode_f64_array(&bytes).expect("half-float array takes the fast path");
        assert_eq!(
            generic(&bytes),
            Some(document::NormalValue::Float64Array(fast))
        );
    }

    #[test]
    fn a_stored_float32_vector_with_zeroes_takes_the_fast_path() {
        let value =
            document::encoding::normal_value_to_cbor(&document::NormalValue::Float32Array(vec![
                0.1, 0.0, 0.0,
            ]))
            .unwrap();
        let mut bytes = Vec::new();
        ciborium::into_writer(&value, &mut bytes).unwrap();
        // The zeroes are binary16 and the decimal is binary32.
        assert_eq!(
            bytes,
            vec![0x83, 0xfa, 0x3d, 0xcc, 0xcc, 0xcd, 0xf9, 0x00, 0x00, 0xf9, 0x00, 0x00]
        );
        let fast = decode_f64_array(&bytes).expect("mixed half-float array takes the fast path");
        assert_eq!(fast, vec![f64::from(0.1_f32), 0.0, 0.0]);
        assert_eq!(
            generic(&bytes),
            Some(document::NormalValue::Float64Array(fast))
        );
    }

    #[test]
    fn anything_else_is_left_to_the_generic_decoder() {
        // null item, integer item, empty array, trailing byte, and a header
        // promising more items than there are bytes.
        let with_null = [vec![0x82, 0xfa], 1.5f32.to_be_bytes().to_vec(), vec![0xf6]].concat();
        let with_int = [vec![0x82, 0xfa], 1.5f32.to_be_bytes().to_vec(), vec![0x02]].concat();
        let empty = vec![0x80];
        let mut trailing = mixed_width_array(3);
        trailing.push(0);
        let mut truncated = mixed_width_array(3);
        truncated[0] = 0x84;
        let huge = vec![0x9a, 0xff, 0xff, 0xff, 0xff, 0xf9, 0, 0];
        for bytes in [&with_null, &with_int, &empty, &trailing, &truncated, &huge] {
            assert_eq!(decode_f64_array(bytes), None);
        }
    }
}
