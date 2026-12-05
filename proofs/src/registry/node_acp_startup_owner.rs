use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, defra-node, ffi, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Restarts on one store, each naming an owner or none: the first
        // setup's owner stays, NAC is never set up owned by nobody, and an
        // ignored owner is warned about.
        family: "Node ACP startup owner",
        name: "INV_OwnerIsFirst / INV_SetUpHasOwner / INV_OtherOwnerWarned: the node ACP owner is set only by the first setup, never left empty, and a restart naming another is warned about",
        axis: Tla,
        anchor: "crates/database/db/src/nac/mod.rs initialize, warn_on_another_owner; crates/entry-points/cli/src/commands/start/server_acp.rs setup_nac_manager",
        model_ref: "MC_NodeAcpStartupOwner_{Green,Red_RestartOverwrites,Red_EnableWithoutOwner,Red_Silent}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Node ACP startup owner",
        name: "builder_owner_enables / named_owner_wins / enabled_never_unowned / ffi_owner_enables / ffi_zero_is_off / cli_owner_enables / cli_owner_over_identity / default_is_off: every entry point maps a named owner to NAC on, owned by it, and development off unless asked",
        axis: Lean,
        anchor: "crates/entry-points/defra-node/src/assemble.rs nac_owner; crates/entry-points/defra-node/src/node_builder.rs with_node_acp_owner, with_development; crates/entry-points/ffi/src/node/options.rs read; crates/entry-points/cli/src/config/sections.rs node_enabled_at_start, node_owner_did",
        model_ref: "NodeAcpStartupOptions (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
