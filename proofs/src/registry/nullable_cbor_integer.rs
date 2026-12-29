use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document, crdt, integration-test";
const PLAN: &str = "crates/building-blocks/document/src/encoding_cbor.rs cbor_to_normal_value, normal_value_to_cbor; crates/building-blocks/crdt/src/stored.rs Part::materialize_for";
const CASE: &str = "tools/integration-test/tests/testo/mutation/add/field_kinds/nullable_cbor.rs nullable_integers_keep_their_wire_values; crates/building-blocks/crdt/tests/integration/field_contract.rs a_legacy_null_leading_integer_list_still_reads_as_declared_floats, lww_legacy_arrays_remain_readable_when_the_declared_kind_does_not_fit";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Keep nullable integer CBOR values exact",
        name: "Keep nullable integer CBOR values exact",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "NullableCborInteger.exact / declared",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Keep nullable integer CBOR values exact",
        name: "INV_Integer",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref:
            "MC_NullableCborInteger_{Green,Red_First,Red_Mixed,Red_Empty,Red_Drop,Red_Round,Red_Json}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
