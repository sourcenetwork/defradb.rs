use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "crdt";
const ANCHOR: &str =
    "crates/building-blocks/crdt/src/field/text.rs TextField::encode / decode / block_data";
const CASES: &str = "crates/building-blocks/crdt/tests/integration/field_contract.rs text_codec_keeps_null_distinct_from_empty_text";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Text field null encoding",
        name: "roundtrip / distinct / omission",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "TextNull.roundtrip / TextNull.distinct / TextNull.omission",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Text field null encoding",
        name: "INV_Text",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_TextNull_{Green,Red_Nil,Red_Empty,Red_Omit}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
