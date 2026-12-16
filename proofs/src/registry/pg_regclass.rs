use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres regclass lookup",
        name: "INV_Original",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/mod.rs extract_regclass_table",
        model_ref: "MC_PgRegclass_{Green,Red_Fold,Red_Decoy}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Postgres regclass lookup",
        name: "first_marker / keeps_prefix",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/mod.rs extract_regclass_table",
        model_ref: "PgRegclass (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
