use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, defra-http, defra-node, cli, ffi";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A node in either mode, every way in, any client flag: the
        // development-only operations are served exactly in development
        // mode, the same through every way in, and inline lens bytes always.
        family: "Node development gate",
        name: "INV_RefusedOutOfDevelopment / INV_ServedInDevelopment / INV_SameAnswerEverywhere / INV_InlineBytesServed / INV_NoPurgeWithoutHandler: the database's one development check answers every way in alike, a purge also needs a registered handler, and a lens of inline bytes is never refused",
        axis: Tla,
        anchor: "crates/database/db/src/database/development.rs require_development; crates/database/db/src/backup/dump.rs print_dump; crates/entry-points/defra-node/src/purge.rs PurgeGate; crates/entry-points/defra-node/src/node_builder.rs with_purge_handler; crates/database/db/src/backup/export.rs export_database_as; crates/database/db/src/backup/import.rs import_database_as; crates/database/db/src/definition/migration/committed_lenses.rs prepare_lens; crates/database/db/src/nac/mod.rs purge; crates/entry-points/defra-node/src/node_acp.rs create_nac_manager",
        model_ref: "MC_NodeDevelopmentGate_{Green,Red_SurfaceSkipsGate,Red_SurfaceOwnFlag,Red_GateInlineBytes,Red_PurgeWithoutHandler}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Node development gate",
        name: "served_iff_development / same_answer_everywhere / inline_bytes_always_taken / a_path_is_refused_out_of_development / refusal_is_forbidden / nac_follows_the_node / no_nac_purge_out_of_development: one check on the node's option decides, a purge needs a handler, lens paths only, 403 over HTTP, and NAC follows the node",
        axis: Lean,
        anchor: "crates/database/db/src/database/development.rs DevelopmentOperation, require_development; crates/database/db/src/definition/migration/committed_lenses.rs prepare_lens; crates/surfaces/http/src/error.rs http_status_from_db_error; crates/entry-points/defra-node/src/node_acp.rs create_nac_manager; crates/database/db/src/nac/mod.rs purge",
        model_ref: "NodeDevelopmentGate (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
