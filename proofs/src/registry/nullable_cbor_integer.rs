use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document, crdt, db, integration-test";
const PLAN: &str = "crates/building-blocks/document/src/encoding_cbor.rs cbor_to_normal_value, normal_value_to_cbor, cbor_to_register_value; crates/building-blocks/crdt/src/stored.rs Part::materialize_for; crates/building-blocks/crdt/src/field/lww.rs LwwField::materialize; crates/database/db/src/merge/merge_handler/field_state.rs DbMergeHandler::reseed_from_document";
const CASE: &str = concat!(
    "tools/integration-test/tests/testo/mutation/add/field_kinds/nullable_cbor.rs nullable_integers_keep_their_wire_values; ",
    "crates/building-blocks/document/tests/integration/float32_tests.rs setting_a_null_first_cbor_integer_list_uses_the_declared_float_width; ",
    "crates/building-blocks/crdt/tests/integration/field_contract.rs a_legacy_null_leading_integer_list_still_reads_as_declared_floats, lww_legacy_arrays_remain_readable_when_the_declared_kind_does_not_fit, untyped_replay_preserves_the_legacy_vote_without_rounding_large_integers; ",
    "crates/database/db/tests/merge/merge_handler_tests.rs a_whole_cbor_null_first_int_list_keeps_its_local_vote",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Keep nullable integer CBOR values exact",
        name: "Keep nullable integer CBOR values exact",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "NullableCborInteger.exact / declared / sameVote / partVote",
        tiers: &[Tier::Boundary],
        bound_by: CASE,
    },
    Property {
        family: "Keep nullable integer CBOR values exact",
        name: "INV_Integer",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref:
            "MC_NullableCborInteger_{Green,Red_First,Red_Mixed,Red_Empty,Red_Drop,Red_Round,Red_Json,Red_Vote,Red_Seed,Red_Part,Red_Kind}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: CASE,
    },
];
