use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str =
    "crates/entry-points/cli/src/commands/client/view.rs ViewAddArgs / ViewAddArgs::execute";
const CASES: &str = "tools/integration-test/tests/testo/node/client_url.rs view_add_refuses_competing_sources_before_io / view_add_accepts_a_file_for_either_component";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CLI view definition sources",
        name: "queryConflict / schemaConflict / mixed",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ViewSources.queryConflict / ViewSources.schemaConflict / ViewSources.mixed",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CLI view definition sources",
        name: "INV_Sources",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ViewSources_{Green,Red_Query,Red_Schema}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
