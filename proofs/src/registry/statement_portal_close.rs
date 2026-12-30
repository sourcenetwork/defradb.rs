use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/connection.rs remember_binding, forget_binding, clear_bindings, close_statement_portals; crates/database/pg-compat/src/wire/process.rs dispatch";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/statement_close.rs closing_a_statement_retires_only_its_own_portals";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "StatementPortalClose",
        name: "retired / retained / missing",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "StatementPortalClose.retired / StatementPortalClose.retained / StatementPortalClose.missing",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "StatementPortalClose",
        name: "INV_Close",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_StatementPortalClose_{Green,Red_Skip,Red_All,Red_Name,Red_First,Red_Unnamed,Red_Stale,Red_Count}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
