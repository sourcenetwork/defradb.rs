use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Deferred-ACP overlay consistency",
        name: "INV_FailClosedActive — txn-local ACP projection gates as committed state would",
        axis: Tla,
        anchor: "crates/database/db/src/write/autocommit/helpers.rs register_created_doc; crates/database/db/src/collection/acp.rs release_purged_doc_objects",
        model_ref: "MC_DeferredAcp_{Green,Red_OwnerBypass,Red_RollbackHooks,Red_SharedOverlay}.cfg",
        tiers: &[Behavioral],
        bound_by: "proofs/tests/behavioral/deferred_acp.rs deferred_acp_txn_local_gating",
    },
];
