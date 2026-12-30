use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "crdt, document";
const ANCHOR: &str = "crates/building-blocks/crdt/src/field/text.rs TextField / text_of / named_op / apply / block_data / diff / crates/building-blocks/document/src/value.rs validate_compatibility";
const CASES: &str = "crates/building-blocks/crdt/tests/integration/field_contract.rs text_rejects_non_string_sets_before_they_can_clear_text / text_sets_distinguish_strings_from_a_null_clear";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Native Text set payloads",
        name: "refuse / keep / clear",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "TextInput.refuse / TextInput.keep / TextInput.clear",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Native Text set payloads",
        name: "INV_Text",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_TextInput_{Green,Red_Accept,Red_Apply,Red_Edits,Red_Clear}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
