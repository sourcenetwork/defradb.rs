use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat";
const ANCHOR: &str =
    "crates/database/pg-compat/src/handler/catalog.rs handle_catalog_plan, info_schema_column_rows";
const CASES: &str =
    "crates/database/pg-compat/tests/wire.rs column_discovery_never_reports_partial_success";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgColumnLookup",
        name: "atomic / missing",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgColumnLookup.atomic / PgColumnLookup.missing",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgColumnLookup",
        name: "INV_Columns",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_PgColumnLookup_{Green,Red_Early,Red_Late,Red_Partial,Red_Strict,Red_Drop}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
