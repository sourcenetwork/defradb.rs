use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/process.rs dispatch";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/portal_sync.rs sync_preserves_the_next_row_and_the_returning_count, close_and_transaction_end_release_suspended_portals";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PortalSync",
        name: "resume / release",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PortalSync.resume / PortalSync.release",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PortalSync",
        name: "INV_Resume",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PortalSync_{Green,Red_Drop,Red_Restart,Red_Reset,Red_Idle,Red_Close,Red_Commit,Red_Rollback}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
