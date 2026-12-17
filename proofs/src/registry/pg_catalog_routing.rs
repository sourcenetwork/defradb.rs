use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/catalog_routing.rs catalog_routing_keeps_user_tables_and_catalog_projections_consistent; ",
    "crates/database/pg-compat/src/bridge/catalog.rs comments_and_user_tables_do_not_route_to_catalog, a_catalog_projection_keeps_its_column_and_alias, unsupported_catalog_shapes_are_refused",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres catalog routing",
        name: "user_table_not_catalog / user_schema_not_catalog / pg_catalog_schema_always_recognized / information_schema_always_recognized / describe_execute_same_width / execute_uses_described_output / describe_preserves_alias",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/catalog.rs is_system_catalog_query, table_class, parse_projection; crates/database/pg-compat/src/handler/catalog.rs describe_system_catalog, handle_system_catalog",
        model_ref: "PgCatalogRouting.user_table_not_catalog / user_schema_not_catalog / pg_catalog_schema_always_recognized / information_schema_always_recognized / describe_execute_same_width / execute_uses_described_output / describe_preserves_alias (lake build -R)",
        tiers: &[Contract],
        bound_by: CASES,
    },
];
