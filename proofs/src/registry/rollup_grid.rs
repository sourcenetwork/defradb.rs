use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/downsample/plan.rs build_downsample_plan_with; crates/database/db/src/downsample/parse.rs parse_positive_interval_nanos; crates/database/db/src/downsample/aggregate.rs aggregate_samples_into_windows";
const CASE: &str = "tools/integration-test/tests/testo/downsample_windows.rs a_chained_interval_must_fit_whole_child_windows";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Whole child windows in chained downsample plans",
        name: "Whole child windows in chained downsample plans",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "RollupGrid.whole / boundaries / shorter",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Whole child windows in chained downsample plans",
        name: "INV_Grid",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_RollupGrid_{Green,Red_Short,Red_Remainder,Red_Equal,Red_Units,Red_Stop,Red_Publish,Red_Drop}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
