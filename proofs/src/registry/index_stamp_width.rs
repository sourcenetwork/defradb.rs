use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/backends/regolith/rewrite/mod.rs inspect, check_read_only, settle";
const CASES: &str = "crates/engine/storage/src/backends/regolith/rewrite/tests.rs unsupported_index_stamp_widths_are_refused";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "IndexStampWidth",
        name: "unknown / absent / supported",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "IndexStampWidth.unknown / IndexStampWidth.absent / IndexStampWidth.supported",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "IndexStampWidth",
        name: "INV_Format",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_IndexStampWidth_{Green,Red_Width,Red_Probe,Red_Plain,Red_Legacy,Red_Expose,Red_Rewrite}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
