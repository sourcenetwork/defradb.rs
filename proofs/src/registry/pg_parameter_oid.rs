use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/process.rs dispatch";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/parameter_oid.rs parse_distinguishes_unknown_and_unspecified_parameter_types";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgParameterOid",
        name: "accepted / first_bad / later_bad",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgParameterOid.accepted / PgParameterOid.first_bad / PgParameterOid.later_bad",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgParameterOid",
        name: "INV_DeclaredType",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgParameterOid_{Green,Red_Zero,Red_Known,Red_Unknown,Red_Skip,Red_Store,Red_Lose}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
