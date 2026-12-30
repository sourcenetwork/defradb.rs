use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/query_aggregate.rs encode_grouped_response, evaluate_having, evaluate_single_having";
const CASES: &str = "crates/database/pg-compat/src/handler/query_aggregate.rs having_keeps_only_true_groups_and_preserves_aggregate_nulls";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HavingNull",
        name: "conjunction / disjunction / dropped",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "HavingNull.conjunction / HavingNull.disjunction / HavingNull.dropped",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HavingNull",
        name: "INV_Truth",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HavingNull_{Green,Red_Absent,Red_Text,Red_Zero,Red_And,Red_Or,Red_Cell}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
