use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/encoding/varint/decode.rs decode_varint_ascending / decode_varint_descending / decode_uvarint_ascending";
const CASES: &str = "crates/engine/storage/tests/integration/encoding_property_tests.rs test_uvarint_ascending_rejects_markers_below_zero / test_varint_rejects_oversized_negative_markers / test_integer_marker_boundaries_and_truncation / test_integer_extrema_preserve_key_suffix";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Integer key marker domain",
        name: "bounded / lower / unsigned",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "IntegerMarker.bounded / IntegerMarker.lower / IntegerMarker.unsigned",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Integer key marker domain",
        name: "INV_Marker",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_IntegerMarker_{Green,Red_Wrap,Red_Wide,Red_Short}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
