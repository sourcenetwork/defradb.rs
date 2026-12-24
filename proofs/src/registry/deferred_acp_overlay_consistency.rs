use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "acp, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Deferred-ACP overlay consistency",
        name: "INV_FailClosedActive — a transaction's own uncommitted registrations gate its reads as committed state would, and an unregistered document is nobody's",
        axis: Tla,
        anchor: "crates/database/db/src/write/autocommit/helpers.rs register_created_doc; crates/database/db/src/access/relationships/create.rs DB::record_create; crates/engine/acp/src/zanzibar/acp/document_acp.rs ZanzibarDocumentACP::bind_transaction, ZanzibarDocumentACP::check_doc_access",
        model_ref: "MC_DeferredAcp_{Green,Red_OwnerBypass,Red_RollbackHooks,Red_SharedOverlay}.cfg",
        tiers: &[Behavioral],
        bound_by: "proofs/tests/behavioral/deferred_acp.rs deferred_acp_txn_local_gating",
    },
];
