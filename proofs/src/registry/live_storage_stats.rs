use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Live storage statistics",
        name: "OneSnapshot",
        axis: Tla,
        anchor: "crates/database/db/src/database/storage_stats.rs storage_stats, collect",
        model_ref: "MC_LiveStorageStats_{Green,Red_FreshEntries}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
