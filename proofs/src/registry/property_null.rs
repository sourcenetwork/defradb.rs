use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document";
const ANCHOR: &str =
    "crates/building-blocks/document/src/document.rs Document::to_cbor / from_cbor";
const CASES: &str = "crates/building-blocks/document/tests/integration/document_tests.rs test_cbor_omits_null_json_property / test_cbor_preserves_nulls_inside_json_property";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Canonical null properties",
        name: "nullForms / nested / stable",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PropertyNull.nullForms / PropertyNull.nested / PropertyNull.stable",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Canonical null properties",
        name: "INV_Property",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PropertyNull_{Green,Red_Wrapped,Red_Nested,Red_Neighbor}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
