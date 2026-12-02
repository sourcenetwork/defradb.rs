use crdt::field::LwwField;
use crdt::stored::{Part, StoredField, ValueKind};
use crdt::{DeltaParts, FieldCrdt, FieldCrdtError, FieldWrite, MergeResult};
use defra_core::{CrdtDelta, CustomDeltaPayload};
use document::{FieldOp, NormalValue};
use schema::{CType, CrdtName, FieldDescription};

pub(super) struct Vector;

pub(super) fn value(number: f64) -> NormalValue {
    NormalValue::Float64Array(vec![number])
}

fn name() -> CrdtName {
    CrdtName::new("probe").unwrap()
}

impl FieldCrdt for Vector {
    fn ctype(&self) -> CType {
        CType::Custom(name())
    }
    fn replicates_ops(&self) -> bool {
        false
    }
    fn op(&self, input: NormalValue, creating: bool) -> Result<FieldOp, FieldCrdtError> {
        LwwField.op(input, creating)
    }
    fn apply(
        &self,
        field: &FieldDescription,
        current: Option<&NormalValue>,
        op: &FieldOp,
    ) -> Result<NormalValue, FieldCrdtError> {
        LwwField.apply(field, current, op)
    }
    fn write<'value>(
        &self,
        value: &'value NormalValue,
        op: Option<&'value FieldOp>,
    ) -> FieldWrite<'value> {
        LwwField.write(value, op)
    }
    fn decode(&self, field: &FieldDescription, data: &[u8]) -> Result<NormalValue, FieldCrdtError> {
        LwwField.decode(field, data)
    }
    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        CrdtDelta::Custom(CustomDeltaPayload {
            crdt: "probe".into(),
            field_name: parts.field_name.into(),
            priority: parts.priority,
            nonce: None,
            collection_version_id: parts.collection_version_id.into(),
            data: parts.data,
        })
    }
    fn state(
        &self,
        field: &FieldDescription,
        priority: u64,
        value: &NormalValue,
    ) -> Result<StoredField, FieldCrdtError> {
        let mut state = LwwField.state(field, priority, value)?;
        state.kind = ValueKind::Custom(name());
        Ok(state)
    }
    fn materialize(&self, part: Part<'_>) -> Option<NormalValue> {
        LwwField.materialize(Part {
            kind: ValueKind::Lww,
            ..part
        })
    }
    fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
        LwwField.merge(state, incoming)
    }
    fn folds_exactly(&self, _part: Part<'_>) -> bool {
        true
    }
}
