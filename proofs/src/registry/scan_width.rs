use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/index/range_iterator.rs RangeIterator::new_prefix_with, RangeIterator::new_range, check_width";
const CASES: &str = "crates/engine/storage/src/index/range_iterator_tests.rs scan_bounds_need_a_remaining_index_field";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ScanWidth",
        name: "prefix_fits / bound_fits / exact / both",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "ScanWidth.prefix_fits / ScanWidth.bound_fits / ScanWidth.exact / ScanWidth.both",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ScanWidth",
        name: "INV_Width",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ScanWidth_{Green,Red_Wide,Red_Upper,Red_Lower,Red_Exact,Red_Double}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
