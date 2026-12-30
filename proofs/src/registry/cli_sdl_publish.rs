use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/commands/sdl.rs SdlGenerateArgs::write_output";
const CASES: &str = "crates/entry-points/cli/tests/unit/sdl_publish.rs only_one_new_schema_can_claim_the_output, an_existing_schema_needs_explicit_replacement";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CliSdlPublish",
        name: "first / second / replace",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CliSdlPublish.first / CliSdlPublish.second / CliSdlPublish.replace",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CliSdlPublish",
        name: "INV_Claim",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CliSdlPublish_{Green,Red_Truncate,Red_Stale,Red_Silent,Red_Deny}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
