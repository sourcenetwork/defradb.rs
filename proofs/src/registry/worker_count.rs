use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str =
    "crates/entry-points/cli/src/config/workers.rs deserialize_count / pool_config";
const CASES: &str = "crates/entry-points/cli/tests/integration/config_tests.rs worker_count_from_config_selects_the_pool_size / invalid_worker_counts_in_config_are_refused";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Numeric worker counts",
        name: "same / accepted / refuse / omitted",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "WorkerCount.same / WorkerCount.accepted / WorkerCount.refuse / WorkerCount.omitted",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Numeric worker counts",
        name: "INV_Count",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_WorkerCount_{Green,Red_Text,Red_Fallback,Red_Truncate,Red_Range}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
