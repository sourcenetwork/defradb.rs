use crdt::field::testing::check_field_crdt;
use crdt::{Crdts, FieldCrdt, FieldCrdtError};
use defra_core::block::CrdtDelta;
use defra_core::block_delta::{
    CounterDeltaPayload, LwwDeltaPayload, SetDeltaPayload, TextDeltaPayload,
};
use document::{FieldOp, NormalValue};
use proptest::prelude::*;
use schema::{CType, FieldDescription, FieldKind};

fn field(kind: FieldKind, ctype: CType) -> FieldDescription {
    FieldDescription::new("1", "value", kind, ctype)
}

fn crdt(ctype: CType) -> &'static dyn FieldCrdt {
    crdt::field::native(ctype).unwrap()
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
            .block_data(&NormalValue::Null, None)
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
        .block_data(&NormalValue::Null, Some(&FieldOp::Set(NormalValue::Null)))
        .unwrap()
        .unwrap();
    assert_eq!(nil, [0xf6]);
    let block = |id: u8, parents: &[u8], data: &[u8]| crdt::CausalBlock {
        id: vec![id],
        parents: parents.iter().map(|parent| vec![*parent]).collect(),
        op: causal.block_op(&text, data).unwrap(),
    };
    let typed = crdt
        .block_data(&NormalValue::String("ab".into()), None)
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

/// An operation header can name the field's kind while its elements have
/// another; such an operation is refused before it lands.
#[test]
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
    assert!(
        error.to_string().contains("wrong type"),
        "a mismatched element is refused, got {error}"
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
    set.merge(&mut typed_then_starting, starting).unwrap();

    assert_eq!(starting_then_typed, typed_then_starting);
    assert_eq!(
        set.materialize(starting_then_typed.part()),
        Some(NormalValue::StringArray(Vec::new()))
    );
}
