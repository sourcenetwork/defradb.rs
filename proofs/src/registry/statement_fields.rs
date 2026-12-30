use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str =
    "crates/database/pg-compat/src/handler/protocol.rs on_describe, do_describe_statement";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/statement_fields.rs parameter_types_do_not_create_result_columns";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "StatementFields",
        name: "command / returning",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "StatementFields.command / StatementFields.returning",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "StatementFields",
        name: "INV_Shape",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_StatementFields_{Green,Red_Input,Red_Drop,Red_Portal,Red_Skip,Red_Hide}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
