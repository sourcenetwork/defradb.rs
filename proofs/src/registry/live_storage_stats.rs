use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, defra-http, cli";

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
    Property {
        family: "Live storage statistics",
        name: "version_counts_preserve_totals / version_counts_follow_option / combined_version_counts",
        axis: Lean,
        anchor: "crates/database/db/src/database/storage_stats.rs collect, ByteCounts::record; crates/surfaces/http/src/handlers/storage_stats.rs get",
        model_ref: "LiveStorageStats (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
