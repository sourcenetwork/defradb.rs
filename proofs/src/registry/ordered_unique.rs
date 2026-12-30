use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "schema";
const ANCHOR: &str = "crates/foundation/schema/src/index.rs IndexDescription::as_unique / normalized / resolved_unique";
const CASES: &str = "crates/foundation/schema/tests/integration/index_kind_tests.rs uniqueness_survives_either_order_of_normalization / non_ordered_indexes_ignore_a_uniqueness_request";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Ordered index builder uniqueness",
        name: "order / repeatRequest / ordered",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "OrderedUnique.order / OrderedUnique.repeatRequest / OrderedUnique.ordered",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Ordered index builder uniqueness",
        name: "INV_Unique",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_OrderedUnique_{Green,Red_Kind,Red_Other}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
