use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const ANCHOR: &str = "crates/database/pg-compat/src/bridge/dml.rs translate_query";
const WITNESS: &str = "tools/integration-test/tests/testo/pg_compat/limit_zero.rs zero_limit_preserves_the_projection";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres single-table SELECT limit",
        name: "INV_Page",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "PgSelectLimit.tla; MC_PgSelectLimit_{Green,Red_Forward,Red_Outer}.cfg",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
    Property {
        family: "Postgres single-table SELECT limit",
        name: "page_eq / outer_zero",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "PgSelectLimit (lake build)",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
];
