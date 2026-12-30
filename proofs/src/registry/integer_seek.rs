use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query";
const ANCHOR: &str = "crates/engine/query/src/planner/index_selection/values.rs equality_key / crates/engine/query/src/planner/index_selection/filter_to_scan.rs filter_to_index_scan / suffix_eq_values";
const CASES: &str = "crates/database/db/tests/read/index_integer_equality.rs integer_equality_keeps_every_matching_row / integer_equality_respects_signed_limits";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Integer equality index candidates",
        name: "complete / sound / member",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "IntegerSeek.complete / IntegerSeek.sound / IntegerSeek.member",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Integer equality index candidates",
        name: "INV_Seek",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_IntegerSeek_{Green,Red_Tag,Red_Truncate,Red_Clamp}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
