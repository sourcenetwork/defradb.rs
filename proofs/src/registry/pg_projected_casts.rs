use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const PLAN: &str = "crates/database/pg-compat/src/bridge/expr.rs translate_projection; crates/database/pg-compat/src/encode.rs projection_schema; crates/database/pg-compat/src/encode/projected_cast.rs integer_value; crates/database/pg-compat/src/handler/mod.rs DefraQueryHandler::handle_query_single";
const CASE: &str = "tools/integration-test/tests/testo/pg_compat/projected_casts.rs projected_casts_keep_their_type_and_checked_value";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Checked simple column projections",
        name: "checked / half_even / boundaries",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "PgProjectedCasts.checked / half_even / boundaries",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Checked simple column projections",
        name: "INV_Cast",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_PgProjectedCasts_{Green,Red_Stall,Red_SkipRead,Red_Accept,Red_Set,Red_OldType,Red_Early,Red_Tie,Red_Widen,Red_Upper,Red_Lower,Red_Null,Red_Strip,Red_Before}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
