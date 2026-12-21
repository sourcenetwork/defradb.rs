use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "datastore, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Only DB-factory attempts configured to project install the context.
        // Direct BasicTxn/datastore attempts, including parked replay, are bare.
        family: "Document projection ownership",
        name: "projector-configured DB-factory attempts project and foreign contexts refuse",
        axis: Tla,
        anchor: "crates/engine/datastore/src/multistore.rs OwnerContext; crates/database/db/src/database/mod.rs new_db_txn; crates/database/db/src/txn/attempt.rs transact_db; crates/database/db/src/document_projection.rs bound, project_document, project_host_source_change, has_document_projector",
        model_ref: "MC_ProjectionContext_{Green,Red_Capability,Red_Foreign,Red_Install,Red_Skip}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/database/projection_context.rs absent_context_keeps_bare_transactions_admissible, every_view_retains_and_refuses_the_same_foreign_context, configured_projector_dispatches_from_database_transactions; crates/database/db/src/document_projection/projection_gate_tests.rs a_genesis_only_projector_answers_without_binding_the_projection_path",
    },
    Property {
        family: "Document projection ownership",
        name: "each owner kind selects its own dispatch",
        axis: Lean,
        anchor: "crates/database/db/src/document_projection.rs bound, project_document, project_host_source_change, has_document_projector",
        model_ref: "ProjectionContext.foreign_owner_refused / database_owner_projects / genesis_only_database_skips / absent_owner_skips / projection_requires_database (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/database/projection_context.rs absent_context_keeps_bare_transactions_admissible, every_view_retains_and_refuses_the_same_foreign_context, owner_context_cannot_change_while_a_view_borrows_it; crates/database/db/src/document_projection/projection_gate_tests.rs a_genesis_only_projector_answers_without_binding_the_projection_path",
    },
];
