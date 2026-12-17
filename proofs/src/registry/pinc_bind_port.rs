use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "cli, defra-node, ffi";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The pinc port a node binds: a named port always wins; with none,
        // `defradb start` binds Go's 9171 and an embedder a port the OS picks.
        family: "Pinc bind port",
        name: "PincBindPort.named_wins / named_go_port_kept / named_zero_kept / cli_omitted / embedder_omitted: a named port, 9171 and 0 included, is bound as named; an unnamed one is 9171 under `defradb start` and 0 under an embedder",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/config/sections.rs NetConfig::pinc_bind, NetConfig::DEFAULT_PINC_PORT; crates/entry-points/defra-node/src/config.rs PincConfig::bind; crates/entry-points/ffi/src/node/transport.rs pinc",
        model_ref: "PincBindPort (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/cli/tests/integration/config_sections_tests.rs test_net_config_defaults; crates/entry-points/ffi/src/node/transport.rs the_default_binds_loopback_on_a_port_the_os_picks; tools/integration-test/tests/testo/net/pinc_bind.rs a_cli_node_restarted_on_the_default_port_is_reached_by_its_replicator, a_node_that_names_no_bind_binds_loopback",
    },
];
