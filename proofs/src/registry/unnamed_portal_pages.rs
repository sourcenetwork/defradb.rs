use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/conflict_target/paging.rs ",
    "unnamed_pages_resume_until_replaced_or_closed, ",
    "paging_limits_refuse_before_execution_and_release_slots",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "UnnamedPortalPages",
        name: "resume / finish",
        axis: Axis::Lean,
        anchor: "crates/database/pg-compat/src/wire/connection.rs begin_execute, end_execute",
        model_ref: "UnnamedPortalPages.resume / UnnamedPortalPages.finish",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "UnnamedPortalPages",
        name: "INV_Pages",
        axis: Axis::Tla,
        anchor: concat!(
            "crates/database/pg-compat/src/wire/connection.rs begin_execute, end_execute, ",
            "named_page, forget_page, clear_pages; ",
            "crates/database/pg-compat/src/wire/process.rs dispatch, run",
        ),
        model_ref: "MC_UnnamedPortalPages_{Green,Red_Drop,Red_Budget,Red_Count,Red_Restart,Red_Repeat,Red_Bind,Red_Carry,Red_Close,Red_End,Red_Simple,Red_Empty}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
