use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/ddl.rs translate_create_table";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/character_width.rs bounded_and_padded_text_cannot_become_unrestricted";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgCharacterWidth",
        name: "refuse / forms",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgCharacterWidth.refuse / PgCharacterWidth.forms",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgCharacterWidth",
        name: "INV_Width",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgCharacterWidth_{Green,Red_Varchar,Red_Varying,Red_Long,Red_Char,Red_Character,Red_Default,Red_First,Red_Leak,Red_Unbounded}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
