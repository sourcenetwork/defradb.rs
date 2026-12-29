use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = "tools/integration-test/tests/testo/pg_compat/set_positions.rs set_columns_follow_each_select_list, set_equality_uses_the_whole_projected_row, invalid_set_inputs_fail_before_returning_rows";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/query_set_ops.rs bind_set_operation, common_type, translate_set_arm, read_set_arm, row_key, apply_set_op";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres set positions",
        name: "INV_Shape / INV_Header / INV_Error / INV_Rows",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgSetPositions_{Green,Red_Width,Red_Type,Red_Header,Red_Partial,Red_Names,Red_Copies,Red_Decimal,Red_Leak,Red_Local}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres set positions",
        name: "header / position / width / common_key / mixed_union / local_miss / unique_mem / no_copies / union_mem / intersect_mem / except_mem",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "PgSetPositions (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
