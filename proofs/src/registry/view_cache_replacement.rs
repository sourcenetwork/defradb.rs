use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db (#3684)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Materialized view cache replacement",
        name: "CompleteCache",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::build_view_cache; crates/database/db/src/view/cache_replace.rs ReplaceViewCache",
        model_ref: "MC_ViewCacheReplacement_{Green,Red_SeparatePublication,Red_ClearOnFailure,Red_SkipValidation}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Materialized view cache replacement",
        name: "selected_rows / other_rows / selected_keys / other_keys",
        axis: Lean,
        anchor: "crates/database/db/src/view/cache_replace.rs ReplaceViewCache",
        model_ref: "ViewCacheReplacement (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
