use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/index/eq_iterator.rs build_indexed_fields; crates/engine/storage/src/index/in_iterator/mod.rs prefetch_all";
const CASES: &str = "crates/engine/storage/src/index/eq_iterator.rs exact_lookups_require_a_full_tuple_but_prefixes_do_not";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Exact index keys preserve every field",
        name: "complete / refused",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ExactArity.complete / ExactArity.refused",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Exact index keys preserve every field",
        name: "INV_Arity",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ExactArity_{Green,Red_Extra,Red_Short,Red_Unique,Red_Singleton}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
