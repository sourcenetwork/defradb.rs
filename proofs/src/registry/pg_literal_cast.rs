use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "crates/database/pg-compat/src/bridge/tests.rs literal_casts_check_the_target_before_the_destination; ",
    "tools/integration-test/tests/testo/pg_compat/casts.rs unsupported_casts_leave_scores_unchanged",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres literal casts",
        name: "INV_Bind",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/expr.rs typed_literal, preserves_literal",
        model_ref: "MC_PgLiteralCast_{Green,Red_Erase,Red_Sign,Red_Prefix}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres literal casts",
        name: "admits_exactly / refuses_conversion / never_rewrites",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/expr.rs preserves_literal",
        model_ref: "PgLiteralCast (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
