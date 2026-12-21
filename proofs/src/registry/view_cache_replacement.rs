use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db (#3684)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Materialized view cache replacement",
        name: "CompleteCache",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::build_view_cache; crates/database/views/src/build.rs run_view_query; crates/database/views/src/cache.rs replace_cache_rows",
        model_ref: "MC_ViewCacheReplacement_{Green,Red_SeparatePublication,Red_ClearOnFailure,Red_SkipValidation}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Materialized view cache replacement",
        name: "selected_keys / other_keys",
        axis: Lean,
        anchor: "crates/database/views/src/cache.rs replace_cache_rows",
        model_ref: "ViewCacheKeys (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
