use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/query_aggregate.rs handle_aggregate, scalar_result_type, encode_aggregate_response";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/scalar_type.rs float_aggregate_types_do_not_follow_the_rendered_value";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgScalarType",
        name: "stable / count / average",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgScalarType.stable / PgScalarType.count / PgScalarType.average",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgScalarType",
        name: "INV_Type",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgScalarType_{Green,Red_Whole,Red_Empty,Red_Null,Red_Count,Red_Average,Red_Integer,Red_Live,Red_Encode}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
