use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/index/eq_iterator.rs seek; crates/engine/storage/src/index/range_iterator.rs seek";
const CASES: &str = "crates/engine/storage/src/index/range_iterator_tests.rs seek_repositions_an_exhausted_scan_but_not_a_closed_one";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Index scans may seek after exhaustion",
        name: "resume / retry / terminal",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "SeekAgain.resume / SeekAgain.retry / SeekAgain.terminal",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Index scans may seek after exhaustion",
        name: "INV_Seek",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_SeekAgain_{Green,Red_Closed,Red_Exact,Red_Range,Red_Miss,Red_Stale,Red_Reverse}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
