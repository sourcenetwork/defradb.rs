use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/dml.rs translate_query";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/prepared.rs null_page_bounds_are_omitted_independently";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SqlPageBounds",
        name: "suffix / prefixRows / allRows / zeroRows",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "SqlPageBounds.suffix / SqlPageBounds.prefixRows / SqlPageBounds.allRows / SqlPageBounds.zeroRows",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "SqlPageBounds",
        name: "INV_Page",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_SqlPageBounds_{Green,Red_Literal,Red_Bound,Red_Join,Red_Limit,Red_Offset,Red_Zero,Red_Invalid}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
