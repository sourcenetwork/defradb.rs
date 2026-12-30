use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "p2p, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DocSync stable identity",
        name: "Identity / Classification / Isolation / ReadBudget / Retained",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs handle_doc_sync_reply; crates/database/p2p/src/sync/coordinator/dag_context.rs DagFetchContext::resolve_collection_from_block; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs emit_dag_ready; crates/database/db/src/merge/head_provider.rs DbHeadProvider::collection_id_for_version",
        model_ref: "MC_DocSyncIdentity_{Green,Red_Fetch,Red_Grant,Red_Isolation,Red_Placeholder,Red_Empty,Red_Cache,Red_Drop}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/net/sync/remerge_collection.rs schema_patch_remerge_with_complete_dags, schema_patch_remerge_with_incomplete_dags; crates/database/p2p/tests/unit/doc_sync_identity.rs lookup_failure_does_not_suppress_other_heads_or_next_page; crates/database/p2p/tests/unit/doc_sync_fetched_identity.rs fetched_heads_resolve_stable_identity_before_classification, fetched_head_lookup_failure_withholds_delivery, fetched_head_transient_lookup_failure_is_retried",
    },
    Property {
        family: "DocSync stable identity",
        name: "DocSyncIdentity.patch_preserves_identity / patch_preserves_classification / unrelated_not_explicit / incomplete_not_identity / cache_matches_storage / placeholder_hint_not_grant / cached_never_reads / empty_never_reads",
        axis: Lean,
        anchor: "crates/database/db/src/merge/head_provider.rs DbHeadProvider::collection_id_for_version; crates/database/p2p/src/sync/coordinator/dag_context.rs DagFetchContext::resolve_collection_from_block",
        model_ref: "DocSyncIdentity (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/version_identity.rs version_identity_empty_and_cache_hit_do_not_read_stored_definition, version_identity_filters_placeholder_and_empty_identity_but_resolves_old_versions",
    },
];
