use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, p2p-adapter, query, schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Effective policy binding",
        name: "INV_PinnedReadAuthorized",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/pinned.rs PinnedProvider::with_effective_policy; crates/engine/query/src/planner/builder/mod.rs Planner::acp_read; crates/database/db/src/collection/provider.rs TxnCollectionProvider::effective_policy_for_version; crates/database/db/src/collection/ops/lookup.rs DB::effective_policy_for_version; crates/engine/query/src/runner/commits.rs execute_commits_query",
        model_ref: "MC_PinReadAuthorization_{Green,Red_NoActivePolicy,Red_ProcessWidePolicy}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/src/collection/provider_policy_snapshot_tests.rs a_snapshot_before_the_binding_does_not_decide_by_it, tools/integration-test/tests/testo/acp/dac/bind_existing_pinned.rs a_transaction_that_saw_the_binding_gates_its_query_and_its_commits_alike, tools/integration-test/tests/testo/acp/dac/bind_existing_pinned.rs a_stranger_pinned_to_the_policy_less_version_reads_nothing, tools/integration-test/tests/testo/acp/dac/bind_existing_pinned.rs the_owner_pinned_to_the_policy_less_version_still_reads_its_row_and_commits",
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
