use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres regclass lookup",
        name: "INV_Original",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/catalog/predicates.rs regclass_of",
        model_ref: "MC_PgRegclass_{Green,Red_Fold,Red_Decoy}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pg-compat/src/bridge/tests.rs regclass_preserves_the_original_table_literal; tools/integration-test/tests/testo/pg_compat/regclass.rs a_unicode_table_literal_keeps_the_catalog_session_usable",
    },
    Property {
        family: "Postgres regclass lookup",
        name: "preserves_literal / rejects_expression",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/catalog/predicates.rs regclass_of",
        model_ref: "PgRegclass (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/pg-compat/src/bridge/tests.rs regclass_preserves_the_original_table_literal; tools/integration-test/tests/testo/pg_compat/regclass.rs a_unicode_table_literal_keeps_the_catalog_session_usable",
    },
];
