use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "schema";
const ANCHOR: &str = "crates/foundation/schema/src/ctype.rs deserialize / from_u8";
const CASES: &str = concat!(
    "crates/foundation/schema/src/ctype.rs numeric_codes_keep_every_byte_including_unknown_types, ",
    "a_crdt_code_cannot_wrap_into_a_different_field_type; ",
    "tools/integration-test/tests/testo/collection_version/crdt_byte.rs a_patch_cannot_wrap_a_crdt_code",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Numeric CRDT byte decoding",
        name: "keep / refuse / noAlias",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CTypeByte.keep / CTypeByte.refuse / CTypeByte.noAlias",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Numeric CRDT byte decoding",
        name: "INV_Byte",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CTypeByte_{Green,Red_Wrap,Red_Unknown,Red_Limit}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
