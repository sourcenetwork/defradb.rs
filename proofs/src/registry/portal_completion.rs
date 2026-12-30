use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/protocol.rs on_execute";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/portal_completion.rs executing_a_finished_portal_cannot_repeat_rows_or_writes";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PortalCompletion",
        name: "once / terminal",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PortalCompletion.once / PortalCompletion.terminal",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PortalCompletion",
        name: "INV_Once",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PortalCompletion_{Green,Red_Read,Red_Write,Red_Limited,Red_Stop,Red_Rebind,Red_Tag}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
