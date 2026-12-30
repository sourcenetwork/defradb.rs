use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/connection.rs check_bind";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/portal_bind.rs named_portals_require_close_before_reuse; crates/database/pg-compat/src/wire/connection.rs duplicate_bind_keeps_the_original_portal_and_tally";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PortalRebind",
        name: "duplicate / closed / unnamed",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PortalRebind.duplicate / PortalRebind.closed / PortalRebind.unnamed",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PortalRebind",
        name: "INV_Bind",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PortalRebind_{Green,Red_Accept,Red_Closed,Red_Unnamed,Red_Code,Red_Replace,Red_Reset,Red_Reply,Red_Run}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
