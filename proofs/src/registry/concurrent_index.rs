use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/execute.rs execute_sql";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/catalog/concurrent_index.rs concurrent_index_refusal_leaves_no_catalog_entry";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ConcurrentIndex",
        name: "refused / distinct / reusable",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ConcurrentIndex.refused / ConcurrentIndex.distinct / ConcurrentIndex.reusable",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ConcurrentIndex",
        name: "INV_Index",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ConcurrentIndex_{Green,Red_Accept,Red_Active,Red_Idle,Red_Failed,Red_Record,Red_Continue,Red_Erase,Red_Reuse}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
