use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/process.rs report";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/missing_portal.rs missing_portals_and_statements_have_distinct_codes";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgMissingPortal",
        name: "distinct / cursor / statement",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgMissingPortal.distinct / PgMissingPortal.cursor / PgMissingPortal.statement",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgMissingPortal",
        name: "INV_ErrorTarget",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgMissingPortal_{Green,Red_Portal,Red_Statement,Red_Recovery}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
