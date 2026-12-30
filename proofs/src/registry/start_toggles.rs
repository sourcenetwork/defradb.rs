use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/commands/start/mod.rs StartArgs / StartArgs::apply_to_config / crates/entry-points/cli/src/cli.rs bool_value_parser";
const CASES: &str =
    "tools/integration-test/tests/testo/node/start_toggles.rs start_toggles_accept_shell_booleans";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CLI start shell booleans",
        name: "omitted / explicitValue / flagSyntax",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "StartToggles.omitted / StartToggles.explicitValue / StartToggles.flagSyntax",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CLI start shell booleans",
        name: "INV_Toggle",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_StartToggles_{Green,Red_Rest,Red_Relay}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
