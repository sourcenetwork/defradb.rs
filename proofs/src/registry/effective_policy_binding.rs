use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, p2p-adapter, schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Effective policy binding",
        name: "INV_ActivationRegisters / INV_OldBlockUsesActivePolicy / INV_BindingStaysActive",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/store.rs DB::store_new_version, DB::register_retained_documents_for_binding; crates/database/db/src/definition/patch/mod.rs DB::validate_changed; crates/database/db/src/access/dac/mod.rs DB::validate_policy_attachment; crates/database/db/src/collection/ops/lookup.rs DB::effective_policy_for_version; crates/database/db/src/collection/ops/version.rs DB::stage_active_collection_version; crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::attribute; crates/database/db/src/block/verify.rs load_authorized_block_signature",
        model_ref: "MC_BindExistingPolicy_{Green,Green_EmptyDeactivate,Red_ActivateBeforeRegistration,Red_ServeOldVersionPolicy,Red_ActivateOld}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/collection/acp.rs binding_a_policy_registers_retained_documents_in_the_new_version, binding_a_policy_refuses_an_anonymous_caller_before_scanning_documents, a_bound_policy_cannot_be_replaced_or_removed; crates/surfaces/p2p-adapter/src/read_gate.rs a_bound_policy_governs_blocks_retained_at_the_previous_version; tools/integration-test/tests/testo/acp/dac/bind_existing.rs binding_a_policy_keeps_existing_documents_and_protects_them; tools/integration-test/tests/testo/acp/dac/bind_existing_deactivate.rs binding_a_policy_survives_empty_collection_deactivation",
    },
    Property {
        family: "Effective policy binding",
        name: "bound_active_wins / old_policy_survives_missing_active / protection_never_downgrades",
        axis: Lean,
        anchor: "crates/database/db/src/collection/ops/lookup.rs DB::effective_policy_for_version",
        model_ref: "EffectivePolicyBinding (lake build)",
        tiers: &[Contract],
        bound_by: "crates/surfaces/p2p-adapter/src/read_gate.rs a_bound_policy_governs_blocks_retained_at_the_previous_version",
    },
];
