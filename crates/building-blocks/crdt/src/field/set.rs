use std::collections::BTreeMap;
use std::sync::Arc;

use defra_core::block::{CrdtDelta, SetDeltaPayload};
use document::encoding::cbor_to_normal_value;
use document::{FieldOp, NormalValue};
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::{CType, FieldDescription, ScalarArrayKind};
use serde::{Deserialize, Serialize};

use super::{
    DeltaParts, FieldCrdt, FieldCrdtError, FieldWrite, InPast, MergeResult, Tag, TaggedCrdt,
};
use crate::stored::{Part, StoredField, ValueKind};

/// Last-write-wins element set: each element keeps the add or remove operation
/// with the highest priority, then an add over a remove, then operation ID. A
/// remove is a tombstone, not absence, so a later add can restore the element
/// and an older add cannot.
pub struct SetField;

/// The domain tag of a set operation's ID, so a digest naming one of the
/// field's operations cannot name another tagged type's.
const SET_BLOCK_DOMAIN: &[u8] = b"defra-set-block\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum SetKind {
    Bool,
    Int,
    Float64,
    Float32,
    String,
    Time,
}

impl SetKind {
    fn of(kind: ScalarArrayKind) -> Option<Self> {
        Some(match kind {
            ScalarArrayKind::BoolArray => Self::Bool,
            ScalarArrayKind::IntArray => Self::Int,
            ScalarArrayKind::Float64Array => Self::Float64,
            ScalarArrayKind::Float32Array => Self::Float32,
            ScalarArrayKind::StringArray => Self::String,
            ScalarArrayKind::DateTimeArray => Self::Time,
            ScalarArrayKind::NillableBoolArray
            | ScalarArrayKind::NillableIntArray
            | ScalarArrayKind::NillableFloat64Array
            | ScalarArrayKind::NillableFloat32Array
            | ScalarArrayKind::NillableStringArray
            | ScalarArrayKind::NillableDateTimeArray => return None,
            _ => return None,
        })
    }

    fn of_field(field: &FieldDescription) -> Result<Self, FieldCrdtError> {
        field
            .kind
            .as_scalar_array()
            .and_then(Self::of)
            .ok_or_else(|| {
                FieldCrdtError::InvalidSetInput(format!(
                    "{} must be a non-null scalar array, got {}",
                    field.name,
                    field.kind.graphql_type_name()
                ))
            })
    }

    fn of_value(value: &NormalValue) -> Option<Self> {
        Some(match value {
            NormalValue::BoolArray(_) => Self::Bool,
            NormalValue::IntArray(_) => Self::Int,
            NormalValue::Float64Array(_) => Self::Float64,
            NormalValue::Float32Array(_) => Self::Float32,
            NormalValue::StringArray(_) => Self::String,
            NormalValue::TimeArray(_) => Self::Time,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum SetElement {
    Bool(bool),
    Int(i64),
    Float64(f64),
    Float32(f32),
    String(String),
    /// An instant's UTC seconds and nanoseconds. Kept as numbers, not RFC 3339
    /// text: an instant before year 1 formats with a signed year, which the
    /// RFC 3339 parser refuses, so text would make such a state unreadable.
    Time {
        seconds: i64,
        nanoseconds: u32,
    },
}

impl SetElement {
    fn kind(&self) -> SetKind {
        match self {
            SetElement::Bool(_) => SetKind::Bool,
            SetElement::Int(_) => SetKind::Int,
            SetElement::Float64(_) => SetKind::Float64,
            SetElement::Float32(_) => SetKind::Float32,
            SetElement::String(_) => SetKind::String,
            SetElement::Time { .. } => SetKind::Time,
        }
    }

    fn key(&self) -> Result<Vec<u8>, FieldCrdtError> {
        let mut bytes = Vec::new();
        ciborium::into_writer(self, &mut bytes)
            .map_err(|error| FieldCrdtError::Encode(error.to_string()))?;
        Ok(bytes)
    }

    /// The element as a `NormalValue` an array of `kind` holds.
    fn into_value(self) -> Option<NormalValue> {
        Some(match self {
            SetElement::Bool(value) => NormalValue::Bool(value),
            SetElement::Int(value) => NormalValue::Int(value),
            SetElement::Float64(value) => NormalValue::Float64(value),
            SetElement::Float32(value) => NormalValue::Float32(value),
            SetElement::String(value) => NormalValue::String(value),
            SetElement::Time {
                seconds,
                nanoseconds,
            } => NormalValue::Time(document::rfc3339::from_instant_seconds(
                seconds,
                nanoseconds,
            )?),
        })
    }
}

/// The operation that currently wins for one element. Every element a write
/// names shares the write's ID.
#[derive(Debug, Clone, PartialEq)]
struct SetWinner {
    priority: u64,
    id: Arc<[u8]>,
    present: bool,
    element: SetElement,
}

#[derive(Debug, Clone, PartialEq)]
struct SetState {
    kind: Option<SetKind>,
    winners: Vec<SetWinner>,
}

/// A [`SetState`] as stored: each operation ID once, in the order the
/// winners first name it, and every winner by its ID's position. An ID is a
/// 32-byte digest of its operation, so many winners share one table entry
/// rather than each storing the operation's payload.
#[derive(Serialize, Deserialize)]
struct StoredState {
    kind: Option<SetKind>,
    ops: Vec<Vec<u8>>,
    winners: Vec<StoredWinner>,
}

#[derive(Serialize, Deserialize)]
struct StoredWinner {
    priority: u64,
    op: u32,
    present: bool,
    element: SetElement,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SetOp {
    kind: SetKind,
    add: Vec<SetElement>,
    remove: Vec<SetElement>,
    nonce: i64,
}

impl SetState {
    fn new(kind: Option<SetKind>) -> Self {
        Self {
            kind,
            winners: Vec::new(),
        }
    }

    fn by_element(&self) -> Result<BTreeMap<Vec<u8>, SetWinner>, FieldCrdtError> {
        let mut winners = BTreeMap::new();
        for winner in &self.winners {
            winners.insert(winner.element.key()?, winner.clone());
        }
        Ok(winners)
    }

    fn from_winners(
        kind: Option<SetKind>,
        winners: BTreeMap<Vec<u8>, SetWinner>,
    ) -> Result<Self, FieldCrdtError> {
        Ok(Self {
            kind,
            winners: winners.into_values().collect(),
        })
    }

    fn encode(&self) -> Result<Vec<u8>, FieldCrdtError> {
        let too_many = || FieldCrdtError::Encode("a set state names too many operations".into());
        let mut ops: Vec<Vec<u8>> = Vec::new();
        // Winners of one write share an allocation; the same ID from two
        // states does not, and is matched by its bytes once per allocation.
        let mut by_allocation: RapidHashMap<*const u8, u32> = RapidHashMap::default();
        let mut by_bytes: BTreeMap<&[u8], u32> = BTreeMap::new();
        let mut winners = Vec::with_capacity(self.winners.len());
        for winner in &self.winners {
            let op = match by_allocation.get(&winner.id.as_ptr()) {
                Some(op) => *op,
                None => {
                    let op = match by_bytes.get(&winner.id[..]) {
                        Some(op) => *op,
                        None => {
                            let op = u32::try_from(ops.len()).map_err(|_| too_many())?;
                            ops.push(winner.id.to_vec());
                            by_bytes.insert(&winner.id, op);
                            op
                        }
                    };
                    by_allocation.insert(winner.id.as_ptr(), op);
                    op
                }
            };
            winners.push(StoredWinner {
                priority: winner.priority,
                op,
                present: winner.present,
                element: winner.element.clone(),
            });
        }
        let stored = StoredState {
            kind: self.kind,
            ops,
            winners,
        };
        let mut bytes = Vec::new();
        ciborium::into_writer(&stored, &mut bytes)
            .map_err(|error| FieldCrdtError::Encode(error.to_string()))?;
        Ok(bytes)
    }

    fn decode(field: &FieldDescription, bytes: &[u8]) -> Result<Self, FieldCrdtError> {
        let malformed = |message: String| FieldCrdtError::Decode {
            field: field.name.clone(),
            message,
        };
        let stored: StoredState =
            ciborium::from_reader(bytes).map_err(|error| malformed(error.to_string()))?;
        let StoredState { kind, ops, winners } = stored;
        let ops: Vec<Arc<[u8]>> = ops.into_iter().map(Arc::from).collect();
        let winners: Vec<SetWinner> = winners
            .into_iter()
            .map(|winner| {
                let id = ops.get(winner.op as usize).ok_or_else(|| {
                    malformed("a set winner names an operation its state does not hold".into())
                })?;
                Ok(SetWinner {
                    priority: winner.priority,
                    id: id.clone(),
                    present: winner.present,
                    element: winner.element,
                })
            })
            .collect::<Result<_, FieldCrdtError>>()?;
        if kind.is_none() && !winners.is_empty() {
            return Err(malformed(
                "a set state with winners does not name their element kind".into(),
            ));
        }
        if kind.is_some_and(|kind| winners.iter().any(|winner| winner.element.kind() != kind)) {
            return Err(malformed(
                "a set winner has the wrong element kind for its state".into(),
            ));
        }
        Ok(Self { kind, winners })
    }

    fn elements(&self) -> Result<Vec<SetElement>, FieldCrdtError> {
        let mut elements = self
            .winners
            .iter()
            .filter(|winner| winner.present)
            .map(|winner| Ok((winner.element.key()?, winner.element.clone())))
            .collect::<Result<Vec<_>, FieldCrdtError>>()?;
        elements
            .sort_by(|left, right| by_value(&left.1, &right.1).then_with(|| left.0.cmp(&right.0)));
        Ok(elements.into_iter().map(|(_, element)| element).collect())
    }
}

/// The order a set reads in: numbers by value, strings by their text, times
/// by the instant. The encoded key only breaks a tie between two keys of one
/// value, such as `0.0` and `-0.0`.
fn by_value(left: &SetElement, right: &SetElement) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (left, right) {
        (SetElement::Bool(left), SetElement::Bool(right)) => left.cmp(right),
        (SetElement::Int(left), SetElement::Int(right)) => left.cmp(right),
        (SetElement::Float64(left), SetElement::Float64(right)) => left.total_cmp(right),
        (SetElement::Float32(left), SetElement::Float32(right)) => left.total_cmp(right),
        (SetElement::String(left), SetElement::String(right)) => left.cmp(right),
        (
            SetElement::Time {
                seconds: left,
                nanoseconds: left_nanos,
            },
            SetElement::Time {
                seconds: right,
                nanoseconds: right_nanos,
            },
        ) => (left, left_nanos).cmp(&(right, right_nanos)),
        _ => Ordering::Equal,
    }
}

/// Whether `incoming` takes an element from `current`: the higher priority
/// first, then an add over a remove, then the operation ID. The kind ranks
/// above the ID on purpose: an ID is a digest, so its order over two payloads
/// is arbitrary, and a race between an add and a remove of one element at one
/// priority must settle on the add rather than on a coin flip.
fn wins(incoming: &SetWinner, current: &SetWinner) -> bool {
    (incoming.priority, incoming.present, &incoming.id[..])
        > (current.priority, current.present, &current.id[..])
}

fn set_kind(field: &FieldDescription) -> Result<SetKind, FieldCrdtError> {
    SetKind::of_field(field)
}

fn encode_op(op: &SetOp) -> Result<Vec<u8>, FieldCrdtError> {
    let mut bytes = Vec::new();
    ciborium::into_writer(op, &mut bytes)
        .map_err(|error| FieldCrdtError::Encode(error.to_string()))?;
    Ok(bytes)
}

fn decode_op(field: &FieldDescription, bytes: &[u8]) -> Result<SetOp, FieldCrdtError> {
    ciborium::from_reader(bytes).map_err(|error| FieldCrdtError::Decode {
        field: field.name.clone(),
        message: error.to_string(),
    })
}

fn normal_from_elements(
    kind: SetKind,
    elements: &[SetElement],
) -> Result<NormalValue, FieldCrdtError> {
    let mut elements = elements
        .iter()
        .cloned()
        .map(|element| Ok((element.key()?, element)))
        .collect::<Result<Vec<_>, FieldCrdtError>>()?;
    elements.sort_by(|left, right| by_value(&left.1, &right.1).then_with(|| left.0.cmp(&right.0)));
    let elements = elements
        .into_iter()
        .map(|(_, element)| element)
        .collect::<Vec<_>>();
    let mismatch =
        || FieldCrdtError::InvalidSetInput("set state holds an element of the wrong type".into());
    Ok(match kind {
        SetKind::Bool => NormalValue::BoolArray(
            elements
                .iter()
                .map(|element| match element {
                    SetElement::Bool(value) => Ok(*value),
                    _ => Err(mismatch()),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        SetKind::Int => NormalValue::IntArray(
            elements
                .iter()
                .map(|element| match element {
                    SetElement::Int(value) => Ok(*value),
                    _ => Err(mismatch()),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        SetKind::Float64 => NormalValue::Float64Array(
            elements
                .iter()
                .map(|element| match element {
                    SetElement::Float64(value) => Ok(*value),
                    _ => Err(mismatch()),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        SetKind::Float32 => NormalValue::Float32Array(
            elements
                .iter()
                .map(|element| match element {
                    SetElement::Float32(value) => Ok(*value),
                    _ => Err(mismatch()),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        SetKind::String => NormalValue::StringArray(
            elements
                .iter()
                .map(|element| match element {
                    SetElement::String(value) => Ok(value.clone()),
                    _ => Err(mismatch()),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        SetKind::Time => NormalValue::TimeArray(
            elements
                .iter()
                .map(|element| match element {
                    SetElement::Time { .. } => match element.clone().into_value() {
                        Some(NormalValue::Time(value)) => Ok(value),
                        _ => Err(mismatch()),
                    },
                    _ => Err(mismatch()),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
    })
}

fn elements_from_value(
    field: &FieldDescription,
    value: &NormalValue,
) -> Result<Vec<SetElement>, FieldCrdtError> {
    if value.is_nil() {
        return Ok(Vec::new());
    }
    if matches!(value, NormalValue::JsonArray(values) if values.is_empty()) {
        return Ok(Vec::new());
    }
    let kind = set_kind(field)?;
    if SetKind::of_value(value) != Some(kind) {
        return Err(FieldCrdtError::InvalidSetInput(format!(
            "{} takes a list of {} values",
            field.name,
            field.kind.graphql_type_name()
        )));
    }
    let values: Vec<SetElement> = match value {
        NormalValue::BoolArray(values) => values.iter().copied().map(SetElement::Bool).collect(),
        NormalValue::IntArray(values) => values.iter().copied().map(SetElement::Int).collect(),
        NormalValue::Float64Array(values) => {
            values.iter().copied().map(SetElement::Float64).collect()
        }
        NormalValue::Float32Array(values) => {
            values.iter().copied().map(SetElement::Float32).collect()
        }
        NormalValue::StringArray(values) => {
            values.iter().cloned().map(SetElement::String).collect()
        }
        // An element is the instant, so one written with two offsets is one
        // element: it is keyed and kept in UTC.
        NormalValue::TimeArray(values) => values
            .iter()
            .map(|time| {
                let (seconds, nanoseconds) = document::rfc3339::instant_seconds(time);
                SetElement::Time {
                    seconds,
                    nanoseconds,
                }
            })
            .collect::<Vec<_>>(),
        _ => {
            return Err(FieldCrdtError::InvalidSetInput(format!(
                "{} takes a list of {} values",
                field.name,
                field.kind.graphql_type_name()
            )))
        }
    };
    let mut by_key = BTreeMap::new();
    for element in values {
        let element = canonical_element(field, kind, element)?;
        by_key.insert(element.key()?, element);
    }
    let elements = by_key.into_values().collect::<Vec<_>>();
    Ok(elements)
}

/// Check an element has `kind` and fits `field`, and return its canonical
/// form: `-0.0` and `0.0` are one element, a float is finite, and a time names
/// a representable, non-leap second. The local write path and a peer's
/// operation both run this.
fn canonical_element(
    field: &FieldDescription,
    kind: SetKind,
    element: SetElement,
) -> Result<SetElement, FieldCrdtError> {
    if element.kind() != kind {
        return Err(FieldCrdtError::InvalidSetInput(format!(
            "{} set elements have the wrong type",
            field.name
        )));
    }
    let non_finite = || {
        FieldCrdtError::InvalidSetInput(format!("{} cannot hold a non-finite number", field.name))
    };
    match element {
        SetElement::Float64(value) if !value.is_finite() => Err(non_finite()),
        SetElement::Float32(value) if !value.is_finite() => Err(non_finite()),
        // `-0.0` and `0.0` are one value, so one element: the key keeps the
        // sign, which would otherwise store both.
        SetElement::Float64(value) => {
            Ok(SetElement::Float64(if value == 0.0 { 0.0 } else { value }))
        }
        SetElement::Float32(value) => {
            Ok(SetElement::Float32(if value == 0.0 { 0.0 } else { value }))
        }
        SetElement::Time {
            seconds,
            nanoseconds,
        } => {
            let instant = document::rfc3339::from_instant_seconds(seconds, nanoseconds)
                .ok_or_else(|| {
                    FieldCrdtError::InvalidSetInput(format!(
                        "{} cannot hold an unrepresentable time",
                        field.name
                    ))
                })?;
            if document::rfc3339::is_leap_second(&instant) {
                return Err(FieldCrdtError::InvalidSetInput(format!(
                    "{} cannot hold a leap second",
                    field.name
                )));
            }
            let (seconds, nanoseconds) = document::rfc3339::instant_seconds(&instant);
            Ok(SetElement::Time {
                seconds,
                nanoseconds,
            })
        }
        other => Ok(other),
    }
}

fn current_elements(
    field: &FieldDescription,
    state: Option<Part<'_>>,
) -> Result<(SetKind, Vec<SetElement>), FieldCrdtError> {
    let kind = set_kind(field)?;
    let Some(state) = state.filter(|state| !state.value.is_empty()) else {
        return Ok((kind, Vec::new()));
    };
    let decoded = SetState::decode(field, state.value)?;
    if decoded.kind.is_some_and(|state_kind| state_kind != kind) {
        return Err(FieldCrdtError::InvalidSetInput(format!(
            "{} set element type changed",
            field.name
        )));
    }
    Ok((kind, decoded.elements()?))
}

fn operand_from_op(
    field: &FieldDescription,
    state: Option<Part<'_>>,
    op: &SetOp,
    id: &[u8],
    priority: u64,
) -> Result<StoredField, FieldCrdtError> {
    if op.kind != set_kind(field)? {
        return Err(FieldCrdtError::InvalidSetInput(format!(
            "{} set elements have the wrong type",
            field.name
        )));
    }
    let mut winners = match state.filter(|state| !state.value.is_empty()) {
        Some(state) => {
            let state = SetState::decode(field, state.value)?;
            if state.kind.is_some_and(|kind| kind != op.kind) {
                return Err(FieldCrdtError::InvalidSetInput(format!(
                    "{} set element type changed",
                    field.name
                )));
            }
            state.by_element()?
        }
        None => BTreeMap::new(),
    };
    // The header can name the field's kind while its elements have another, so
    // each element is checked and canonicalized before it is landed.
    let add = op
        .add
        .iter()
        .map(|element| canonical_element(field, op.kind, element.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let remove = op
        .remove
        .iter()
        .map(|element| canonical_element(field, op.kind, element.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let id: Arc<[u8]> = Arc::from(id);
    for (present, elements) in [(true, &add), (false, &remove)] {
        for element in elements {
            let key = element.key()?;
            let incoming = SetWinner {
                priority,
                id: id.clone(),
                present,
                element: element.clone(),
            };
            match winners.get(&key) {
                Some(current) if !wins(&incoming, current) => {}
                _ => {
                    winners.insert(key, incoming);
                }
            }
        }
    }
    let state = SetState::from_winners(Some(op.kind), winners)?;
    Ok(StoredField {
        name: field.name.clone(),
        kind: ValueKind::Set,
        priority,
        value: state.encode()?,
    })
}

impl SetField {
    fn operation(
        &self,
        field: &FieldDescription,
        current: Option<Part<'_>>,
        op: &FieldOp,
        nonce: i64,
    ) -> Result<SetOp, FieldCrdtError> {
        let (kind, current) = current_elements(field, current)?;
        let mut add = Vec::new();
        let mut remove = Vec::new();
        match op {
            // A replacement stamps every element it names, present ones too,
            // so it wins against an older concurrent remove of one of them.
            FieldOp::Set(value) => {
                let next = elements_from_value(field, value)?;
                let current_keys: BTreeMap<_, _> = current
                    .iter()
                    .map(|element| Ok((element.key()?, element.clone())))
                    .collect::<Result<_, FieldCrdtError>>()?;
                let next_keys: BTreeMap<_, _> = next
                    .iter()
                    .map(|element| Ok((element.key()?, element.clone())))
                    .collect::<Result<_, FieldCrdtError>>()?;
                add.extend(next_keys.values().cloned());
                remove.extend(
                    current_keys
                        .iter()
                        .filter(|(key, _)| !next_keys.contains_key(*key))
                        .map(|(_, element)| element.clone()),
                );
            }
            FieldOp::Add(value) => add = elements_from_value(field, value)?,
            FieldOp::Remove(value) => remove = elements_from_value(field, value)?,
            op => {
                return Err(FieldCrdtError::UnsupportedOp {
                    crdt: CType::Set,
                    op: op.name(),
                })
            }
        }
        Ok(SetOp {
            kind,
            add,
            remove,
            nonce,
        })
    }
}

impl FieldCrdt for SetField {
    fn ctype(&self) -> CType {
        CType::Set
    }

    fn replicates_ops(&self) -> bool {
        true
    }

    /// A list replaces the set; `null` is the empty set, so a create with
    /// `null` holds no element and an update with `null` removes every one.
    fn op(&self, input: NormalValue, _creating: bool) -> Result<FieldOp, FieldCrdtError> {
        if !input.is_array() && !input.is_nil() {
            return Err(FieldCrdtError::InvalidSetInput(
                "a set field takes a list of its element type, or null".into(),
            ));
        }
        Ok(FieldOp::Set(input))
    }

    fn named_op(&self, op: FieldOp) -> Result<FieldOp, FieldCrdtError> {
        match op {
            FieldOp::Set(value) => self.op(value, false),
            op @ (FieldOp::Add(_) | FieldOp::Remove(_)) => Ok(op),
            op => Err(FieldCrdtError::UnsupportedOp {
                crdt: CType::Set,
                op: op.name(),
            }),
        }
    }

    fn apply(
        &self,
        field: &FieldDescription,
        current: Option<&NormalValue>,
        op: &FieldOp,
    ) -> Result<NormalValue, FieldCrdtError> {
        let kind = set_kind(field)?;
        let mut values: BTreeMap<Vec<u8>, SetElement> = current
            .filter(|value| !value.is_nil())
            .map(|value| elements_from_value(field, value))
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .map(|element| Ok((element.key()?, element)))
            .collect::<Result<_, FieldCrdtError>>()?;
        match op {
            FieldOp::Set(value) => {
                values = elements_from_value(field, value)?
                    .into_iter()
                    .map(|element| Ok((element.key()?, element)))
                    .collect::<Result<_, FieldCrdtError>>()?;
            }
            FieldOp::Add(value) => {
                for element in elements_from_value(field, value)? {
                    values.insert(element.key()?, element);
                }
            }
            FieldOp::Remove(value) => {
                for element in elements_from_value(field, value)? {
                    values.remove(&element.key()?);
                }
            }
            op => {
                return Err(FieldCrdtError::UnsupportedOp {
                    crdt: CType::Set,
                    op: op.name(),
                })
            }
        }
        normal_from_elements(kind, &values.into_values().collect::<Vec<_>>())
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
        value: &NormalValue,
        op: Option<&FieldOp>,
    ) -> Result<Option<Vec<u8>>, FieldCrdtError> {
        match op {
            Some(FieldOp::Operand { data, .. }) => Ok(Some(data.clone())),
            _ if value.is_nil() => Ok(None),
            Some(op) => {
                let field = FieldDescription::new("", "", value_kind_for_set(value)?, CType::Set);
                let operation = self.operation(&field, None, op, 0)?;
                encode_op(&operation).map(Some)
            }
            None => {
                let field = FieldDescription::new("", "", value_kind_for_set(value)?, CType::Set);
                let operation = SetOp {
                    kind: set_kind(&field)?,
                    add: elements_from_value(&field, value)?,
                    remove: Vec::new(),
                    nonce: 0,
                };
                encode_op(&operation).map(Some)
            }
        }
    }

    fn encode(&self, data: &NormalValue) -> Result<Vec<u8>, FieldCrdtError> {
        let mut bytes = Vec::new();
        ciborium::into_writer(data, &mut bytes)
            .map_err(|error| FieldCrdtError::Encode(error.to_string()))?;
        Ok(bytes)
    }

    fn decode(&self, field: &FieldDescription, data: &[u8]) -> Result<NormalValue, FieldCrdtError> {
        if let Ok(op) = decode_op(field, data) {
            if op.kind != set_kind(field)? {
                return Err(FieldCrdtError::InvalidSetInput(format!(
                    "{} set elements have the wrong type",
                    field.name
                )));
            }
            let elements = op
                .add
                .into_iter()
                .map(|element| Ok((element.key()?, element)))
                .collect::<Result<BTreeMap<_, _>, FieldCrdtError>>()?;
            return normal_from_elements(op.kind, &elements.into_values().collect::<Vec<_>>());
        }
        let value: ciborium::Value =
            ciborium::from_reader(data).map_err(|error| FieldCrdtError::Decode {
                field: field.name.clone(),
                message: error.to_string(),
            })?;
        let value = cbor_to_normal_value(value).map_err(|error| FieldCrdtError::Decode {
            field: field.name.clone(),
            message: error.to_string(),
        })?;
        let value = document::encoding::retype_float32(value, &field.kind);
        if matches!(&value, NormalValue::JsonArray(values) if values.is_empty()) {
            return normal_from_elements(set_kind(field)?, &[]);
        }
        Ok(match (field.kind.as_scalar_array(), value) {
            (Some(ScalarArrayKind::DateTimeArray), NormalValue::StringArray(values)) => {
                NormalValue::TimeArray(
                    values
                        .into_iter()
                        .map(|value| {
                            document::rfc3339::parse_rfc3339_or_signed_year_utc(&value).ok_or_else(
                                || FieldCrdtError::Decode {
                                    field: field.name.clone(),
                                    message: format!("invalid DateTime set element {value}"),
                                },
                            )
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                )
            }
            (_, value) => value,
        })
    }

    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        CrdtDelta::Set(SetDeltaPayload {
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
    ) -> Result<StoredField, FieldCrdtError> {
        let operation = SetOp {
            kind: set_kind(field)?,
            add: elements_from_value(field, value)?,
            remove: Vec::new(),
            nonce: 0,
        };
        let data = encode_op(&operation)?;
        let id = self.op_id(priority, &[], &data);
        operand_from_op(field, None, &operation, &id, priority)
    }

    fn block_state(
        &self,
        field: &FieldDescription,
        priority: u64,
        data: &[u8],
    ) -> Result<StoredField, FieldCrdtError> {
        if let Ok(op) = decode_op(field, data) {
            let id = self.op_id(priority, &[], data);
            return operand_from_op(field, None, &op, &id, priority);
        }
        self.state(field, priority, &self.decode(field, data)?)
    }

    fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
        if state.kind != ValueKind::Set {
            return None;
        }
        if state.value.is_empty() {
            return Some(NormalValue::Null);
        }
        let decoded = SetState::decode(
            &FieldDescription::new(
                "",
                state.name,
                schema::FieldKind::string_array(),
                CType::Set,
            ),
            state.value,
        )
        .ok()?;
        let kind = decoded.kind?;
        normal_from_elements(kind, &decoded.elements().ok()?).ok()
    }

    fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
        if state.kind != ValueKind::Set || incoming.kind != ValueKind::Set {
            return None;
        }
        let field = FieldDescription::new(
            "",
            &state.name,
            schema::FieldKind::string_array(),
            CType::Set,
        );
        let mut current = if state.value.is_empty() {
            SetState::new(None)
        } else {
            SetFieldState::decode(&field, &state.value).ok()?
        };
        let incoming_priority = incoming.priority;
        let incoming_starting = incoming.value.is_empty();
        let incoming = if incoming.value.is_empty() {
            SetState::new(None)
        } else {
            SetFieldState::decode(&field, &incoming.value).ok()?
        };
        // Both starting states stay the starting state: neither names an
        // operation, so there is nothing to encode.
        if state.value.is_empty() && incoming_starting {
            return match incoming_priority.cmp(&state.priority) {
                std::cmp::Ordering::Greater => {
                    state.priority = incoming_priority;
                    Some(MergeResult::Applied)
                }
                std::cmp::Ordering::Equal => Some(MergeResult::RejectedTieBreak),
                std::cmp::Ordering::Less => Some(MergeResult::RejectedLowerPriority {
                    current: state.priority,
                    incoming: incoming_priority,
                }),
            };
        }
        let incoming_kind = incoming.kind;
        if current.kind.is_some() && incoming_kind.is_some() && current.kind != incoming_kind {
            return None;
        }
        let mut winners = current.by_element().ok()?;
        for winner in incoming.winners {
            let key = winner.element.key().ok()?;
            match winners.get(&key) {
                Some(old) if !wins(&winner, old) => {}
                _ => {
                    winners.insert(key, winner);
                }
            }
        }
        current.kind = current.kind.or(incoming_kind);
        current.winners = winners.into_values().collect();
        let encoded = current.encode().ok()?;
        let priority = state.priority.max(incoming_priority);
        if state.value == encoded {
            return match incoming_priority.cmp(&state.priority) {
                std::cmp::Ordering::Greater => {
                    state.priority = priority;
                    Some(MergeResult::Applied)
                }
                std::cmp::Ordering::Equal => Some(MergeResult::RejectedTieBreak),
                std::cmp::Ordering::Less => Some(MergeResult::RejectedLowerPriority {
                    current: state.priority,
                    incoming: incoming_priority,
                }),
            };
        }
        state.value = encoded;
        state.priority = priority;
        Some(MergeResult::Applied)
    }

    fn folds_exactly(&self, _state: Part<'_>) -> bool {
        true
    }

    fn tagged(&self) -> Option<&dyn TaggedCrdt> {
        Some(self)
    }
}

impl TaggedCrdt for SetField {
    /// The block's priority, its parents in byte order and its data, digested.
    /// A writer lists the parents in the order its head store holds them and a
    /// receiver in the block's, so they are sorted here: both take one ID. The
    /// digest keeps the ID a fixed 32 bytes, so the state that records one per
    /// operation does not keep the payload of every write whose tombstone is
    /// still a winner.
    fn op_id(&self, priority: u64, parents: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
        defra_core::json_crdt::tagged_block_id(SET_BLOCK_DOMAIN, priority, parents, data)
    }

    /// One tag per operation, however many elements it still wins. The empty
    /// bytes are the starting state, which names no operation.
    fn tags(&self, field: &FieldDescription, state: Part<'_>) -> Result<Vec<Tag>, FieldCrdtError> {
        if state.value.is_empty() {
            return Ok(Vec::new());
        }
        let state = SetFieldState::decode(field, state.value)?;
        let mut seen = RapidHashSet::default();
        Ok(state
            .winners
            .into_iter()
            .filter(|winner| seen.insert(winner.id.as_ptr()))
            .map(|winner| Tag {
                priority: winner.priority,
                id: winner.id.to_vec(),
            })
            .collect())
    }

    fn write_data(
        &self,
        field: &FieldDescription,
        state: Option<Part<'_>>,
        op: &FieldOp,
        nonce: i64,
    ) -> Result<Vec<u8>, FieldCrdtError> {
        encode_op(&self.operation(field, state, op, nonce)?)
    }

    /// A set's operand is last-write-wins per element, a remove being a
    /// tombstone, so it never consults the causal past: a receiver needs no
    /// ancestry walk for it.
    fn effect(
        &self,
        field: &FieldDescription,
        state: Option<Part<'_>>,
        data: &[u8],
        id: &[u8],
        priority: u64,
        _in_past: &InPast<'_>,
    ) -> Result<StoredField, FieldCrdtError> {
        let op = decode_op(field, data)?;
        operand_from_op(field, state, &op, id, priority)
    }

    fn needs_past(&self) -> bool {
        false
    }

    fn settle(&self, state: &mut StoredField) -> Option<()> {
        if state.value.is_empty() {
            return Some(());
        }
        let field = FieldDescription::new(
            "",
            &state.name,
            schema::FieldKind::string_array(),
            CType::Set,
        );
        let mut decoded = SetFieldState::decode(&field, &state.value).ok()?;
        decoded
            .winners
            .sort_by_cached_key(|winner| winner.element.key().ok());
        state.value = decoded.encode().ok()?;
        Some(())
    }
}

type SetFieldState = SetState;

fn value_kind_for_set(value: &NormalValue) -> Result<schema::FieldKind, FieldCrdtError> {
    let kind = match value {
        NormalValue::BoolArray(_) => ScalarArrayKind::BoolArray,
        NormalValue::IntArray(_) => ScalarArrayKind::IntArray,
        NormalValue::Float64Array(_) => ScalarArrayKind::Float64Array,
        NormalValue::Float32Array(_) => ScalarArrayKind::Float32Array,
        NormalValue::StringArray(_) => ScalarArrayKind::StringArray,
        NormalValue::TimeArray(_) => ScalarArrayKind::DateTimeArray,
        NormalValue::Null => ScalarArrayKind::StringArray,
        _ => {
            return Err(FieldCrdtError::InvalidSetInput(
                "set values must be arrays".into(),
            ))
        }
    };
    Ok(schema::FieldKind::ScalarArray(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string_set() -> (FieldDescription, StoredField) {
        let field =
            FieldDescription::new("1", "value", schema::FieldKind::string_array(), CType::Set);
        let state = SetField
            .state(&field, 1, &NormalValue::StringArray(vec!["a".into()]))
            .unwrap();
        (field, state)
    }

    #[test]
    fn a_stored_winner_must_match_its_state_kind() {
        let (field, state) = string_set();
        let mut stored: StoredState = ciborium::from_reader(state.value.as_slice()).unwrap();
        stored.winners[0].element = SetElement::Int(1);
        let mut bytes = Vec::new();
        ciborium::into_writer(&stored, &mut bytes).unwrap();
        assert!(SetState::decode(&field, &bytes).is_err());
    }

    #[test]
    fn a_typed_state_with_no_winners_decodes() {
        let field =
            FieldDescription::new("1", "value", schema::FieldKind::string_array(), CType::Set);
        let state = SetField
            .state(&field, 1, &NormalValue::StringArray(Vec::new()))
            .unwrap();
        let decoded = SetState::decode(&field, &state.value).unwrap();
        assert_eq!(decoded.kind, Some(SetKind::String));
        assert!(decoded.winners.is_empty());
    }
}
