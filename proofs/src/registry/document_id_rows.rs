use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query";
const ANCHOR: &str = "crates/engine/query/src/documents/response.rs doc_ids, one; crates/engine/query/src/documents/mod.rs take_row_ids; crates/engine/query/src/rest/operations.rs extract_doc_ids";
const CASES: &str = "crates/engine/query/src/documents/tests.rs mutation_ids_require_every_row; crates/engine/query/src/rest/operations.rs rest_ids_require_every_row";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DocumentIdRows",
        name: "ordered / malformed / priority",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "DocumentIdRows.ordered / DocumentIdRows.malformed / DocumentIdRows.priority",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "DocumentIdRows",
        name: "INV_Rows",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_DocumentIdRows_{Green,Red_Priority,Red_Dedup,Red_Sort,Red_Empty,Red_Page,Red_Mutation,Red_Missing,Red_Null,Red_Numeric,Red_Scalar}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
