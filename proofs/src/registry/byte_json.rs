use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document";
const ANCHOR: &str =
    "crates/building-blocks/document/src/encoding.rs normal_value_to_json / bytes_to_json";
const CASES: &str = "crates/building-blocks/document/tests/integration/encoding_tests.rs raw_bytes_render_as_hex_at_every_list_position";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Raw byte JSON values",
        name: "present / absent / positions / empty",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ByteJson.present / ByteJson.absent / ByteJson.positions / ByteJson.empty",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Raw byte JSON values",
        name: "INV_Bytes",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ByteJson_{Green,Red_Numbers,Red_Collapse,Red_Filter,Red_String}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
