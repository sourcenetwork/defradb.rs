use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/mod.rs page_number";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/page_range.rs page_overflow_never_becomes_an_open_window; crates/database/pg-compat/src/bridge/tests.rs page_bounds_fit_a_signed_bigint_before_dispatch";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgPageRange",
        name: "exactSize / refuse / omitted",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgPageRange.exactSize / PgPageRange.refuse / PgPageRange.omitted",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgPageRange",
        name: "INV_Range",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgPageRange_{Green,Red_Join,Red_Offset,Red_Word,Red_Syntax,Red_Max,Red_Cast,Red_Late,Red_Zero}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
