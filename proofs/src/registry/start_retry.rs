use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/config/mod.rs Config::load, Config::validate, Config::retry_schedule";
const CASES: &str = "crates/entry-points/cli/tests/integration/retry_config.rs start_validates_the_effective_retry_schedule";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "StartRetry",
        name: "replaced / file / invalid",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "StartRetry.replaced / StartRetry.file / StartRetry.invalid",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "StartRetry",
        name: "INV_Schedule",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_StartRetry_{Green,Red_Early,Red_Ignore,Red_Zero,Red_Empty,Red_Other}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
