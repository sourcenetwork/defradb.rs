use crdt::field::testing::check_field_crdt;
use crdt::stored::StoredField;
use crdt::{Crdts, FieldCrdt, FieldCrdtError, MergeResult};
use defra_core::block::CrdtDelta;
use defra_core::block_delta::{
    CounterDeltaPayload, LwwDeltaPayload, SetDeltaPayload, TextDeltaPayload,
};
use document::{FieldOp, NormalValue};
use proptest::prelude::*;
use schema::{CType, FieldDescription, FieldKind};
use serde_json::json;

fn field(kind: FieldKind, ctype: CType) -> FieldDescription {
    FieldDescription::new("1", "value", kind, ctype)
}

fn crdt(ctype: CType) -> &'static dyn FieldCrdt {
    crdt::field::native(ctype).unwrap()
}

/// The wire bytes of `value`, exactly as a peer's block carries them: the
/// shared serializer, never the state writer.
fn wire(value: &NormalValue) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(value, &mut bytes).unwrap();
    bytes
}

fn lww_state(field: &FieldDescription, value: &NormalValue, priority: u64) -> StoredField {
    crdt(CType::LwwRegister)
        .state(field, priority, value)
        .unwrap()
}

#[test]
fn lww_register_meets_the_contract() {
    check_field_crdt(
        crdt(CType::LwwRegister),
        &field(FieldKind::string(), CType::LwwRegister),
        &[NormalValue::String("a".into()), NormalValue::Null],
        &[
            NormalValue::String("b".into()),
            NormalValue::String("a".into()),
            NormalValue::Null,
        ],
    );
}

#[test]
fn counters_meet_the_contract() {
    for ctype in [CType::PCounter, CType::PnCounter] {
        check_field_crdt(
            crdt(ctype),
            &field(FieldKind::int(), ctype),
            &[NormalValue::Int(0), NormalValue::Int(41)],
            &[NormalValue::Int(1), NormalValue::Int(i64::MAX)],
        );
        for (kind, stored, input) in [
            (
                FieldKind::float64(),
                NormalValue::Float64(0.5),
                NormalValue::Float64(2.25),
            ),
            (
                FieldKind::float32(),
                NormalValue::Float32(0.5),
                NormalValue::Float32(2.25),
            ),
        ] {
            check_field_crdt(crdt(ctype), &field(kind, ctype), &[stored], &[input]);
        }
    }
    check_field_crdt(
        crdt(CType::PnCounter),
        &field(FieldKind::int(), CType::PnCounter),
        &[NormalValue::Int(i64::MIN)],
        &[NormalValue::Int(-1), NormalValue::Int(7)],
    );
}

fn strings(values: &[&str]) -> Vec<NormalValue> {
    values
        .iter()
        .map(|value| NormalValue::String((*value).into()))
        .collect()
}

#[test]
fn text_meets_the_contract() {
    check_field_crdt(
        crdt(CType::Text),
        &field(FieldKind::string(), CType::Text),
        &[NormalValue::String("hello".into()), NormalValue::Null],
        &strings(&["hello world", "", "héllo", "help"]),
    );
}

#[test]
fn sets_meet_the_contract() {
    let strings = |values: &[&str]| {
        NormalValue::StringArray(values.iter().map(|value| (*value).into()).collect())
    };
    check_field_crdt(
        crdt(CType::Set),
        &field(FieldKind::string_array(), CType::Set),
        &[strings(&["a", "b"]), strings(&["b"]), strings(&[])],
        &[
            strings(&["b", "aa"]),
            strings(&["c"]),
            strings(&["a", "b", "c"]),
        ],
    );
}

#[test]
fn set_state_covers_every_non_null_scalar_array_kind() {
    let time = document::rfc3339::parse_rfc3339("2026-01-02T03:04:05Z").unwrap();
    let cases = [
        (FieldKind::bool_array(), NormalValue::BoolArray(vec![true])),
        (FieldKind::int_array(), NormalValue::IntArray(vec![7])),
        (
            FieldKind::float64_array(),
            NormalValue::Float64Array(vec![1.5]),
        ),
        (
            FieldKind::float32_array(),
            NormalValue::Float32Array(vec![1.5]),
        ),
        (
            FieldKind::string_array(),
            NormalValue::StringArray(vec!["value".into()]),
        ),
        (
            FieldKind::datetime_array(),
            NormalValue::TimeArray(vec![time]),
        ),
    ];
    for (kind, value) in cases {
        let field = field(kind.clone(), CType::Set);
        let state = crdt(CType::Set).state(&field, 1, &value).unwrap();
        assert_eq!(
            crdt(CType::Set).materialize(state.part()),
            Some(value),
            "{kind:?}"
        );
    }
}

#[test]
fn an_empty_set_keeps_its_declared_kind_after_decoding() {
    let cases = [
        (FieldKind::bool_array(), NormalValue::BoolArray(Vec::new())),
        (FieldKind::int_array(), NormalValue::IntArray(Vec::new())),
        (
            FieldKind::float64_array(),
            NormalValue::Float64Array(Vec::new()),
        ),
        (
            FieldKind::float32_array(),
            NormalValue::Float32Array(Vec::new()),
        ),
        (
            FieldKind::string_array(),
            NormalValue::StringArray(Vec::new()),
        ),
        (
            FieldKind::datetime_array(),
            NormalValue::TimeArray(Vec::new()),
        ),
    ];
    let set = crdt(CType::Set);
    for (kind, expected) in cases {
        let field = field(kind, CType::Set);
        let data = set.encode(&NormalValue::JsonArray(Vec::new())).unwrap();
        assert_eq!(set.decode(&field, &data).unwrap(), expected);
    }
}

#[test]
fn a_set_refuses_an_element_array_of_another_kind() {
    let field = field(FieldKind::string_array(), CType::Set);
    let error = crdt(CType::Set)
        .state(&field, 1, &NormalValue::IntArray(vec![1]))
        .unwrap_err();
    assert!(error.to_string().contains("takes a list of"), "{error}");
}

#[test]
fn set_add_remove_and_readd_follow_their_own_operations() {
    let field = field(FieldKind::string_array(), CType::Set);
    let set = crdt(CType::Set);
    let tagged = set.tagged().unwrap();
    let array = |values: &[&str]| {
        NormalValue::StringArray(values.iter().map(|value| (*value).into()).collect())
    };
    let first = crdt::field::tagged::local_write(
        tagged,
        &field,
        None,
        &FieldOp::Set(array(&["a"])),
        1,
        &[],
        0,
    )
    .unwrap();
    let root = crdt::field::tagged::land(tagged, None, first.operand).unwrap();
    let add = crdt::field::tagged::local_write(
        tagged,
        &field,
        Some(&root),
        &FieldOp::Add(array(&["b"])),
        2,
        &[vec![0]],
        1,
    )
    .unwrap();
    let remove = crdt::field::tagged::local_write(
        tagged,
        &field,
        Some(&root),
        &FieldOp::Remove(array(&["a"])),
        2,
        &[vec![0]],
        2,
    )
    .unwrap();
    let add_then_remove = crdt::field::tagged::land(
        tagged,
        Some(&crdt::field::tagged::land(tagged, Some(&root), add.operand.clone()).unwrap()),
        remove.operand.clone(),
    )
    .unwrap();
    let remove_then_add = crdt::field::tagged::land(
        tagged,
        Some(&crdt::field::tagged::land(tagged, Some(&root), remove.operand.clone()).unwrap()),
        add.operand.clone(),
    )
    .unwrap();
    assert_eq!(
        set.materialize(add_then_remove.part()),
        set.materialize(remove_then_add.part())
    );
    assert_eq!(set.materialize(add_then_remove.part()), Some(array(&["b"])));

    let readd = crdt::field::tagged::local_write(
        tagged,
        &field,
        Some(&add_then_remove),
        &FieldOp::Add(array(&["a"])),
        3,
        &[vec![1], vec![2]],
        3,
    )
    .unwrap();
    assert_eq!(readd.value, array(&["a", "b"]));
}

/// A replacement stamps every element it names, including one already
/// present, so it wins against an older concurrent remove of that element.
#[test]
fn a_replacement_wins_against_an_older_remove_of_an_element_it_keeps() {
    use crdt::field::tagged::{land, local_write};
    let field = field(FieldKind::string_array(), CType::Set);
    let set = crdt(CType::Set);
    let tagged = set.tagged().unwrap();
    let array = |values: &[&str]| {
        NormalValue::StringArray(values.iter().map(|value| (*value).into()).collect())
    };
    let first = local_write(
        tagged,
        &field,
        None,
        &FieldOp::Set(array(&["a"])),
        1,
        &[],
        0,
    )
    .unwrap();
    let root = land(tagged, None, first.operand).unwrap();
    let remove = local_write(
        tagged,
        &field,
        Some(&root),
        &FieldOp::Remove(array(&["a"])),
        2,
        &[vec![0]],
        1,
    )
    .unwrap();
    let replace = local_write(
        tagged,
        &field,
        Some(&root),
        &FieldOp::Set(array(&["a", "b"])),
        3,
        &[vec![0]],
        2,
    )
    .unwrap();
    let remove_then_replace = land(
        tagged,
        Some(&land(tagged, Some(&root), remove.operand.clone()).unwrap()),
        replace.operand.clone(),
    )
    .unwrap();
    let replace_then_remove = land(
        tagged,
        Some(&land(tagged, Some(&root), replace.operand).unwrap()),
        remove.operand,
    )
    .unwrap();
    for state in [&remove_then_replace, &replace_then_remove] {
        assert_eq!(set.materialize(state.part()), Some(array(&["a", "b"])));
    }
}

/// A writer lists a block's parents in one order and a receiver in another:
/// both derive one operation ID, so an equal-priority race has one winner.
#[test]
fn a_set_operation_takes_one_id_whatever_the_order_of_its_parents() {
    let tagged = crdt(CType::Set).tagged().unwrap();
    let (low, high) = (vec![1, 0x71, 0x12], vec![1, 0x55]);
    let written = tagged.op_id(2, &[low.clone(), high.clone()], b"op");
    assert_eq!(
        written,
        tagged.op_id(2, &[high.clone(), low.clone()], b"op")
    );
    assert_ne!(written, tagged.op_id(2, &[low], b"op"));
    assert_ne!(written, tagged.op_id(3, &[], b"op"));
}

/// Every element a write names takes the write's ID, which carries the
/// write's data: the state holds that ID once, not once per element.
#[test]
fn a_set_write_of_many_elements_stores_a_state_linear_in_them() {
    const ELEMENTS: usize = 512;
    let field = field(FieldKind::string_array(), CType::Set);
    let set = crdt(CType::Set);
    let tagged = set.tagged().unwrap();
    let value =
        NormalValue::StringArray((0..ELEMENTS).map(|index| format!("e{index:04}")).collect());
    let data = tagged
        .write_data(&field, None, &FieldOp::Set(value.clone()), 0)
        .unwrap();
    let id = tagged.op_id(1, &[], &data);
    let state = tagged
        .effect(&field, None, &data, &id, 1, &|_| true)
        .unwrap();
    assert_eq!(set.materialize(state.part()), Some(value));
    assert!(
        state.value.len() < ELEMENTS * 128,
        "{} bytes for {ELEMENTS} elements",
        state.value.len()
    );
    assert_eq!(
        tagged.tags(&field, state.part()).unwrap().len(),
        1,
        "one write is one operation"
    );
}

/// A set's operand never consults the causal past, so it declares no need for
/// the merge caller's ancestry walk, and its operand lands the same whichever
/// past it is handed.
#[test]
#[mantra_macros::req_test("defra.set_crdt.merge")]
fn a_set_operand_never_reads_the_causal_past() {
    let field = field(FieldKind::string_array(), CType::Set);
    let set = crdt(CType::Set);
    let tagged = set.tagged().unwrap();
    assert!(!tagged.needs_past(), "a set needs no ancestry walk");
    assert!(
        crdt(CType::Json).tagged().unwrap().needs_past(),
        "a type that reads the past still asks for it"
    );
    let data = tagged
        .write_data(
            &field,
            None,
            &FieldOp::Set(NormalValue::StringArray(vec!["a".into(), "b".into()])),
            0,
        )
        .unwrap();
    let id = tagged.op_id(1, &[], &data);
    let nothing_in_past = tagged
        .effect(&field, None, &data, &id, 1, &|_| false)
        .unwrap();
    let everything_in_past = tagged
        .effect(&field, None, &data, &id, 1, &|_| true)
        .unwrap();
    assert_eq!(nothing_in_past, everything_in_past);
    assert_eq!(
        set.materialize(nothing_in_past.part()),
        Some(NormalValue::StringArray(vec!["a".into(), "b".into()]))
    );
}

/// An operation's ID is a fixed-size digest, so a tombstone does not store the
/// payload of the write that removed an element: the state stays proportional
/// to the distinct elements and operations, never to their payloads.
#[test]
fn a_set_tombstone_stores_a_fixed_size_id_whatever_the_payload() {
    let tagged = crdt(CType::Set).tagged().unwrap();
    let small = tagged.op_id(2, &[], b"op");
    let large = tagged.op_id(2, &[], &[0u8; 64 * 1024]);
    assert_eq!(small.len(), 32, "a digest is 32 bytes");
    assert_eq!(large.len(), small.len(), "the payload does not size the ID");
    assert_ne!(small, large);
    assert_ne!(
        tagged.op_id(2, &[], b"op"),
        crdt(CType::Json).tagged().unwrap().op_id(2, &[], b"op"),
        "another tagged type's ID of the same block differs"
    );
}

/// An add beats a concurrent remove of the same element at the same priority
/// whatever their digests order. The IDs here are picked so the remove's
/// digest is the higher one, which is the case the kind rank exists for: the
/// digest of a block over two payloads is arbitrary, so ordering on it alone
/// would let a coin flip decide a same-element race.
#[test]
fn an_add_beats_a_concurrent_remove_at_equal_priority_whatever_the_id_order() {
    let field = field(FieldKind::string_array(), CType::Set);
    let set = crdt(CType::Set);
    let tagged = set.tagged().unwrap();
    let value = NormalValue::StringArray(vec!["a".into()]);
    let add_data = tagged
        .write_data(&field, None, &FieldOp::Add(value.clone()), 0)
        .unwrap();
    let add = tagged.op_id(1, &[], &add_data);
    let (remove, remove_data) = (0..)
        .map(|nonce| {
            let data = tagged
                .write_data(&field, None, &FieldOp::Remove(value.clone()), nonce)
                .unwrap();
            let remove = tagged.op_id(1, &[], &data);
            (remove, data)
        })
        .find(|(remove, _)| *remove > add)
        .expect("some remove nonce digests above the add");
    let add_state = tagged
        .effect(&field, None, &add_data, &add, 1, &|_| true)
        .unwrap();
    let remove_state = tagged
        .effect(&field, None, &remove_data, &remove, 1, &|_| true)
        .unwrap();

    let mut add_then_remove = add_state.clone();
    set.merge(&mut add_then_remove, remove_state.clone())
        .unwrap();
    let mut remove_then_add = remove_state.clone();
    set.merge(&mut remove_then_add, add_state.clone()).unwrap();

    assert_eq!(
        set.materialize(add_then_remove.part()),
        Some(value.clone()),
        "the add wins, though its digest is the lower one"
    );
    assert_eq!(remove_then_add, add_then_remove, "the merge is commutative");
}
/// A create with null writes no set block, so the field is absent rather than
/// an empty set of an inferred element kind.
#[test]
fn a_set_created_as_null_writes_no_block() {
    assert_eq!(
        crdt(CType::Set)
            .block_data(
                &field(FieldKind::string_array(), CType::Set),
                &NormalValue::Null,
                None
            )
            .unwrap(),
        None
    );
}

/// The stored priority is part of the merge result: it must become the higher
/// operand's priority even when the incoming winners change nothing.
#[test]
fn a_set_merge_priority_is_commutative_when_no_winner_changes() {
    let field = field(FieldKind::string_array(), CType::Set);
    let set = crdt(CType::Set);
    let value = NormalValue::StringArray(vec!["a".into()]);
    let low = set.state(&field, 1, &value).unwrap();
    let mut high = low.clone();
    high.priority = 3;

    let mut low_then_high = low.clone();
    set.merge(&mut low_then_high, high.clone()).unwrap();
    let mut high_then_low = high;
    set.merge(&mut high_then_low, low).unwrap();

    assert_eq!(low_then_high, high_then_low);
    assert_eq!(low_then_high.priority, 3);
    assert_eq!(set.materialize(low_then_high.part()), Some(value));
}

#[test]
fn only_the_positive_counter_refuses_a_negative_value() {
    let negative = |ctype, creating| crdt(ctype).op(NormalValue::Int(-1), creating);
    assert!(negative(CType::PCounter, false).is_err());
    assert!(negative(CType::PnCounter, false).is_ok());
    assert!(negative(CType::PCounter, true).is_err());
    assert!(negative(CType::PnCounter, true).is_ok());
    let message = negative(CType::PCounter, true).unwrap_err().to_string();
    assert!(message.contains("value cannot be negative"), "{message}");
}

/// Go's `validateAndIncrement` adds with Go's `+`, which wraps on overflow.
#[test]
fn an_integer_counter_wraps_on_overflow() {
    let counter = crdt(CType::PnCounter);
    let field = field(FieldKind::int(), CType::PnCounter);
    let sum = counter
        .apply(
            &field,
            Some(&NormalValue::Int(i64::MAX)),
            &FieldOp::Increment(NormalValue::Int(1)),
        )
        .unwrap();
    assert_eq!(sum, NormalValue::Int(i64::MIN));
}

/// Go adds `Float32` increments as `float32`: the sum is rounded to `f32`
/// after every increment, never accumulated at `f64` precision.
#[test]
fn a_float32_counter_adds_at_f32_precision() {
    let counter = crdt(CType::PnCounter);
    let field = field(FieldKind::float32(), CType::PnCounter);
    let tenth = counter
        .decode(&field, &counter.encode(&NormalValue::Float32(0.1)).unwrap())
        .unwrap();
    let mut state = counter
        .state(&field, 1, &NormalValue::Float64(0.0))
        .unwrap();
    for _ in 0..3 {
        let increment = counter.state(&field, 1, &tenth).unwrap();
        counter.merge(&mut state, increment).unwrap();
    }
    let expected = 0.1f32 + 0.1f32 + 0.1f32;
    assert_eq!(
        counter.materialize(state.part()),
        Some(NormalValue::Float32(expected))
    );
}

#[test]
fn types_without_field_blocks_have_no_crdt() {
    assert!(crdt::field::native(CType::None).is_none());
    assert!(crdt::field::native(CType::Composite).is_none());
    assert!(crdt::field::native(CType::Unknown(9)).is_none());
}

#[test]
fn a_block_finds_the_crdt_that_wrote_it() {
    let lww = CrdtDelta::Lww(LwwDeltaPayload {
        field_name: "value".into(),
        priority: 1,
        collection_version_id: "v".into(),
        data: Vec::new(),
    });
    let counter = CrdtDelta::Counter(CounterDeltaPayload {
        field_name: "value".into(),
        priority: 1,
        nonce: 0,
        collection_version_id: "v".into(),
        data: Vec::new(),
    });
    let text = text();
    let set = CrdtDelta::Set(SetDeltaPayload {
        field_name: "value".into(),
        priority: 1,
        collection_version_id: "v".into(),
        data: Vec::new(),
    });
    let ctype = |delta, declared| delta_crdt(delta, declared).ok();
    assert_eq!(ctype(&lww, CType::LwwRegister), Some(CType::LwwRegister));
    assert_eq!(ctype(&lww, CType::None), Some(CType::LwwRegister));
    assert_eq!(ctype(&text, CType::Text), Some(CType::Text));
    assert_eq!(ctype(&text, CType::None), Some(CType::Text));
    assert_eq!(ctype(&set, CType::Set), Some(CType::Set));
    assert_eq!(ctype(&set, CType::None), Some(CType::Set));
    assert_eq!(ctype(&counter, CType::PnCounter), Some(CType::PnCounter));
    assert_eq!(ctype(&counter, CType::PCounter), Some(CType::PCounter));
    assert_eq!(ctype(&counter, CType::None), Some(CType::PCounter));
}

/// A block of another family than its field's declared type is refused both
/// ways, naming the field, the declared type and the block's.
#[test]
fn a_block_of_another_family_is_refused() {
    let lww = CrdtDelta::Lww(LwwDeltaPayload {
        field_name: "value".into(),
        priority: 1,
        collection_version_id: "v".into(),
        data: Vec::new(),
    });
    let counter = CrdtDelta::Counter(CounterDeltaPayload {
        field_name: "value".into(),
        priority: 1,
        nonce: 0,
        collection_version_id: "v".into(),
        data: Vec::new(),
    });
    let text = text();
    let set = CrdtDelta::Set(SetDeltaPayload {
        field_name: "value".into(),
        priority: 1,
        collection_version_id: "v".into(),
        data: Vec::new(),
    });
    let refusal = |delta, declared| match delta_crdt(delta, declared) {
        Err(error) => error.to_string(),
        Ok(ctype) => panic!("{declared} accepted a {} block", ctype),
    };
    assert_eq!(
        refusal(&counter, CType::LwwRegister),
        "field 'value' is declared LwwRegister, but its block is of type counter"
    );
    assert_eq!(
        refusal(&lww, CType::PnCounter),
        "field 'value' is declared PnCounter, but its block is of type LWW"
    );
    assert_eq!(
        refusal(&lww, CType::PCounter),
        "field 'value' is declared PCounter, but its block is of type LWW"
    );
    for declared in [CType::LwwRegister, CType::PCounter, CType::PnCounter] {
        assert_eq!(
            refusal(&text, declared),
            format!("field 'value' is declared {declared}, but its block is of type text")
        );
    }
    assert_eq!(
        refusal(&lww, CType::Text),
        "field 'value' is declared Text, but its block is of type LWW"
    );
    assert_eq!(
        refusal(&set, CType::LwwRegister),
        "field 'value' is declared LwwRegister, but its block is of type set"
    );
    assert_eq!(
        refusal(&counter, CType::Text),
        "field 'value' is declared Text, but its block is of type counter"
    );
}

fn text() -> CrdtDelta {
    CrdtDelta::Text(TextDeltaPayload {
        field_name: "value".into(),
        priority: 1,
        collection_version_id: "v".into(),
        data: Vec::new(),
    })
}

fn lww_value() -> impl Strategy<Value = NormalValue> {
    prop_oneof![
        Just(NormalValue::Null),
        "[a-c]{0,3}".prop_map(NormalValue::String),
        (-3i64..3).prop_map(NormalValue::Int),
    ]
}

proptest! {
    #[test]
    fn lww_merge_laws_hold(
        stored in proptest::collection::vec(lww_value(), 1..3),
        inputs in proptest::collection::vec(lww_value(), 1..3),
    ) {
        check_field_crdt(
            crdt(CType::LwwRegister),
            &field(FieldKind::string(), CType::LwwRegister),
            &stored,
            &inputs,
        );
    }

    #[test]
    fn text_merge_laws_hold(
        stored in proptest::collection::vec("[a-c]{0,3}", 1..3),
        inputs in proptest::collection::vec("[a-cé]{0,4}", 1..4),
    ) {
        let strings = |values: Vec<String>| values.into_iter().map(NormalValue::String).collect::<Vec<_>>();
        check_field_crdt(
            crdt(CType::Text),
            &field(FieldKind::string(), CType::Text),
            &strings(stored),
            &strings(inputs),
        );
    }

    #[test]
    fn integer_counter_merge_laws_hold(
        stored in proptest::collection::vec(any::<i64>(), 1..3),
        inputs in proptest::collection::vec(any::<i64>(), 1..3),
    ) {
        let ints = |values: Vec<i64>| values.into_iter().map(NormalValue::Int).collect::<Vec<_>>();
        check_field_crdt(
            crdt(CType::PnCounter),
            &field(FieldKind::int(), CType::PnCounter),
            &ints(stored),
            &ints(inputs),
        );
    }
}

/// A local state and a peer block of the same write are the same bytes: the
/// tie-break compares states, so a difference here is two replicas that never
/// converge.
#[test]
fn lww_block_state_of_a_write_equals_its_local_state() {
    let lww = crdt(CType::LwwRegister);
    let cases: Vec<(FieldDescription, NormalValue)> = vec![
        (
            field(FieldKind::blob(), CType::LwwRegister),
            NormalValue::Bytes(vec![9]),
        ),
        (
            field(FieldKind::blob(), CType::LwwRegister),
            NormalValue::Bytes(Vec::new()),
        ),
        (
            field(FieldKind::datetime(), CType::LwwRegister),
            NormalValue::Time(document::parse_rfc3339("2024-01-15T10:30:00.5Z").unwrap()),
        ),
        (
            field(FieldKind::string(), CType::LwwRegister),
            NormalValue::Null,
        ),
        (
            field(FieldKind::string(), CType::LwwRegister),
            NormalValue::String("text".into()),
        ),
        (
            field(FieldKind::int_array(), CType::LwwRegister),
            NormalValue::IntArray(vec![1, 2]),
        ),
        (
            field(FieldKind::datetime_array(), CType::LwwRegister),
            NormalValue::TimeArray(vec![
                document::parse_rfc3339("2024-01-15T10:30:00.5Z").unwrap()
            ]),
        ),
        (
            field(FieldKind::nillable_datetime_array(), CType::LwwRegister),
            NormalValue::NillableTimeElementArray(vec![
                None,
                document::parse_rfc3339("2024-01-15T10:30:00.5Z"),
            ]),
        ),
        (
            field(FieldKind::nillable_int_array(), CType::LwwRegister),
            NormalValue::NillableIntElementArray(vec![None, Some(1)]),
        ),
    ];
    for (field, value) in cases {
        let local = lww_state(&field, &value, 4);
        let replicated = lww
            .block_state(&field, 4, &wire(&value))
            .expect("a write's wire bytes are its block state");
        assert_eq!(
            local, replicated,
            "{} differs between a local write and its block",
            field.name
        );
        // Idempotent: resolved state bytes go back through `block_state`.
        let again = lww.block_state(&field, 4, &replicated.value).unwrap();
        assert_eq!(again.value, replicated.value);
        assert_eq!(again.priority, 4);
    }
}

/// An incumbent written before state was canonical still compares as the
/// value it holds: a stored `f6` and the canonical empty bytes are one null,
/// so an equal-priority string wins on both.
#[test]
fn lww_legacy_incumbent_ties_like_its_canonical_state() {
    let lww = crdt(CType::LwwRegister);
    let field = field(FieldKind::string(), CType::LwwRegister);
    let incoming = lww
        .block_state(&field, 1, &wire(&NormalValue::String("a".into())))
        .unwrap();

    let mut legacy = StoredField {
        name: field.name.clone(),
        kind: crdt::stored::ValueKind::Lww,
        priority: 1,
        value: vec![0xf6],
    };
    lww.merge(&mut legacy, incoming.clone()).unwrap();
    let mut canonical = lww_state(&field, &NormalValue::Null, 1);
    lww.merge(&mut canonical, incoming).unwrap();
    assert_eq!(legacy.value, canonical.value);
    assert_eq!(
        lww.decode(&field, &legacy.value).unwrap(),
        NormalValue::String("a".into()),
        "the equal-priority string wins over the legacy null"
    );
}

/// Older versions kept a Blob as text. A document, a peer's block and a merge all
/// read that text as the same bytes.
#[test]
fn lww_text_of_an_older_blob_reads_as_its_bytes() {
    let lww = crdt(CType::LwwRegister);
    let field = field(FieldKind::blob(), CType::LwwRegister);
    for (text, bytes) in [
        ("48656C6c6f", &b"Hello"[..]),
        ("not hex!", b"not hex!"),
        ("abc", b"abc"),
        ("", b""),
    ] {
        let expected = NormalValue::Blob(defra_core::BlobValue::inline(bytes.to_vec()));
        let old = StoredField {
            name: field.name.clone(),
            kind: crdt::stored::ValueKind::Lww,
            priority: 1,
            value: wire(&NormalValue::String(text.into())),
        };
        assert_eq!(lww.decode(&field, &old.value).unwrap(), expected);
        assert_eq!(
            old.part()
                .materialize_for(lww, crdt::stored::PartSchema::Field(&field)),
            Some(expected.clone())
        );
        let canonical = lww.block_state(&field, 1, &old.value).unwrap();
        assert_eq!(canonical, lww_state(&field, &expected, 1));
    }
}

/// Still older versions kept a Blob as bytes, or as a list of them.
#[test]
fn a_document_reads_every_older_form_of_a_blob() {
    let read = |state: &[u8]| {
        let field = field(FieldKind::blob(), CType::LwwRegister);
        let old = StoredField {
            name: field.name.clone(),
            kind: crdt::stored::ValueKind::Lww,
            priority: 1,
            value: state.to_vec(),
        };
        old.part()
            .materialize_for(
                crdt(CType::LwwRegister),
                crdt::stored::PartSchema::Field(&field),
            )
            .unwrap()
    };
    let blob = |bytes: &[u8]| NormalValue::Blob(defra_core::BlobValue::inline(bytes.to_vec()));
    assert_eq!(read(&[0x42, 1, 2]), blob(&[1, 2]));
    assert_eq!(read(&[0x82, 1, 2]), blob(&[1, 2]));
    assert_eq!(read(&[0x80]), blob(&[]));
    // No byte is 300, so this never was a Blob.
    assert_eq!(
        read(&[0x81, 0x19, 1, 0x2c]),
        NormalValue::IntArray(vec![300])
    );
}

/// A schema-blind fold must not retype a canonical nullable Int array. A
/// `[null, 1]` state is JSON-shaped to a blind decoder, and re-encoding it
/// with a float would change the bytes the register decided on.
#[test]
fn lww_fold_preserves_nullable_int_state() {
    let field = field(FieldKind::nillable_int_array(), CType::LwwRegister);
    let value = NormalValue::NillableIntElementArray(vec![None, Some(1)]);
    let state = lww_state(&field, &value, 4);
    assert_eq!(state.value, [0x82, 0xf6, 0x01]);
    assert_eq!(
        state.part().materialize_for(
            crdt(CType::LwwRegister),
            crdt::stored::PartSchema::Field(&field)
        ),
        Some(value.clone())
    );
    let mut base = crdt::stored::StoredDocument::default();
    let crdts = Crdts::default();
    for part in [
        state.clone(),
        lww_state(&field, &NormalValue::IntArray(vec![3, 4]), 3),
    ] {
        base.fold(
            crdt::stored::StoredDocument {
                fields: [(1, part)].into(),
            },
            &crdts,
        )
        .unwrap();
        assert_eq!(base.fields[&1], state);
    }
    let schema = schema::CollectionBuilder::new("Test", "bafytest")
        .field(field)
        .build();
    let stored = base.materialize(schema, &crdts).unwrap();
    assert_eq!(stored.get("value"), Some(&value));
}

#[test]
fn lww_legacy_arrays_remain_readable_when_the_declared_kind_does_not_fit() {
    for (kind, items) in [
        (FieldKind::int_array(), json!([null, 1])),
        (FieldKind::int_array(), json!([null])),
        (FieldKind::nillable_int_array(), json!([null, "x"])),
        (FieldKind::nillable_datetime_array(), json!([null, 1])),
    ] {
        let field = field(kind, CType::LwwRegister);
        let value = NormalValue::JsonArray(items.as_array().unwrap().clone());
        let bytes = wire(&value);
        let stored = StoredField {
            name: field.name.clone(),
            kind: crdt::stored::ValueKind::Lww,
            priority: 1,
            value: bytes,
        };
        let lww = crdt(CType::LwwRegister);
        assert!(lww.block_state(&field, 1, &stored.value).is_err());
        assert_eq!(
            stored
                .part()
                .materialize_for(lww, crdt::stored::PartSchema::Field(&field)),
            Some(value.clone())
        );
        let schema = schema::CollectionBuilder::new("Test", "bafytest")
            .field(field)
            .build();
        let doc = crdt::stored::StoredDocument {
            fields: [(1, stored)].into(),
        }
        .materialize(schema, &Crdts::default())
        .unwrap();
        assert_eq!(doc.get("value"), Some(&value));
    }
}

#[test]
fn lww_scalar_floats_accept_integer_spelling() {
    for (kind, value) in [
        (FieldKind::float64(), NormalValue::Float64(1.0)),
        (FieldKind::float32(), NormalValue::Float32(1.0)),
    ] {
        let field = field(kind, CType::LwwRegister);
        let lww = crdt(CType::LwwRegister);
        assert_eq!(
            lww.block_state(&field, 1, &[1]).unwrap(),
            lww_state(&field, &value, 1)
        );
    }
}

/// Folding two nullable arrays must not retype either operand as JSON.
#[test]
fn lww_array_ties_converge_in_both_fold_orders() {
    let field = field(FieldKind::nillable_int_array(), CType::LwwRegister);
    let block = |n| {
        let value = NormalValue::NillableIntElementArray(vec![None, Some(n)]);
        crdt::stored::StoredDocument {
            fields: [(1, lww_state(&field, &value, 4))].into(),
        }
    };
    let left = block(1);
    let right = block(2);
    let crdts = Crdts::default();
    let fold = |base: crdt::stored::StoredDocument, later: crdt::stored::StoredDocument| {
        let mut base = base;
        base.fold(later, &crdts).unwrap();
        base.fields[&1].value.clone()
    };
    assert_eq!(fold(left.clone(), right.clone()), [0x82, 0xf6, 2]);
    assert_eq!(fold(right, left), [0x82, 0xf6, 2]);
}

/// A nested document on an LWW relation stores the target's fields, not the
/// serde envelope (`id` plus a `values` map of `{crdt_type, value}`), so both
/// a local write and a peer's block preserve ordinary JSON keys.
#[test]
fn lww_nested_relation_preserves_document_fields() {
    use schema::CollectionBuilder;

    let target = CollectionBuilder::new("Target", "bafytarget")
        .field(FieldDescription::new(
            "1",
            "name",
            FieldKind::string(),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "2",
            "values",
            FieldKind::json(),
            CType::LwwRegister,
        ))
        .build();
    let mut nested = document::Document::new(target);
    nested
        .set("name", NormalValue::String("Ada".into()))
        .unwrap();
    let child = json!({"values": {"a": {"crdt_type": 1, "value": "x"}}});
    nested
        .set("values", NormalValue::Json(child.clone()))
        .unwrap();
    let value = NormalValue::Document(Box::new(nested));

    let case = (
        field(
            FieldKind::Relation {
                collection_id: "bafytarget".into(),
                is_array: false,
            },
            CType::LwwRegister,
        ),
        value,
    );
    let lww = crdt(CType::LwwRegister);
    let local = lww_state(&case.0, &case.1, 1);
    let replicated = lww.block_state(&case.0, 1, &wire(&case.1)).unwrap();
    assert_eq!(local, replicated);
    let expected = Some(NormalValue::Json(json!({"name": "Ada", "values": child})));
    assert_eq!(lww.materialize(local.part()), expected);
    assert_eq!(lww.materialize(replicated.part()), expected);
    // An ordinary map that cannot be a wire envelope also reads as itself.
    let again = lww.block_state(&case.0, 1, &local.value).unwrap();
    assert_eq!(
        again.value, local.value,
        "resolved state reads back unchanged"
    );
    for object in [
        json!({"id": "abc", "values": {}}),
        json!({"values": {"x": {"value": "ordinary"}}}),
        json!({"values": {"x": {"value": "ordinary", "crdt_type": "label"}}}),
    ] {
        let ordinary = NormalValue::Json(object);
        let map = lww.block_state(&case.0, 1, &wire(&ordinary)).unwrap();
        assert_eq!(lww.materialize(map.part()), Some(ordinary));
    }
}

#[test]
fn lww_nan_widths_and_payloads_have_one_vote() {
    let field = field(FieldKind::float64(), CType::LwwRegister);
    let lww = crdt(CType::LwwRegister);
    let canonical = [0xf9, 0x7e, 0];
    for bytes in [
        &[0xf9, 0x7e, 1][..],
        &[0xfa, 0x7f, 0xc0, 0, 1],
        &[0xfb, 0xff, 0xf8, 0, 0, 0, 0, 0, 1],
    ] {
        assert_eq!(lww.block_state(&field, 1, bytes).unwrap().value, canonical);
    }
    let value = NormalValue::Float64(f64::from_bits(0x7ff8000000000001));
    assert_eq!(lww.state(&field, 1, &value).unwrap().value, canonical);
    let legacy = crdt::field::LwwField::stored("value".into(), 1, &value).unwrap();
    assert_eq!(legacy.value, canonical);
}

#[test]
fn lww_float_array_nan_payloads_have_one_vote() {
    use schema::ScalarArrayKind;
    let lww = crdt(CType::LwwRegister);
    let canonical = [0x81, 0xf9, 0x7e, 0];
    for (kind, local) in [
        (
            ScalarArrayKind::Float32Array,
            NormalValue::Float32Array(vec![f32::from_bits(0x7fc00001)]),
        ),
        (
            ScalarArrayKind::Float64Array,
            NormalValue::Float64Array(vec![f64::from_bits(0x7ff8000000000001)]),
        ),
    ] {
        let field = field(FieldKind::ScalarArray(kind), CType::LwwRegister);
        assert_eq!(lww.state(&field, 1, &local).unwrap().value, canonical);
        for bytes in [
            &[0x81, 0xf9, 0x7e, 1][..],
            &[0x81, 0xfa, 0x7f, 0xc0, 0, 1],
            &[0x81, 0xfb, 0x7f, 0xf8, 0, 0, 0, 0, 0, 1],
        ] {
            assert_eq!(lww.block_state(&field, 1, bytes).unwrap().value, canonical);
        }
    }
}

#[test]
fn lww_nullable_float_arrays_only_vote_when_readable() {
    use schema::ScalarArrayKind::{NillableFloat32Array, NillableFloat64Array};
    let lww = crdt(CType::LwwRegister);
    for kind in [NillableFloat32Array, NillableFloat64Array] {
        let field = field(FieldKind::ScalarArray(kind), CType::LwwRegister);
        assert!(lww
            .block_state(&field, 1, &[0x82, 0xf6, 0xf9, 0x7e, 0])
            .is_err());
        let readable = lww
            .block_state(&field, 1, &[0x82, 0xf9, 0x7e, 0, 0xf6])
            .unwrap();
        assert!(matches!(lww.materialize(readable.part()),
            Some(NormalValue::NillableFloat64ElementArray(v))
                if matches!(v.as_slice(), [Some(n), None] if n.is_nan())));
    }
}

#[test]
fn lww_relation_keeps_the_wire_shape_of_missing_null_and_blob_children() {
    let target = schema::CollectionBuilder::new("Target", "bafytarget")
        .field(FieldDescription::new(
            "1",
            "b",
            FieldKind::blob(),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "2",
            "n",
            FieldKind::string(),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "3",
            "absent",
            FieldKind::string(),
            CType::LwwRegister,
        ))
        .build();
    let mut child = document::Document::new(target);
    child.set("b", NormalValue::Bytes(vec![1, 2])).unwrap();
    child.set("n", NormalValue::Null).unwrap();
    let value = NormalValue::Document(Box::new(child));
    let relation = field(
        FieldKind::Relation {
            collection_id: "bafytarget".into(),
            is_array: false,
        },
        CType::LwwRegister,
    );
    let lww = crdt(CType::LwwRegister);
    let local = lww.state(&relation, 1, &value).unwrap();
    assert_eq!(local, lww.block_state(&relation, 1, &wire(&value)).unwrap());
    assert_eq!(
        local.value,
        b"\xa2\x61b\x82\xf9\x3c\x00\xf9\x40\x00\x61n\xf6"
    );
    assert_eq!(
        lww.materialize(local.part()),
        Some(NormalValue::Json(json!({"b":[1,2],"n":null})))
    );
}

#[test]
fn lww_nullable_relation_children_use_the_wire_projection() {
    let schema = schema::CollectionBuilder::new("Target", "bafytarget")
        .field(FieldDescription::new(
            "1",
            "n",
            FieldKind::int(),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "2",
            "b",
            FieldKind::blob(),
            CType::LwwRegister,
        ))
        .build();
    let mut child = document::Document::new(schema);
    child.set("n", NormalValue::Int(1)).unwrap();
    child.set("b", NormalValue::Bytes(vec![1, 2])).unwrap();
    let value = NormalValue::NillableDocumentElementArray(vec![Some(child), None]);
    let relation = field(
        FieldKind::Relation {
            collection_id: "bafytarget".into(),
            is_array: true,
        },
        CType::LwwRegister,
    );
    let lww = crdt(CType::LwwRegister);
    assert_eq!(
        lww.state(&relation, 1, &value).unwrap(),
        lww.block_state(&relation, 1, &wire(&value)).unwrap()
    );
    check_field_crdt(lww, &relation, &[], &[value]);
}

fn check_relation_projection(value: NormalValue, expected: NormalValue) {
    let relation = field(
        FieldKind::Relation {
            collection_id: "bafytarget".into(),
            is_array: matches!(&expected, NormalValue::JsonArray(_)),
        },
        CType::LwwRegister,
    );
    let lww = crdt(CType::LwwRegister);
    let local = lww.state(&relation, 1, &value).unwrap();
    let block = lww.block_state(&relation, 1, &wire(&value)).unwrap();
    assert_eq!(block, local);
    assert_eq!(lww.decode(&relation, &local.value).unwrap(), expected);
    assert_eq!(lww.state(&relation, 1, &expected).unwrap(), local);
    assert_eq!(lww.materialize(block.part()), Some(expected));
}

#[test]
fn lww_relation_keeps_exact_child_integers() {
    let target = schema::CollectionBuilder::new("Target", "bafytarget")
        .field(FieldDescription::new(
            "1",
            "n",
            FieldKind::int(),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "2",
            "nested",
            FieldKind::json(),
            CType::LwwRegister,
        ))
        .build();
    let mut child = document::Document::new(target);
    let big = 9_007_199_254_740_993_i64;
    let nested = json!([null, {"n": -big, "limit": i64::MAX}]);
    child.set("n", NormalValue::Int(big)).unwrap();
    child
        .set("nested", NormalValue::Json(nested.clone()))
        .unwrap();
    let expected = json!({"n": big, "nested": nested});
    check_relation_projection(
        NormalValue::Document(Box::new(child.clone())),
        NormalValue::Json(expected.clone()),
    );
    check_relation_projection(
        NormalValue::NillableDocumentElementArray(vec![None, Some(child)]),
        NormalValue::JsonArray(vec![json!(null), expected]),
    );
}

#[test]
fn lww_relation_distinguishes_empty_wire_children_from_stored_values_fields() {
    let target = schema::CollectionBuilder::new("Target", "bafytarget")
        .field(FieldDescription::new(
            "1",
            "values",
            FieldKind::json(),
            CType::LwwRegister,
        ))
        .build();
    let empty = document::Document::new(target);
    let mut with_id = empty.clone();
    with_id.set_id(document::DocID::new_v0_from_seed("target"));
    let mut ordinary = empty.clone();
    ordinary
        .set("values", NormalValue::Json(json!({})))
        .unwrap();
    let stored = json!({"values": {}});
    let wire_empty = NormalValue::Document(Box::new(empty.clone()));
    // The exact same bytes denote an empty document on the wire and a
    // nonempty map in storage. Only the first route strips an envelope.
    assert_eq!(wire(&wire_empty), wire(&NormalValue::Json(stored.clone())));
    check_relation_projection(wire_empty, NormalValue::Json(json!({})));
    check_relation_projection(
        NormalValue::Document(Box::new(ordinary.clone())),
        NormalValue::Json(stored.clone()),
    );
    check_relation_projection(
        NormalValue::DocumentArray(vec![empty, with_id, ordinary]),
        NormalValue::JsonArray(vec![json!({}), json!({}), stored]),
    );
}

#[test]
fn lww_relation_unwraps_only_document_tagged_children() {
    let leaf = schema::CollectionBuilder::new("Child", "bafychild")
        .field(FieldDescription::new(
            "1",
            "name",
            FieldKind::string(),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "2",
            "missing",
            FieldKind::string(),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "3",
            "nothing",
            FieldKind::string(),
            CType::LwwRegister,
        ))
        .build();
    let mut child = document::Document::new(leaf);
    child.set("name", "Ada").unwrap();
    child.set("nothing", NormalValue::Null).unwrap();
    let envelope = serde_json::to_value(&child).unwrap();
    for kind in [CType::Object, CType::Composite] {
        let parent = schema::CollectionBuilder::new("Parent", "bafyparent")
            .field(
                FieldDescription::new("1", "typed", FieldKind::relation("bafychild", false), kind)
                    .as_primary(),
            )
            .field(FieldDescription::new(
                "2",
                "json",
                FieldKind::json(),
                CType::LwwRegister,
            ))
            .build();
        let mut doc = document::Document::new(parent);
        doc.set("typed", NormalValue::Document(Box::new(child.clone())))
            .unwrap();
        doc.set("json", NormalValue::Json(envelope.clone()))
            .unwrap();
        check_relation_projection(
            NormalValue::Document(Box::new(doc)),
            NormalValue::Json(json!({"typed": {"name": "Ada", "nothing": null}, "json": envelope})),
        );
    }
}

#[test]
fn lww_stored_relation_does_not_unwrap_a_second_document_envelope() {
    let schema = schema::CollectionBuilder::new("Target", "bafytarget")
        .field(FieldDescription::new(
            "1",
            "values",
            FieldKind::json(),
            CType::LwwRegister,
        ))
        .build();
    let mut nested = document::Document::new(schema);
    let child = json!({"a":{"crdt_type":{"custom":"label"},"value":"x"}});
    nested
        .set("values", NormalValue::Json(child.clone()))
        .unwrap();
    let field = field(
        FieldKind::Relation {
            collection_id: "bafytarget".into(),
            is_array: false,
        },
        CType::LwwRegister,
    );
    let lww = crdt(CType::LwwRegister);
    for with_id in [false, true] {
        if with_id {
            nested.set_id(document::DocID::new_v0_from_seed("target"));
        }
        let value = NormalValue::Document(Box::new(nested.clone()));
        let local = lww_state(&field, &value, 1);
        assert_eq!(local, lww.block_state(&field, 1, &wire(&value)).unwrap());
        let decoded = lww.decode(&field, &local.value).unwrap();
        assert_eq!(decoded, NormalValue::Json(json!({"values":child})));
        let rewritten = lww.state(&field, 1, &decoded).unwrap();
        assert_eq!(rewritten, local);
        assert_eq!(lww.materialize(rewritten.part()), Some(decoded));
    }
}

/// A JSON array with an element the projection cannot represent is refused as
/// a whole, not shortened.
#[test]
fn lww_json_array_rejects_unrepresentable_element() {
    let field = field(FieldKind::json(), CType::LwwRegister);
    for invalid in [
        ciborium::Value::Tag(4, Box::new(ciborium::Value::Bytes(vec![0, 1]))),
        ciborium::Value::Float(f64::NAN),
        ciborium::Value::Integer((i128::from(i64::MIN) - 1).try_into().unwrap()),
    ] {
        let item = ciborium::Value::Array(vec![ciborium::Value::Integer(1.into()), invalid]);
        let mut bytes = Vec::new();
        ciborium::into_writer(&item, &mut bytes).unwrap();
        assert!(matches!(
            crdt(CType::LwwRegister).block_state(&field, 1, &bytes),
            Err(FieldCrdtError::Decode { .. })
        ));
    }
}

#[test]
fn lww_json_keeps_exact_signed_integer_votes() {
    let lww = crdt(CType::LwwRegister);
    let json = field(FieldKind::json(), CType::LwwRegister);
    for n in [9_007_199_254_740_993, -9_007_199_254_740_993, i64::MAX] {
        let source = NormalValue::Int(n);
        let local = lww.state(&json, 1, &source).unwrap();
        let replicated = lww.block_state(&json, 1, &wire(&source)).unwrap();
        assert_eq!(local, replicated);
        assert_eq!(lww.materialize(replicated.part()), Some(source));
    }
}

#[test]
fn lww_json_preserves_integer_arrays_and_nested_votes() {
    let lww = crdt(CType::LwwRegister);
    let field = field(FieldKind::json(), CType::LwwRegister);
    let big = 9_007_199_254_740_993_i64;
    for source in [
        NormalValue::IntArray(vec![1, 2]),
        NormalValue::IntArray(vec![big]),
        NormalValue::IntArray(vec![i64::MIN]),
        NormalValue::Json(json!({"nested": [big, {"n": -big}]})),
        NormalValue::JsonArray(vec![json!({"n": big})]),
    ] {
        let local = lww.state(&field, 1, &source).unwrap();
        let replicated = lww.block_state(&field, 1, &wire(&source)).unwrap();
        assert_eq!(local, replicated);
        assert_eq!(lww.materialize(local.part()), Some(source));
        assert_eq!(lww.block_state(&field, 1, &local.value).unwrap(), local);
    }
}

#[test]
fn lww_json_numbers_keep_their_vote_after_materialization() {
    let lww = crdt(CType::LwwRegister);
    let field = field(FieldKind::json(), CType::LwwRegister);
    let end = (1_u64 << 63) as f64;
    for (input, expected) in [
        (json!(1.0), json!(1)),
        (json!(0.0), json!(0)),
        (json!(-0.0), json!(-0.0)),
        (json!(-1.25), json!(-1.25)),
        (json!(-end), json!(i64::MIN)),
        (json!((-end).next_down()), json!((-end).next_down())),
        (json!(end.next_down()), json!(i64::MAX - 1023)),
        (json!(end), json!(1_u64 << 63)),
        (json!(end.next_up()), json!((1_u64 << 63) + 2048)),
        (json!((1_u64 << 63) + 1), json!((1_u64 << 63) + 1)),
        (json!(u64::MAX), json!(u64::MAX)),
        (json!(end * 2.0), json!(end * 2.0)),
        (json!(i64::MAX), json!(i64::MAX)),
    ] {
        let source = NormalValue::Json(json!({"x": input, "nested": [input]}));
        let state = lww_state(&field, &source, 1);
        assert_eq!(lww.block_state(&field, 1, &wire(&source)).unwrap(), state);
        let read = lww.materialize(state.part()).unwrap();
        assert_eq!(
            read,
            NormalValue::Json(json!({"x": expected, "nested": [expected]}))
        );
        assert_eq!(lww_state(&field, &read, 1), state, "{source:?}");
    }
}

/// A losslessly representable scalar keeps its historical JSON encoding.
#[test]
fn lww_json_preserves_canonical_number_encoding() {
    let lww = crdt(CType::LwwRegister);
    let json = field(FieldKind::json(), CType::LwwRegister);
    for value in [json!(1), json!(1_u64 << 63)] {
        let source = NormalValue::Json(value);
        assert_eq!(lww.decode(&json, &wire(&source)).unwrap(), source);
        let local = lww_state(&json, &source, 1);
        let replicated = lww.block_state(&json, 1, &wire(&source)).unwrap();
        assert_eq!(local.value, replicated.value);
        // The stored bytes read back as the same JSON the encoder writes.
        let expected = document::encoding::normal_value_to_cbor(&source).unwrap();
        let mut expected_bytes = Vec::new();
        ciborium::into_writer(&expected, &mut expected_bytes).unwrap();
        assert_eq!(local.value, expected_bytes);
        assert_eq!(lww.block_state(&json, 1, &local.value).unwrap(), local);
    }
}

#[test]
fn lww_json_unsigned_scalar_does_not_round_to_a_float() {
    let lww = crdt(CType::LwwRegister);
    let field = field(FieldKind::json(), CType::LwwRegister);
    for number in [(1_u64 << 63) + 1, u64::MAX] {
        let source = NormalValue::Json(json!(number));
        let state = lww_state(&field, &source, 1);
        assert_eq!(state, lww.block_state(&field, 1, &wire(&source)).unwrap());
        assert_eq!(lww.decode(&field, &state.value).unwrap(), source);
        assert_ne!(
            state,
            lww_state(&field, &NormalValue::Json(json!(number as f64)), 1)
        );
    }
}

/// A DateTime array element written before the parser refused leap seconds
/// still reads, as the last second of its minute.
#[test]
fn lww_reads_a_legacy_leap_second_array_element() {
    let lww = crdt(CType::LwwRegister);
    let field = field(FieldKind::datetime_array(), CType::LwwRegister);
    for spelling in [
        "2016-12-31T23:59:60Z",
        "2016-12-31T23:59:60.5Z",
        "2016-12-31T23:59:60+01:00",
    ] {
        let text = ciborium::Value::Text(spelling.into());
        let mut bytes = Vec::new();
        ciborium::into_writer(&ciborium::Value::Array(vec![text]), &mut bytes).unwrap();
        let value = lww.block_state(&field, 1, &bytes).unwrap();
        let expected = lww_state(
            &field,
            &NormalValue::TimeArray(vec![document::parse_rfc3339(
                &spelling.replace(":60", ":59"),
            )
            .unwrap()]),
            1,
        );
        assert_eq!(value.value, expected.value, "{spelling}");
    }
}

/// Legacy wire bytes: a Blob was an array of byte integers and a null was
/// written as the value a local write omits.
#[test]
fn lww_reads_legacy_wire_states() {
    let lww = crdt(CType::LwwRegister);
    let blob = field(FieldKind::blob(), CType::LwwRegister);
    // 81 09 is `[9]`; 41 09 is the byte string {09}.
    assert_eq!(
        lww.block_state(&blob, 1, &[0x81, 0x09]).unwrap().value,
        lww.block_state(&blob, 1, &[0x41, 0x09]).unwrap().value
    );
    let string = field(FieldKind::string(), CType::LwwRegister);
    assert_eq!(
        lww.block_state(&string, 1, &[0xf6]).unwrap().value,
        lww_state(&string, &NormalValue::Null, 1).value
    );
    // A padded timestamp and its trimmed form are one value.
    let time = field(FieldKind::datetime(), CType::LwwRegister);
    let padded = ciborium::Value::Text("2024-01-15T10:30:00.500Z".into());
    let trimmed = ciborium::Value::Text("2024-01-15T10:30:00.5Z".into());
    let encode = |value: ciborium::Value| {
        let mut bytes = Vec::new();
        ciborium::into_writer(&value, &mut bytes).unwrap();
        bytes
    };
    assert_eq!(
        lww.block_state(&time, 1, &encode(padded)).unwrap().value,
        lww.block_state(&time, 1, &encode(trimmed)).unwrap().value
    );
}

/// Equal-priority writes converge on the canonical state, whichever block a
/// replica receives.
#[test]
fn lww_equal_priority_writes_converge_on_the_canonical_state() {
    let lww = crdt(CType::LwwRegister);
    let time = field(FieldKind::datetime(), CType::LwwRegister);
    let early = NormalValue::Time(document::parse_rfc3339("2024-01-15T10:30:00.5Z").unwrap());
    let late = NormalValue::Time(document::parse_rfc3339("2024-01-15T10:30:00.75Z").unwrap());

    let mut from_early = lww_state(&time, &early, 5);
    let late_state = lww.block_state(&time, 5, &wire(&late)).unwrap();
    lww.merge(&mut from_early, late_state).unwrap();

    let mut from_late = lww_state(&time, &late, 5);
    let early_state = lww.block_state(&time, 5, &wire(&early)).unwrap();
    lww.merge(&mut from_late, early_state).unwrap();

    assert_eq!(from_early.value, from_late.value);
    // The stored bytes are one value, and reading them as the field declares
    // gives the later write on both replicas.
    let held = NormalValue::Time(document::parse_rfc3339("2024-01-15T10:30:00.75Z").unwrap());
    assert_eq!(
        lww.decode(&time, &from_early.value).unwrap(),
        held,
        "both replicas hold the later write"
    );
    assert_eq!(lww.decode(&time, &from_late.value).unwrap(), held);
}

#[test]
fn lww_block_state_refuses_bytes_that_are_not_one_cbor_value() {
    let lww = crdt(CType::LwwRegister);
    let field = field(FieldKind::string(), CType::LwwRegister);
    assert!(lww.block_state(&field, 1, &[0xff]).is_err());
    assert!(lww.block_state(&field, 1, &[0x61, b'a', 0x00]).is_err());
    assert!(lww.block_state(&field, 1, &[0x61, b'a']).is_ok());
    assert!(lww.block_state(&field, 1, &[]).is_ok());
}

/// Two `Document::edit` calls with `FieldOp::Edit` on one Text field stack
/// their edits in order: the second counts its positions in the text the first left.
#[test]
fn text_edits_in_one_write_stack_in_order() {
    let text = field(FieldKind::string(), CType::Text);
    let collection = schema::CollectionBuilder::new("Test", "bafytest")
        .field(text.clone())
        .build();
    let insert = |pos, text: &str| defra_core::TextOp::Insert {
        pos,
        text: text.into(),
    };
    let mut doc = document::Document::new(collection);
    doc.edit("value", FieldOp::Edit(vec![insert(5, " world")]))
        .unwrap();
    doc.edit("value", FieldOp::Edit(vec![insert(11, "!")]))
        .unwrap();
    let pending = doc.pending_op("value").unwrap();
    assert_eq!(
        pending,
        &FieldOp::Edit(vec![insert(5, " world"), insert(11, "!")])
    );
    assert_eq!(
        crdt(CType::Text)
            .apply(&text, Some(&NormalValue::String("hello".into())), pending)
            .unwrap(),
        NormalValue::String("hello world!".into())
    );
    doc.edit("value", FieldOp::Set(NormalValue::String("reset".into())))
        .unwrap();
    assert_eq!(doc.pending_op("value"), None, "a set drops the edits");
}

#[test]
fn only_edits_stack() {
    let one = NormalValue::Int(1);
    assert_eq!(
        FieldOp::Increment(one.clone()).then(FieldOp::Increment(NormalValue::Int(2))),
        FieldOp::Increment(NormalValue::Int(2))
    );
    assert_eq!(
        FieldOp::Edit(Vec::new()).then(FieldOp::Increment(one.clone())),
        FieldOp::Increment(one)
    );
}

/// A client names a set on a register or a text, an increment on a counter
/// and edits on a text; anything else is refused by the field's type.
#[test]
fn a_named_op_is_taken_only_by_a_type_that_takes_it() {
    let set = || FieldOp::Set(NormalValue::Int(1));
    let increment = |by| FieldOp::Increment(NormalValue::Int(by));
    let edit = || FieldOp::Edit(Vec::new());
    let named = |ctype, op| {
        crdt::field::native(ctype)
            .expect("a field type")
            .named_op(op)
            .map_err(|error| error.to_string())
    };
    assert_eq!(named(CType::LwwRegister, set()), Ok(set()));
    assert_eq!(named(CType::Text, set()), Ok(set()));
    assert_eq!(named(CType::Text, edit()), Ok(edit()));
    assert_eq!(named(CType::PnCounter, increment(-2)), Ok(increment(-2)));
    assert_eq!(named(CType::PCounter, increment(2)), Ok(increment(2)));
    assert_eq!(
        named(CType::PCounter, increment(-2)),
        Err("value cannot be negative".into())
    );
    for counter in [CType::PCounter, CType::PnCounter] {
        assert!(named(counter, set())
            .unwrap_err()
            .contains("use `increment`"));
        assert!(named(counter, edit()).is_err());
    }
    for (ctype, op) in [
        (CType::LwwRegister, increment(1)),
        (CType::LwwRegister, edit()),
        (CType::Text, increment(1)),
    ] {
        assert!(named(ctype, op).is_err());
    }
}

/// A Text write of null is the block data CBOR null, and a replay reads null
/// exactly while every head of the history writes null.
#[test]
fn a_text_history_whose_heads_write_null_replays_to_null() {
    let text = field(FieldKind::string(), CType::Text);
    let crdt = crdt(CType::Text);
    let causal = crdt.causal().unwrap();
    let nil = crdt
        .block_data(
            &text,
            &NormalValue::Null,
            Some(&FieldOp::Set(NormalValue::Null)),
        )
        .unwrap()
        .unwrap();
    assert_eq!(nil, [0xf6]);
    let block = |id: u8, parents: &[u8], data: &[u8]| crdt::CausalBlock {
        id: vec![id],
        parents: parents.iter().map(|parent| vec![*parent]).collect(),
        op: causal.block_op(&text, data).unwrap(),
    };
    let typed = crdt
        .block_data(&text, &NormalValue::String("ab".into()), None)
        .unwrap()
        .unwrap();
    let first = block(1, &[], &typed);
    let replay = |history: &[crdt::CausalBlock]| causal.replay(&text, history).unwrap();

    assert_eq!(
        replay(&[first.clone(), block(2, &[1], &nil)]),
        NormalValue::Null
    );
    assert_eq!(
        replay(&[first.clone(), block(2, &[1], &nil), block(3, &[1], &nil)]),
        NormalValue::Null
    );
    assert_eq!(
        replay(&[first.clone(), block(2, &[1], &nil), block(3, &[1], &typed)]),
        NormalValue::String("ab".into())
    );
    assert_eq!(
        replay(&[first, block(2, &[1], &nil), block(3, &[2], &typed)]),
        NormalValue::String("ab".into())
    );
}

#[test]
fn text_version_counts_characters_in_its_own_version() {
    let field = field(FieldKind::string(), CType::Text);
    let crdt = crdt(CType::Text);
    let causal = crdt.causal().unwrap();
    let version = NormalValue::String("é🦀".into());
    let data = crdt.encode(&version).unwrap();

    causal.check_version(&field, &data, &version).unwrap();
    let other_version = NormalValue::String("é🦀!".into());
    let error = causal
        .check_version(&field, &data, &other_version)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "a block of field value contradicts its own version: it records 2 characters for its version, which has 3"
    );
}

#[test]
fn an_out_of_range_own_version_count_has_a_specific_error() {
    let field = field(FieldKind::string(), CType::Text);
    let crdt = crdt(CType::Text);
    let len = i64::MAX as u64 + 1;
    let data = defra_core::TextEdits { ops: vec![], len }.encode().unwrap();
    let error = crdt
        .causal()
        .unwrap()
        .check_version(&field, &data, &NormalValue::String("ab".into()))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("a block of field value contradicts its own version: {len} characters cannot fit in a text value")
    );
}

/// The type a native node reads a field block as.
fn delta_crdt(delta: &CrdtDelta, declared: CType) -> Result<CType, FieldCrdtError> {
    Crdts::default()
        .delta(delta, declared)
        .map(|crdt| crdt.ctype())
}

/// Both spellings of zero are one value, so one element: the key keeps the
/// sign, and a set written `[0.0, -0.0]` would otherwise read both back.
#[test]
fn a_set_holds_zero_once_however_its_sign_is_written() {
    for (kind, value) in [
        (
            FieldKind::float64_array(),
            NormalValue::Float64Array(vec![0.0, -0.0]),
        ),
        (
            FieldKind::float32_array(),
            NormalValue::Float32Array(vec![0.0, -0.0]),
        ),
    ] {
        let field = field(kind, CType::Set);
        let set = crdt(CType::Set);
        let state = set.state(&field, 1, &value).unwrap();
        let read = set.materialize(state.part()).unwrap();
        let elements = match read {
            NormalValue::Float64Array(values) => values.len(),
            NormalValue::Float32Array(values) => values.len(),
            other => panic!("a float set reads as floats, got {other:?}"),
        };
        assert_eq!(elements, 1, "{value:?} is one element");
    }
}

/// One instant written with two offsets is one element, and an instant before
/// year 1 is still one: it formats with a signed year that no RFC 3339 parse
/// accepts, so the state keeps seconds and nanoseconds instead of text.
#[test]
fn a_set_keeps_one_element_per_instant_even_before_year_one() {
    let field = field(FieldKind::datetime_array(), CType::Set);
    let set = crdt(CType::Set);
    let same = document::rfc3339::parse_rfc3339("2020-01-01T01:00:00+01:00").unwrap();
    let utc = document::rfc3339::parse_rfc3339("2020-01-01T00:00:00Z").unwrap();
    let early = document::rfc3339::parse_rfc3339("0000-01-01T00:00:00+01:00").unwrap();
    // The instant `early` names, in UTC: the year before, which no RFC 3339
    // text with an unsigned four-digit year holds.
    let expected_early = early.to_utc().fixed_offset();
    assert!(
        expected_early.format("%Y").to_string().starts_with('-'),
        "the case is an instant before year 1"
    );
    let state = set
        .state(&field, 1, &NormalValue::TimeArray(vec![same, utc, early]))
        .unwrap();
    let read = set.materialize(state.part());
    assert_eq!(
        read,
        Some(NormalValue::TimeArray(vec![expected_early, utc])),
        "two spellings of one instant are one element, and the earlier one is kept"
    );
}

/// The empty bytes are the starting state, which names no operation, so it
/// carries no tag rather than failing to decode.
#[test]
fn a_set_with_no_state_carries_no_tag() {
    let field = field(FieldKind::string_array(), CType::Set);
    let tagged = crdt(CType::Set).tagged().unwrap();
    assert_eq!(
        tagged
            .tags(
                &field,
                crdt::stored::Part {
                    name: "value",
                    kind: crdt::stored::ValueKind::Set,
                    priority: 1,
                    value: &[],
                },
            )
            .unwrap(),
        Vec::new()
    );
}

/// An operation whose bytes do not decode as a set operation is an intrinsic
/// block error, not a state conflict.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_operation_refuses_malformed_bytes() {
    let field = field(FieldKind::string_array(), CType::Set);
    let tagged = crdt(CType::Set).tagged().unwrap();
    let error = tagged
        .effect(&field, None, &[0xff], b"id", 1, &|_| true)
        .unwrap_err();
    assert!(
        matches!(error, FieldCrdtError::InvalidSetBlock { .. }),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .starts_with("cannot decode the data of field value:"),
        "{error}"
    );
}

/// An operation header can name another kind than the field declares; that is
/// a declaration conflict that stays retryable while the schema version is
/// unknown.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_operation_refuses_a_declaration_of_another_kind() {
    let field = field(FieldKind::float64_array(), CType::Set);
    let tagged = crdt(CType::Set).tagged().unwrap();
    let data = set_op(
        "Int",
        vec![ciborium::Value::Map(vec![(
            ciborium::Value::Text("Int".into()),
            ciborium::Value::Integer(1.into()),
        )])],
    );
    let error = tagged
        .effect(&field, None, &data, b"id", 1, &|_| true)
        .unwrap_err();
    assert!(
        matches!(error, FieldCrdtError::InvalidSetDeclaration(_)),
        "{error}"
    );
    assert_eq!(error.to_string(), "value set elements have the wrong type");
}

/// An operation header can name the field's kind while its elements have
/// another; such an operation is refused before it lands.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_operation_refuses_elements_of_another_kind() {
    let field = field(FieldKind::string_array(), CType::Set);
    let tagged = crdt(CType::Set).tagged().unwrap();
    // A `String` set whose operation names integers.
    let data = {
        let mut bytes = Vec::new();
        ciborium::into_writer(
            &serde_json::json!({
                "kind": "String",
                "add": [{"Int": 7}],
                "remove": [],
                "nonce": 0,
            }),
            &mut bytes,
        )
        .unwrap();
        bytes
    };
    let error = tagged
        .effect(&field, None, &data, b"id", 1, &|_| true)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "value set elements have the wrong type",
        "a mismatched element is refused"
    );
}

/// A stored set state whose element kind differs from the operation names the
/// field in its refusal.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_operation_refuses_stored_state_of_another_kind() {
    let field = field(FieldKind::float64_array(), CType::Set);
    let tagged = crdt(CType::Set).tagged().unwrap();
    let mut state = Vec::new();
    ciborium::into_writer(
        &serde_json::json!({
            "kind": "String",
            "ops": [vec![0u8; 32]],
            "winners": [{
                "priority": 1,
                "op": 0,
                "present": false,
                "element": {"String": "a"},
            }],
        }),
        &mut state,
    )
    .unwrap();
    let stored = StoredField {
        name: "value".into(),
        kind: crdt::stored::ValueKind::Set,
        priority: 1,
        value: state,
    };
    let error = tagged
        .effect(
            &field,
            Some(stored.part()),
            &set_op(
                "Float64",
                vec![ciborium::Value::Map(vec![(
                    ciborium::Value::Text("Float64".into()),
                    ciborium::Value::Float(1.0),
                )])],
            ),
            b"id",
            2,
            &|_| true,
        )
        .unwrap_err();
    assert!(
        matches!(&error, FieldCrdtError::InvalidSetState(message) if message == "value set element type changed"),
        "{error}"
    );
}

/// Encode a set operation naming `kind` that adds `add` and removes `remove`,
/// the way a peer block carries it.
fn set_op_with_remove(
    kind: &str,
    add: Vec<ciborium::Value>,
    remove: Vec<ciborium::Value>,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(
        &ciborium::Value::Map(vec![
            (
                ciborium::Value::Text("kind".into()),
                ciborium::Value::Text(kind.into()),
            ),
            (
                ciborium::Value::Text("add".into()),
                ciborium::Value::Array(add),
            ),
            (
                ciborium::Value::Text("remove".into()),
                ciborium::Value::Array(remove),
            ),
            (
                ciborium::Value::Text("nonce".into()),
                ciborium::Value::Integer(0.into()),
            ),
        ]),
        &mut bytes,
    )
    .unwrap();
    bytes
}

/// Encode a set operation naming `kind` that adds `add`, the way a peer block
/// carries it.
fn set_op(kind: &str, add: Vec<ciborium::Value>) -> Vec<u8> {
    set_op_with_remove(kind, add, Vec::new())
}

/// The peer path runs the same element checks as a local write on both its add
/// and remove lists: a non-finite float, an instant outside the representable
/// range, and a leap second are all refused before they land.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_operation_refuses_invalid_elements() {
    let set = crdt(CType::Set);
    let tagged = set.tagged().unwrap();
    let non_finite = |value: f64| {
        ciborium::Value::Map(vec![(
            ciborium::Value::Text("Float64".into()),
            ciborium::Value::Float(value),
        )])
    };
    let float_field = field(FieldKind::float64_array(), CType::Set);
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let data = set_op("Float64", vec![non_finite(value)]);
        let error = tagged
            .effect(&float_field, None, &data, b"id", 1, &|_| true)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "value cannot hold a non-finite number",
            "{value} is refused"
        );
        let remove = set_op_with_remove("Float64", Vec::new(), vec![non_finite(value)]);
        let error = tagged
            .effect(&float_field, None, &remove, b"id", 1, &|_| true)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "value cannot hold a non-finite number",
            "{value} is refused in remove"
        );
    }

    let time_field = field(FieldKind::datetime_array(), CType::Set);
    let time = |seconds: i64, nanoseconds: u32| {
        ciborium::Value::Map(vec![(
            ciborium::Value::Text("Time".into()),
            ciborium::Value::Map(vec![
                (
                    ciborium::Value::Text("seconds".into()),
                    ciborium::Value::Integer(seconds.into()),
                ),
                (
                    ciborium::Value::Text("nanoseconds".into()),
                    ciborium::Value::Integer(nanoseconds.into()),
                ),
            ]),
        )])
    };
    for (element, expected) in [
        (
            time(i64::MAX, 0),
            "value cannot hold an unrepresentable time",
        ),
        (time(59, 1_000_000_000), "value cannot hold a leap second"),
    ] {
        let add = set_op("Time", vec![element.clone()]);
        let error = tagged
            .effect(&time_field, None, &add, b"id", 1, &|_| true)
            .unwrap_err();
        assert_eq!(error.to_string(), expected, "add is refused");
        let remove = set_op_with_remove("Time", Vec::new(), vec![element]);
        let error = tagged
            .effect(&time_field, None, &remove, b"id", 1, &|_| true)
            .unwrap_err();
        assert_eq!(error.to_string(), expected, "remove is refused");
    }
}

/// Block data built for a set field names that field in its refusal.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_block_data_names_the_field_in_its_refusal() {
    let set = crdt(CType::Set);
    let floats = FieldDescription::new("1", "floats", FieldKind::float64_array(), CType::Set);
    let error = set
        .block_data(&floats, &NormalValue::Float64Array(vec![f64::NAN]), None)
        .unwrap_err();
    assert_eq!(error.to_string(), "floats cannot hold a non-finite number");

    let times = FieldDescription::new("1", "times", FieldKind::datetime_array(), CType::Set);
    let leap = document::rfc3339::from_instant_seconds(59, 1_000_000_000).unwrap();
    assert!(document::is_leap_second(&leap));
    let error = set
        .block_data(&times, &NormalValue::TimeArray(vec![leap]), None)
        .unwrap_err();
    assert_eq!(error.to_string(), "times cannot hold a leap second");
}

/// Signed-year UTC spelling is a DateTime array projection rule; a scalar
/// DateTime register refuses it.
#[test]
fn lww_scalar_datetime_refuses_signed_year_text() {
    let lww = crdt(CType::LwwRegister);
    let scalar = field(FieldKind::datetime(), CType::LwwRegister);
    let array = field(FieldKind::datetime_array(), CType::LwwRegister);
    let text = "0000-01-01T00:00:00+01:00";
    let early = document::rfc3339::parse_rfc3339(text).unwrap();
    let expected = early.to_utc().fixed_offset();
    assert!(expected.format("%Y").to_string().starts_with('-'));
    let signed_year = document::encoding::format_time_rfc3339_nano(&expected);

    let scalar_wire = encode_text(&signed_year);
    let error = lww.block_state(&scalar, 1, &scalar_wire).unwrap_err();
    assert!(matches!(error, FieldCrdtError::Decode { .. }), "{error}");

    let array_wire = encode_array_text(&signed_year);
    let value = lww.block_state(&array, 1, &array_wire).unwrap();
    assert_eq!(
        value.value,
        lww_state(&array, &NormalValue::TimeArray(vec![expected]), 1).value
    );
}

fn encode_text(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(&ciborium::Value::Text(text.into()), &mut bytes).unwrap();
    bytes
}

fn encode_array_text(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(
        &ciborium::Value::Array(vec![ciborium::Value::Text(text.into())]),
        &mut bytes,
    )
    .unwrap();
    bytes
}

/// The peer path folds `-0.0` and `0.0` into one element, matching a local
/// write, so a remove written either way addresses it.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_operation_folds_negative_zero_into_positive_zero() {
    let field = field(FieldKind::float64_array(), CType::Set);
    let set = crdt(CType::Set);
    let tagged = set.tagged().unwrap();
    let element = |value: f64| {
        ciborium::Value::Map(vec![(
            ciborium::Value::Text("Float64".into()),
            ciborium::Value::Float(value),
        )])
    };
    let data = set_op("Float64", vec![element(0.0), element(-0.0)]);
    let state = tagged
        .effect(&field, None, &data, b"id", 1, &|_| true)
        .unwrap();
    let Some(NormalValue::Float64Array(values)) = set.materialize(state.part()) else {
        panic!("a float set reads as floats");
    };
    assert_eq!(values.len(), 1, "both zero spellings are one element");
    assert_eq!(values[0].to_bits(), 0.0_f64.to_bits(), "the sign is folded");

    // A remove written with the other zero spelling removes the added element.
    let added = tagged
        .effect(
            &field,
            None,
            &set_op("Float64", vec![element(0.0)]),
            b"add",
            1,
            &|_| true,
        )
        .unwrap();
    let removed = tagged
        .effect(
            &field,
            Some(added.part()),
            &set_op_with_remove("Float64", Vec::new(), vec![element(-0.0)]),
            b"remove",
            2,
            &|_| true,
        )
        .unwrap();
    assert_eq!(
        set.materialize(removed.part()),
        Some(NormalValue::Float64Array(Vec::new())),
        "a -0.0 remove addresses the added 0.0"
    );
}

/// Neither starting state names an operation, so merging two of them leaves
/// the starting state rather than an encoding with no winner.
#[test]
fn merging_two_starting_states_keeps_the_starting_state() {
    let set = crdt(CType::Set);
    let starting = crdt::stored::StoredField {
        name: "value".into(),
        kind: crdt::stored::ValueKind::Set,
        priority: 1,
        value: Vec::new(),
    };
    let mut state = starting.clone();
    set.merge(&mut state, starting).unwrap();
    assert!(state.value.is_empty(), "the starting state has no bytes");
    assert_eq!(set.materialize(state.part()), Some(NormalValue::Null));
}

/// A typed empty set is not the starting state: it has a kind and reads as an
/// empty array, in either merge order.
#[test]
fn a_typed_empty_set_keeps_its_type_beside_the_starting_state() {
    let field = field(FieldKind::string_array(), CType::Set);
    let set = crdt(CType::Set);
    let starting = crdt::stored::StoredField {
        name: "value".into(),
        kind: crdt::stored::ValueKind::Set,
        priority: 1,
        value: Vec::new(),
    };
    let typed = set
        .state(&field, 1, &NormalValue::StringArray(Vec::new()))
        .unwrap();

    let mut starting_then_typed = starting.clone();
    set.merge(&mut starting_then_typed, typed.clone()).unwrap();
    let mut typed_then_starting = typed;
    set.merge(&mut typed_then_starting, starting.clone())
        .unwrap();

    assert_eq!(starting_then_typed, typed_then_starting);
    assert_eq!(
        set.materialize(starting_then_typed.part()),
        Some(NormalValue::StringArray(Vec::new()))
    );

    // At differing priorities the typed set at 3 against the starting state at
    // 1 reaches both branches: the equal-bytes state rejects the lower
    // priority, and the other order applies the typed value.
    let high_typed = set
        .state(&field, 3, &NormalValue::StringArray(Vec::new()))
        .unwrap();
    let mut typed_over_starting = high_typed.clone();
    let rejected = set
        .merge(&mut typed_over_starting, starting.clone())
        .unwrap();
    let mut starting_over_typed = starting;
    let applied = set.merge(&mut starting_over_typed, high_typed).unwrap();

    assert_eq!(
        rejected,
        MergeResult::RejectedLowerPriority {
            current: 3,
            incoming: 1
        }
    );
    assert_eq!(applied, MergeResult::Applied);
    assert_eq!(typed_over_starting, starting_over_typed);
    assert_eq!(typed_over_starting.priority, 3);
    assert_eq!(
        set.materialize(typed_over_starting.part()),
        Some(NormalValue::StringArray(Vec::new()))
    );

    // The reverse priority assignment pins the same-bytes incoming-higher arm:
    // a starting state at 3 over a typed empty set at 1 keeps the typed bytes
    // and raises the priority.
    let low_typed = set
        .state(&field, 1, &NormalValue::StringArray(Vec::new()))
        .unwrap();
    let high_starting = crdt::stored::StoredField {
        name: "value".into(),
        kind: crdt::stored::ValueKind::Set,
        priority: 3,
        value: Vec::new(),
    };
    let mut low_typed_then_high_starting = low_typed.clone();
    let applied = set
        .merge(&mut low_typed_then_high_starting, high_starting.clone())
        .unwrap();
    let mut high_starting_then_low_typed = high_starting;
    let applied_other = set
        .merge(&mut high_starting_then_low_typed, low_typed)
        .unwrap();
    assert_eq!(applied, MergeResult::Applied);
    assert_eq!(applied_other, MergeResult::Applied);
    assert_eq!(
        low_typed_then_high_starting, high_starting_then_low_typed,
        "both orders keep the typed bytes at priority 3"
    );
    assert_eq!(low_typed_then_high_starting.priority, 3);
    assert_eq!(
        set.materialize(low_typed_then_high_starting.part()),
        Some(NormalValue::StringArray(Vec::new()))
    );
}
