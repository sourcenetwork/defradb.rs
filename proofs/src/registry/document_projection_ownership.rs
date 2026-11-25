use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "datastore, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Document projection ownership",
        name: "projector-configured DB-factory attempts project and foreign contexts refuse",
        axis: Tla,
        anchor: "crates/engine/datastore/src/multistore.rs OwnerContext; crates/database/db/src/database/mod.rs new_db_txn; crates/database/db/src/txn/attempt.rs transact_db; crates/database/db/src/document_projection.rs bound, project_document, project_host_source_change",
        model_ref: "MC_ProjectionContext_{Green,Red_Foreign,Red_Install,Red_Skip}.cfg",
        tiers: &[Boundary],
        bound_by: "Only projector-configured new_db_txn/transact_db attempts; direct BasicTxn/raw datastore::transact attempts, including parked replay, are bare and outside this guarantee. Callers propagate errors or roll back statements; native regressions in crates/database/db/tests/database/projection_context.rs",
    },
    Property {
        family: "Document projection ownership",
        name: "each owner kind selects its own dispatch",
        axis: Lean,
        anchor: "crates/database/db/src/document_projection.rs bound, project_document, project_host_source_change",
        model_ref: "ProjectionContext.foreign_owner_refused / database_owner_projects / absent_owner_skips / projection_requires_database (lake build)",
        tiers: &[Boundary],
        bound_by: "Rust Any downcast corresponds to the owner kind; native regressions in crates/database/db/tests/database/projection_context.rs",
    },
];
