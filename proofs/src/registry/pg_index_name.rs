use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/execute.rs execute_sql, register_index";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/index_name.rs named_index_replay_preserves_the_original_owner";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgIndexName",
        name: "replay / idempotent",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgIndexName.replay / PgIndexName.idempotent",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgIndexName",
        name: "INV_Index",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgIndexName_{Green,Red_Stale,Red_Table,Red_Definition,Red_Replace,Red_Omit,Red_Ignore,Red_Refuse}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
