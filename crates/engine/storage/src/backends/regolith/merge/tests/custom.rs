//! Custom parts: the operator a node builds with its registered types folds
//! and touches parts of a custom kind under the engine's contract.

use crdt::field::LwwField;
use crdt::stored::{Part, StoredDocument, StoredField, ValueKind};
use crdt::{Crdts, DeltaParts, FieldCrdt, FieldCrdtError, FieldWrite, MergeResult, Registration};
use defra_core::{CrdtDelta, CustomDeltaPayload};
use document::{FieldOp, NormalValue};
use regolith::testing::proptest::prelude::*;
use regolith::MergeOperator;
use schema::{CType, CrdtName, FieldDescription};

use crate::merge::{document_parts, DefraMergeOperator};

const NAME: &str = "maxreg";

fn name() -> CrdtName {
    CrdtName::new(NAME).unwrap()
}

/// An integer field whose value is the greatest any replica wrote: a join,
/// so its parts fold exactly in any grouping.
struct MaxRegister;

fn value(bytes: &[u8]) -> Option<i64> {
    Some(i64::from_be_bytes(bytes.try_into().ok()?))
}

/// An empty state, as a fold starts a part from, ranks below every value.
fn rank(bytes: &[u8]) -> Option<i128> {
    match bytes {
        [] => Some(i128::MIN),
        bytes => value(bytes).map(i128::from),
    }
}

fn bytes(value: &NormalValue) -> Result<Vec<u8>, FieldCrdtError> {
    match value {
        NormalValue::Int(value) => Ok(value.to_be_bytes().to_vec()),
        other => Err(FieldCrdtError::InvalidInput {
            crdt: CType::Custom(name()),
            message: format!("{other:?}; a max register holds integers"),
        }),
    }
}

impl FieldCrdt for MaxRegister {
    fn ctype(&self) -> CType {
        CType::Custom(name())
    }

    fn replicates_ops(&self) -> bool {
        false
    }

    fn op(&self, input: NormalValue, _creating: bool) -> Result<FieldOp, FieldCrdtError> {
        Ok(FieldOp::Set(input))
    }

    fn apply(
        &self,
        _field: &FieldDescription,
        _current: Option<&NormalValue>,
        op: &FieldOp,
    ) -> Result<NormalValue, FieldCrdtError> {
        match op {
            FieldOp::Set(input) => Ok(input.clone()),
            other => Err(FieldCrdtError::UnsupportedOp {
                crdt: self.ctype(),
                op: other.name(),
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

    fn block_data(
        &self,
        _field: &FieldDescription,
        value: &NormalValue,
        _op: Option<&FieldOp>,
    ) -> Result<Option<Vec<u8>>, FieldCrdtError> {
        bytes(value).map(Some)
    }

    fn decode(&self, field: &FieldDescription, data: &[u8]) -> Result<NormalValue, FieldCrdtError> {
        value(data)
            .map(NormalValue::Int)
            .ok_or_else(|| FieldCrdtError::Decode {
                field: field.name.clone(),
                message: format!("{} bytes are not a max register", data.len()),
            })
    }

    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        CrdtDelta::Custom(CustomDeltaPayload {
            crdt: NAME.to_owned(),
            field_name: parts.field_name.to_owned(),
            priority: parts.priority,
            nonce: None,
            collection_version_id: parts.collection_version_id.to_owned(),
            data: parts.data,
        })
    }

    fn state(
        &self,
        field: &FieldDescription,
        priority: u64,
        value: &NormalValue,
    ) -> Result<StoredField, FieldCrdtError> {
        Ok(StoredField {
            name: field.name.clone(),
            kind: ValueKind::Custom(name()),
            priority,
            value: bytes(value)?,
        })
    }

    fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
        (state.kind == ValueKind::Custom(name()))
            .then(|| value(state.value).map(NormalValue::Int))
            .flatten()
    }

    fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
        let current = (rank(&state.value)?, state.priority);
        let offered = (rank(&incoming.value)?, incoming.priority);
        if offered <= current {
            return Some(MergeResult::RejectedTieBreak);
        }
        *state = incoming;
        Some(MergeResult::Applied)
    }

    fn folds_exactly(&self, _state: Part<'_>) -> bool {
        true
    }
}

fn operator() -> DefraMergeOperator {
    DefraMergeOperator::new(Crdts::new([Registration::new(MaxRegister)]).unwrap())
}

fn register(id: u32, priority: u64, value: i64) -> StoredField {
    StoredField {
        name: format!("best{id}"),
        kind: ValueKind::Custom(name()),
        priority,
        value: value.to_be_bytes().to_vec(),
    }
}

/// Parts 0 to 2 are max registers, part 3 an LWW field.
fn documents() -> impl Strategy<Value = StoredDocument> + Clone {
    let part = (0u32..4, 1u64..4, -1000i64..1000).prop_map(|(id, priority, value)| {
        let field = if id < 3 {
            register(id, priority, value)
        } else {
            LwwField::stored(format!("field{id}"), priority, &NormalValue::Int(value)).unwrap()
        };
        (id, field)
    });
    regolith::testing::proptest::collection::vec(part, 1..3).prop_map(|parts| StoredDocument {
        fields: parts.into_iter().collect(),
    })
}

#[test]
fn registered_custom_parts_fold_and_touch_under_engine_contracts() {
    let operands = documents().prop_map(|value| document_parts(&value).unwrap());
    let checked = regolith::testing::check_merge_operator(
        &operator(),
        Just(b"doc".to_vec()),
        documents().prop_map(|value| value.encode().unwrap()),
        operands.clone(),
    )
    .unwrap();
    assert!(checked.folds > 0, "custom operands must fold");
    let checked = regolith::testing::check_touches(
        &operator(),
        Just(b"doc".to_vec()),
        operands,
        regolith::testing::proptest::collection::vec(0u32..5, 0..6),
    )
    .unwrap();
    assert!(checked.folds > 0);
}

const APPEND: &str = "appendreg";

/// A field whose value is the bytes every write appended, in commit order: a
/// grow-only sequence whose merge is concatenation. Concatenation is
/// associative and applying two operands in turn is applying their
/// concatenation, so its parts fold exactly; it is not commutative, which the
/// engine's contract does not need for a fold.
struct AppendRegister;

fn append_name() -> CrdtName {
    CrdtName::new(APPEND).unwrap()
}

fn appended(value: &NormalValue) -> Result<Vec<u8>, FieldCrdtError> {
    match value {
        NormalValue::Bytes(value) => Ok(value.clone()),
        other => Err(FieldCrdtError::InvalidInput {
            crdt: CType::Custom(append_name()),
            message: format!("{other:?}; an append register holds bytes"),
        }),
    }
}

impl FieldCrdt for AppendRegister {
    fn ctype(&self) -> CType {
        CType::Custom(append_name())
    }

    fn replicates_ops(&self) -> bool {
        false
    }

    fn op(&self, input: NormalValue, _creating: bool) -> Result<FieldOp, FieldCrdtError> {
        Ok(FieldOp::Set(input))
    }

    fn apply(
        &self,
        _field: &FieldDescription,
        _current: Option<&NormalValue>,
        op: &FieldOp,
    ) -> Result<NormalValue, FieldCrdtError> {
        match op {
            FieldOp::Set(input) => Ok(input.clone()),
            other => Err(FieldCrdtError::UnsupportedOp {
                crdt: self.ctype(),
                op: other.name(),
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

    fn block_data(
        &self,
        _field: &FieldDescription,
        value: &NormalValue,
        _op: Option<&FieldOp>,
    ) -> Result<Option<Vec<u8>>, FieldCrdtError> {
        appended(value).map(Some)
    }

    fn decode(
        &self,
        _field: &FieldDescription,
        data: &[u8],
    ) -> Result<NormalValue, FieldCrdtError> {
        Ok(NormalValue::Bytes(data.to_vec()))
    }

    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        CrdtDelta::Custom(CustomDeltaPayload {
            crdt: APPEND.to_owned(),
            field_name: parts.field_name.to_owned(),
            priority: parts.priority,
            nonce: None,
            collection_version_id: parts.collection_version_id.to_owned(),
            data: parts.data,
        })
    }

    fn state(
        &self,
        field: &FieldDescription,
        priority: u64,
        value: &NormalValue,
    ) -> Result<StoredField, FieldCrdtError> {
        Ok(StoredField {
            name: field.name.clone(),
            kind: ValueKind::Custom(append_name()),
            priority,
            value: appended(value)?,
        })
    }

    fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
        (state.kind == ValueKind::Custom(append_name()))
            .then(|| Some(NormalValue::Bytes(state.value.to_vec())))
            .flatten()
    }

    fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
        state.value.extend_from_slice(&incoming.value);
        Some(MergeResult::Applied)
    }

    fn folds_exactly(&self, _state: Part<'_>) -> bool {
        true
    }
}

/// An [`AppendRegister`] that records the length of every incoming state, so a
/// test can tell a run folded among the operands (one incoming state as long as
/// the whole run) from the same run applied one at a time (each incoming state
/// one operand long).
#[derive(Default)]
struct RecordingAppend {
    incoming_lens: regolith::sync::SegQueue<usize>,
}

impl RecordingAppend {
    fn incoming_lens(&self) -> Vec<usize> {
        let mut lens = Vec::new();
        while let Some(len) = self.incoming_lens.pop() {
            lens.push(len);
        }
        lens
    }
}

impl FieldCrdt for RecordingAppend {
    fn ctype(&self) -> CType {
        AppendRegister.ctype()
    }

    fn replicates_ops(&self) -> bool {
        false
    }

    fn op(&self, input: NormalValue, creating: bool) -> Result<FieldOp, FieldCrdtError> {
        AppendRegister.op(input, creating)
    }

    fn apply(
        &self,
        field: &FieldDescription,
        current: Option<&NormalValue>,
        op: &FieldOp,
    ) -> Result<NormalValue, FieldCrdtError> {
        AppendRegister.apply(field, current, op)
    }

    fn write<'value>(
        &self,
        value: &'value NormalValue,
        op: Option<&'value FieldOp>,
    ) -> FieldWrite<'value> {
        AppendRegister.write(value, op)
    }

    fn block_data(
        &self,
        field: &FieldDescription,
        value: &NormalValue,
        op: Option<&FieldOp>,
    ) -> Result<Option<Vec<u8>>, FieldCrdtError> {
        AppendRegister.block_data(field, value, op)
    }

    fn decode(&self, field: &FieldDescription, data: &[u8]) -> Result<NormalValue, FieldCrdtError> {
        AppendRegister.decode(field, data)
    }

    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        AppendRegister.delta(parts)
    }

    fn state(
        &self,
        field: &FieldDescription,
        priority: u64,
        value: &NormalValue,
    ) -> Result<StoredField, FieldCrdtError> {
        AppendRegister.state(field, priority, value)
    }

    fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
        AppendRegister.materialize(state)
    }

    fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
        self.incoming_lens.push(incoming.value.len());
        AppendRegister.merge(state, incoming)
    }

    fn folds_exactly(&self, state: Part<'_>) -> bool {
        AppendRegister.folds_exactly(state)
    }
}

/// A long run of exact operands is folded among themselves before it meets the
/// base, rather than applied to it one at a time. Each operand appends one
/// byte, so a fold of the whole run is an incoming state as long as the run
/// and an application of one operand is an incoming state one byte long: the
/// fold path has a single long incoming state and the one-at-a-time path has
/// none. Both give the same bytes, so the value alone would not tell them
/// apart; the lengths do.
#[test]
fn a_long_run_of_exact_operands_folds_before_it_lands() {
    const RUN: usize = 40;

    let operator = |recording: std::sync::Arc<RecordingAppend>| {
        DefraMergeOperator::new(Crdts::new([Registration::new(Recording(recording))]).unwrap())
    };
    /// Hands out one shared recorder under the field's type name.
    struct Recording(std::sync::Arc<RecordingAppend>);
    impl FieldCrdt for Recording {
        fn ctype(&self) -> CType {
            AppendRegister.ctype()
        }
        fn replicates_ops(&self) -> bool {
            false
        }
        fn op(&self, input: NormalValue, creating: bool) -> Result<FieldOp, FieldCrdtError> {
            self.0.op(input, creating)
        }
        fn apply(
            &self,
            field: &FieldDescription,
            current: Option<&NormalValue>,
            op: &FieldOp,
        ) -> Result<NormalValue, FieldCrdtError> {
            self.0.apply(field, current, op)
        }
        fn write<'value>(
            &self,
            value: &'value NormalValue,
            op: Option<&'value FieldOp>,
        ) -> FieldWrite<'value> {
            self.0.write(value, op)
        }
        fn block_data(
            &self,
            field: &FieldDescription,
            value: &NormalValue,
            op: Option<&FieldOp>,
        ) -> Result<Option<Vec<u8>>, FieldCrdtError> {
            self.0.block_data(field, value, op)
        }
        fn decode(
            &self,
            field: &FieldDescription,
            data: &[u8],
        ) -> Result<NormalValue, FieldCrdtError> {
            self.0.decode(field, data)
        }
        fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
            self.0.delta(parts)
        }
        fn state(
            &self,
            field: &FieldDescription,
            priority: u64,
            value: &NormalValue,
        ) -> Result<StoredField, FieldCrdtError> {
            self.0.state(field, priority, value)
        }
        fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
            self.0.materialize(state)
        }
        fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
            self.0.merge(state, incoming)
        }
        fn folds_exactly(&self, state: Part<'_>) -> bool {
            self.0.folds_exactly(state)
        }
    }

    let part = |byte: u8| StoredDocument {
        fields: [(
            0,
            AppendRegister
                .state(
                    &FieldDescription::new(
                        "0",
                        "text0",
                        schema::FieldKind::Scalar(schema::ScalarKind::Blob),
                        CType::Custom(append_name()),
                    ),
                    1,
                    &NormalValue::Bytes(vec![byte]),
                )
                .unwrap(),
        )]
        .into(),
    };
    let base = part(0);
    let chain: Vec<StoredDocument> = (1..=RUN as u8).map(part).collect();
    let operands: Vec<Vec<u8>> = chain
        .iter()
        .map(|operand| document_parts(operand).unwrap())
        .collect();
    let refs: Vec<&[u8]> = operands.iter().map(Vec::as_slice).collect();

    let recording = std::sync::Arc::new(RecordingAppend::default());
    let merged = operator(recording.clone())
        .full_merge(b"doc", Some(&base.encode().unwrap()), &refs)
        .expect("the run merges");
    let lens = recording.incoming_lens();
    assert!(
        lens.contains(&RUN),
        "the run of {RUN} exact operands must be folded among themselves before it lands:          no incoming state was the whole run, only {lens:?}"
    );

    // The same run applied one at a time appends the same bytes, and every
    // incoming state is a single operand.
    let plain = std::sync::Arc::new(RecordingAppend::default());
    let crdts = Crdts::new([Registration::new(Recording(plain.clone()))]).unwrap();
    let mut one_at_a_time = base.clone();
    for next in &chain {
        one_at_a_time.apply(next.clone(), &crdts).unwrap();
    }
    assert_eq!(merged, one_at_a_time.encode().unwrap());
    assert!(
        plain.incoming_lens().iter().all(|len| *len == 1),
        "applying the run one at a time feeds the base one operand at a time, not a folded run"
    );
}

/// Folding goes through the node's registry: an operator without the type
/// keeps the operands apart rather than guess.
#[test]
fn custom_parts_fold_only_with_their_type_registered() {
    let part = |value| {
        document_parts(&StoredDocument {
            fields: [(0, register(0, 1, value))].into(),
        })
        .unwrap()
    };
    let folded = operator().partial_merge(b"doc", &part(3), &part(7));
    assert_eq!(folded, Some(part(7)));
    assert_eq!(
        DefraMergeOperator::default().partial_merge(b"doc", &part(3), &part(7)),
        None
    );
}
