use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/cascade.rs deleting_two_parents_removes_both_families, ",
    "a_cyclic_cascade_preserves_the_requested_delete, a_cascade_does_not_follow_a_reference_of_a_dropped_table, ",
    "composite_cascades_do_not_install_partial_references, a_json_object_key_refuses_the_delete; ",
    "tools/integration-test/tests/testo/pg_compat/prepared.rs delete_refuses_unrepresentable_integer_filters; ",
    "crates/database/pg-compat/tests/wire.rs cascade_commit_conflict_is_reported_without_retry, a_cascade_whose_child_delete_fails_fails_the_statement_and_rolls_it_back, a_failed_cascade_aborts_or_keeps_open_the_transaction_it_runs_in; ",
    "crates/database/pg-compat/src/handler/cascade.rs every_distinct_non_null_parent_key_is_followed",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres cascade parents",
        name: "INV_Every / INV_Only / INV_Descend / INV_Atomic",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/cascade.rs delete_tree, handle_delete_with_cascade, cascade_children, follow_rows",
        model_ref: "MC_PgCascadeParents_{Green,Red_First,Red_All,Red_Stop,Red_Partial}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres cascade parents",
        name: "exactly_removed / later_parent / numeric_is_not_text / no_partial_reference",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/cascade.rs follow_rows; crates/database/pg-compat/src/bridge/dml.rs translate_delete; crates/database/pg-compat/src/bridge/mod.rs DeleteSelector::variables; crates/database/pg-compat/src/bridge/expr.rs bind_where; crates/database/pg-compat/src/bridge/ddl.rs cascade_action",
        model_ref: "PgCascadeParents (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
