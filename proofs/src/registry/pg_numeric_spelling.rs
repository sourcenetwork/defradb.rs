use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/expr.rs write, write_number";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/numeric_spelling.rs equivalent_numeric_spellings_select_the_same_rows";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgNumericSpelling",
        name: "padded / preserved",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgNumericSpelling.padded / PgNumericSpelling.preserved",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgNumericSpelling",
        name: "INV_Spelling",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgNumericSpelling_{Green,Red_Pad,Red_Sign,Red_Round,Red_Zero,Red_Nine,Red_Whole,Red_Frac,Red_Text}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
