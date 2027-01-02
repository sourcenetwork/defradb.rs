use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/commands/client/mod.rs definition_input";
const CASES: &str = "crates/entry-points/cli/tests/integration/definition_input.rs a_positional_dash_reads_one_definition_from_stdin";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DefinitionInput",
        name: "once / conflict",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "DefinitionInput.once / DefinitionInput.conflict",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "DefinitionInput",
        name: "INV_Input",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_DefinitionInput_{Green,Red_Twice,Red_Path,Red_Add,Red_Set,Red_Patch,Red_Migration}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
