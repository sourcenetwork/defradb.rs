use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, datastore, defra-http, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Live storage stats",
        name: "Authorized / OneSnapshot",
        axis: Tla,
        anchor: "crates/database/db/src/database/storage_stats.rs storage_stats_as, collect; crates/surfaces/http/src/handlers/storage_stats.rs get",
        model_ref: "MC_LiveStorageStats_{Green,Red_Authorize,Red_Snapshot,Red_StaleGrant}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/node/storage_stats.rs a_running_node_reports_committed_storage, storage_stats_requires_bypass_dac_under_nac",
    },
    Property {
        family: "Live storage stats",
        name: "Abstract report and option model: history_opt_in / same_counts / default_off / cli_round_trip",
        axis: Lean,
        anchor: "crates/database/db/src/database/storage_stats.rs FieldStats, collect; crates/surfaces/http/src/handlers/storage_stats.rs get; crates/entry-points/cli/src/commands/client/http_client/storage.rs storage_stats",
        model_ref: "LiveStorageStats (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
