use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/process.rs portal_key, dispatch";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/portal_names.rs named_and_unnamed_portals_are_independent";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PortalNames",
        name: "separate / unique",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PortalNames.separate / PortalNames.unique",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PortalNames",
        name: "INV_Names",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PortalNames_{Green,Red_Bind,Red_Describe,Red_Close,Red_Execute}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
