use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens-host";
const ANCHOR: &str = "tools/lens-host/src/main.rs HostConfig, run";
const CASES: &str =
    "tools/lens-host/tests/config.rs the_host_never_runs_an_unrecognized_list_as_identity";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LensHostConfig",
        name: "refusal / empty / modules",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LensHostConfig.refusal / LensHostConfig.empty / LensHostConfig.modules",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LensHostConfig",
        name: "INV_Host",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LensHostConfig_{Green,Red_Ignore,Red_Mixed,Red_Null,Red_Skip,Red_Lower,Red_Singular}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
