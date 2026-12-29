use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "storage";

const WITNESS: &str = "tools/integration-test/tests/testo/index/composite_range_end.rs the_last_age_includes_every_rank";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Composite range end",
        name: "INV_Matches",
        axis: Tla,
        anchor: "crates/engine/storage/src/index/range_iterator.rs RangeIterator::new_range",
        model_ref: "CompositeRangeEnd.tla; MC_CompositeRangeEnd_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
    Property {
        family: "Composite range end",
        name: "every_tail / sentinel_loses_null",
        axis: Lean,
        anchor: "crates/engine/storage/src/index/range_iterator.rs prefix_successor, RangeIterator::new_range",
        model_ref: "CompositeRangeEnd (lake build)",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
];
