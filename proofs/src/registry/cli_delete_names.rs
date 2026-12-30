use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/commands/client/collection/mod.rs CollectionDeleteArgs, CollectionArgs::execute";
const CASES: &str = "crates/entry-points/cli/tests/integration/collection_delete_names.rs delete_accepts_flag_names_and_the_positional_form, delete_rejects_missing_or_mixed_name_sources";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CliDeleteNames",
        name: "flags / mixed / missing",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CliDeleteNames.flags / CliDeleteNames.mixed / CliDeleteNames.missing",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CliDeleteNames",
        name: "INV_Names",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_CliDeleteNames_{Green,Red_Ignore,Red_Mixed,Red_Empty,Red_Split,Red_Mode}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
