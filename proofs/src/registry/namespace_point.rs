use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/namespace.rs Namespace::point_key, Namespace::prefix_key, Namespace::scope";
const CASES: &str = "crates/engine/storage/tests/integration/namespace_tests.rs empty_point_keys_cannot_reach_the_namespace_byte";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Namespaced point operations validate the logical key",
        name: "empty / isolated / preserved",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "NamespacePoint.empty / NamespacePoint.isolated / NamespacePoint.preserved",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Namespaced point operations validate the logical key",
        name: "INV_Point",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_NamespacePoint_{Green,Red_Txn,Red_Retry,Red_Scoped,Red_Bounds}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
