use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "zanzibar";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "In-memory Zanzibar relationship index",
        name: "NoLostInsert / MonotonicVisibility / SealedImpliesEmptyAndIdle / PrunedAtRest",
        axis: Tla,
        anchor: "crates/building-blocks/zanzibar/src/store/memory.rs SealedCount, RelationBucket, ObjectNode, mark_present, acquire_object_node, acquire_relation_bucket, release_bucket, MemoryZanzibarStore::store_relationship, MemoryZanzibarStore::delete_relationship, MemoryZanzibarStore::check_permission_direct, MemoryZanzibarStore::get_relation_subjects, MemoryZanzibarStore::get_relation_targets, MemoryZanzibarStore::delete_object_relationships",
        model_ref: "MemoryZanzibarIndex_{Green,Red_SkipPresenceFlag,Red_NaivePrune,Red_BlindUnlink,Red_SkipPrune}.cfg",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/zanzibar/src/store/memory_tests.rs delete_relationship_prunes_empty_buckets_and_object_maps, concurrent_same_object_insert_eviction_and_monotonic_visibility, concurrent_store_and_pruning_delete_never_loses_live_insert",
    },
    Property {
        family: "In-memory Zanzibar relationship index",
        name: "wellFormed_empty / store_preserves_wellFormed / delete_preserves_wellFormed / has_store / has_delete / delete_returns_iff_has / checkDirect_iff / mem_getSubjects_iff / mem_getTargets_iff",
        axis: Lean,
        anchor: "crates/building-blocks/zanzibar/src/store/memory.rs RelationBucket, ObjectNode, MemoryZanzibarStore::store_relationship, MemoryZanzibarStore::delete_relationship, MemoryZanzibarStore::has_relationship, MemoryZanzibarStore::check_permission_direct, MemoryZanzibarStore::get_relation_subjects, MemoryZanzibarStore::get_relation_targets, MemoryZanzibarStore::delete_object_relationships, MemoryZanzibarStore::delete_policy",
        model_ref: "MemoryZanzibarIndex (lake build)",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/zanzibar/src/store/memory_tests.rs entity_store_check_has_and_delete, wildcard_store_check_has_and_delete, typed_wildcard_store_check_has_and_delete, entity_set_and_mixed_bucket_subjects_and_targets, delete_object_relationships_isolates_objects_resources_and_policies, delete_policy_isolates_policies_and_clears_relationships, delete_relationship_prunes_empty_buckets_and_object_maps",
    },
];
