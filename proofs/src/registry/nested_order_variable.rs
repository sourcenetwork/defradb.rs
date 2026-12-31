use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PARSER: &str = "crates/engine/query/src/query_parse/ordering.rs parse_order_value, parse_order_from_json, parse_order_condition";
const TESTS: &str = "tools/integration-test/tests/testo/query/one_to_many_to_one/order_variable.rs nested_order_variable_matches_literal, a_null_order_item_keeps_the_following_rating; crates/engine/query/src/query_parse/variable_tests.rs order_variable_keeps_the_literal_paths_and_precedence, order_variable_distinguishes_no_op_and_invalid_keys, aggregate_selector_variable_keeps_nested_order";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Nested order variables",
        name: "Resolved order paths and their precedence match literal keys",
        axis: Axis::Lean,
        anchor: PARSER,
        model_ref: "NestedOrderVariable.path / precedence",
        tiers: &[Tier::Behavioral],
        bound_by: TESTS,
    },
    Property {
        family: "Nested order variables",
        name: "INV_Order",
        axis: Axis::Tla,
        anchor: PARSER,
        model_ref:
            "MC_NestedOrderVariable_{Green,Red_Drop,Red_Reverse,Red_Alias,Red_IgnoreTie,Red_Literal,Red_Selector,Red_Direction,Red_Null,Red_NullItem,Red_LiteralNull,Red_Empty,Red_Wide,Red_NestedWide,Red_BadDirection,Red_NonObject}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: TESTS,
    },
];
