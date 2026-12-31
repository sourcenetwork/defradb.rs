use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/cli.rs global_precedence, Cli";
const CASES: &str = "crates/entry-points/cli/tests/integration/cli_surface_tests.rs the_last_global_value_wins_across_command_levels, global_precedence_preserves_lists_and_local_conflicts";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "GlobalOptionOrder",
        name: "placement / fallback",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "GlobalOptionOrder.placement / GlobalOptionOrder.fallback",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "GlobalOptionOrder",
        name: "INV_Global",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_GlobalOptionOrder_{Green,Red_Before,Red_Split,Red_After,Red_First,Red_Default,Red_Env,Red_Local,Red_List}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
