use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SQL identifier agreement",
        name: "OnlyMatching: normalization retains the upsert key filter",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs translate_upsert",
        model_ref: "SqlIdentifierAgreement.tla / MC_SqlIdentifierAgreement_{Green,Red}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat.rs identifiers_fold_over_pg",
    },
    Property {
        family: "SQL identifier agreement",
        name: "same_name / alias_keeps_field: normalization agrees and aliases retain the source field",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/ddl.rs column_to_sdl_field; crates/database/pg-compat/src/bridge/dml.rs translate_returning; crates/database/pg-compat/src/encode.rs resolve_fields, extract_requested_fields",
        model_ref: "SqlIdentifierAgreement (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat.rs identifiers_fold_over_pg",
    },
];
