use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const PLAN: &str = "crates/database/pg-compat/src/bridge/expr.rs JsonInputs::value, JsonInputs::into_variables, JsonInputs::variables; crates/database/pg-compat/src/bridge/dml.rs translate_insert, translate_update, translate_upsert; crates/database/pg-compat/src/handler/execute.rs DefraQueryHandler::translate_sql, DefraQueryHandler::run_upsert_rows; crates/database/pg-compat/src/handler/mod.rs DefraQueryHandler::handle_mutation_single";
const CASE: &str = "tools/integration-test/tests/testo/pg_compat/json_input.rs writes_store_json_values_not_their_source_text";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SQL JSON input",
        name: "SQL JSON input",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "PgJsonInput.decode_once / reject_batch",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "SQL JSON input",
        name: "INV_Write",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_PgJsonInput_{Green,Red_Insert,Red_Update,Red_ConflictInsert,Red_ConflictUpdate,Red_Bound,Red_Object,Red_Array,Red_String,Red_Number,Red_Null,Red_Bool,Red_State,Red_Prefix,Red_Text,Red_Snapshot,Red_Alias,Red_Check,Red_Accept,Red_Stuck}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
