use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, db-merge";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "B3 filtered replication",
        name: "INV_DagComplete — filtered push still converges per-document",
        axis: Tla,
        anchor: "crates/database/p2p filtered replication; crates/database/db (merge)",
        model_ref: "MC_S4_{ModelB,FullWalkA,Naive}.cfg / M1Convergence.cfg / M1Naive.cfg / MC_S2.cfg / MC_S3.cfg / MC_S3_Fixed.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/net/simple/replicator/with_filter.rs an_in_filter_pushes_only_the_listed_values, a_filter_on_two_fields_pushes_documents_matching_both",
    },
    Property {
        // A write pushes each document's heads to every replicator that should
        // get the document, and a `@branchable` collection's heads only to
        // unfiltered replicators. The acknowledgement read compares at the
        // same scope, through the same AckScope rule, so a filtered
        // replicator's acknowledgements are read per document.
        family: "B3 filtered replication",
        name: "INV_AckedReadsAcked / INV_AckedIsHeld / INV_NeverPushedNeverAcked / INV_FilterRespected: replication acknowledgements are read at the scope they are pushed at",
        axis: Tla,
        anchor: "crates/database/p2p/src/ack_scope.rs AckScope::new; crates/database/p2p/src/replicator.rs ReplicatorInfo::ack_scope; crates/database/p2p/src/sync/coordinator/broadcast.rs SyncCoordinator::push_jobs; crates/database/p2p/src/sync/head_provider.rs DocumentHeadProvider::get_document_json; crates/database/db/src/merge/head_provider.rs DbHeadProvider::get_document_json; crates/database/db/src/merge/replication_ack.rs replication_acknowledged",
        model_ref: "MC_ReplicationAckScope_{Green,Red_MainRule,Red_PushToFiltered}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/net/simple/replicator/with_filter.rs a_relay_filters_a_document_it_received_from_a_peer; crates/database/p2p/src/sync/coordinator/broadcast_tests.rs a_filtered_replicator_reads_a_merged_head_its_node_received",
    },
    Property {
        // Adding a replicator timestamps it; updates retain its status time.
        family: "B3 filtered replication",
        name: "INV_NoOverwrite",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/replicator_install_store.rs Prepare::run; crates/database/p2p/src/access/registry.rs ReplicatorRegistry::set_replicator_info",
        model_ref: "MC_ReplicatorAddedAt_{Green,Red_Overwrite}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/net/simple/replicator/list_shape.rs a_replicator_list_reports_go_shape",
    },
    Property {
        // New records get the current time, and updates keep the old one.
        family: "B3 filtered replication",
        name: "ReplicatorAddedAt.create_uses_now / update_keeps_previous / recovered_zero_stays_zero",
        axis: Lean,
        anchor: "crates/surfaces/p2p-adapter/src/replicator_install_store.rs Prepare::run; crates/database/p2p/src/access/registry.rs ReplicatorRegistry::set_replicator_info",
        model_ref: "ReplicatorAddedAt (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/tests/unit/replicator_install_store.rs updating_a_replicator_keeps_its_original_status_timestamp",
    },
    Property {
        // A replicator added with no collections is stored, listed, and
        // restored on start, as in Go, and receives no pushes until it has a
        // collection (#2702).
        family: "B3 filtered replication",
        name: "INV_ListedAsAdded / INV_NoPushOutsideCollections: a replicator with no collections is listed and pushed nothing",
        axis: Tla,
        anchor: "crates/database/p2p/src/access/registry.rs store_info, ReplicatorRegistry::load_from_infos, remove_peer_collections; crates/database/p2p/src/sync/coordinator/broadcast.rs replicator_in_collection",
        model_ref: "MC_ReplicatorEmptyCollections_{Green,Red_DropOnStore,Red_DropOnLoad,Red_EmptyMeansAll}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Storing or loading a replicator record always leaves its entry, the
        // one with no collections included; an empty entry grants nothing and
        // is picked for no collection's pushes.
        family: "B3 filtered replication",
        name: "ReplicatorEmptyCollections.stored_is_listed / restart_lists_every_record / empty_grants_nothing / empty_gets_no_push / push_only_to_members",
        axis: Lean,
        anchor: "crates/database/p2p/src/access/registry.rs store_info, ReplicatorRegistry::load_from_infos, ReplicatorRegistry::is_any_replicator; crates/database/p2p/src/sync/coordinator/broadcast.rs replicator_in_collection",
        model_ref: "ReplicatorEmptyCollections (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A removal and an add for one peer are ordered by the peerstore
        // incarnation they commit, whichever applies live last. An add
        // committed while a removal is still applying stays on disk; an older
        // live snapshot, an add older than a removal that deleted the peer,
        // and an older removal of an add's capabilities change nothing.
        family: "B3 filtered replication",
        name: "INV_AddStaysOnDisk / INV_MemoryMatchesDisk / INV_CapsFollowLive: the replicator change committed last decides the live entry, the stored record and the replay capabilities",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/pinc.rs remove_replicator, add_replicator; crates/engine/storage/src/stores/peerstore.rs remove_replicator_collections; crates/database/p2p/src/access/registry.rs ReplicatorRegistry::set_replicator_info_at, remove_peer_at; crates/database/p2p/src/explicit_replay.rs ExplicitReplayCapabilityCache::replace_at, retain_at; crates/database/pinc/src/transport.rs set_replicator_info_at",
        model_ref: "MC_ReplicatorRemoveAdd_{Green,Red_MemoryFirst,Red_Unfenced,Red_NoWatermark,Red_CapsUnfenced,Red_LateAdd}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/net/simple/replicator/remove_race.rs an_add_committed_after_a_removal_stays_live_and_stored, a_removal_committed_after_an_add_leaves_no_replicator, a_partial_removal_preserves_the_other_collections_of_a_pending_add; tools/integration-test/tests/testo/net/simple/replicator/remove_race_capability.rs an_encrypted_push_keeps_its_capability_after_a_partial_removal; crates/database/p2p/src/explicit_replay.rs a_removal_older_than_an_add_leaves_the_capabilities_it_cached",
    },
    Property {
        family: "B3 filtered replication",
        name: "INV_CapsMatchSnapshot / INV_OrphansCleaned: reordered removals prune capabilities and clean up every orphaned subscription their durable transactions removed or their displaced live records named",
        axis: Tla,
        anchor: "crates/database/p2p/src/explicit_replay.rs ExplicitReplayCapabilityCache::retain_at; crates/database/p2p/src/sync/coordinator/replicators.rs replace_replicator_info_at, unsubscribe_orphaned_collections; crates/database/pinc/src/transport.rs set_replicator_info_at",
        model_ref: "MC_ReplicatorRemovalSnapshots_{Green,Red_Delta,Red_StaleCleanup,Red_UnpairedCaps}.cfg; MC_ReplicatorRemovalCleanup_{Green,Green_UnreadableRow,Green_PendingAdd,Red_LiveCleanup,Red_CoordinatorDisplaced,Red_DisplacedNotCleaned}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/net/simple/replicator/remove_race.rs a_stale_partial_removal_still_cleans_up_its_orphaned_subscription, a_stale_full_removal_still_cleans_up_its_orphaned_subscriptions, a_full_removal_cleans_up_the_live_collections_a_pending_add_replaced; crates/database/p2p/src/explicit_replay.rs removal_snapshots_prune_capabilities_in_either_apply_order; crates/surfaces/p2p-adapter/tests/pinc_peer.rs deny_removes_a_replicator_after_an_unreadable_stored_row, a_full_removal_unsubscribes_an_unreadable_stored_row",
    },
    Property {
        // An add subscribes its collections one at a time and an orphan
        // cleanup reads before it unsubscribes, so a newer change can apply in
        // between: the add keeps a subscription only while its record is still
        // live, and the cleanup restores a durable subscription it deleted that
        // a newer add registered for, never one an add that does not
        // auto-subscribe never had, and takes it away again when a later
        // removal took the owner before the restore committed.
        family: "B3 filtered replication",
        name: "INV_SubscriptionsMatchLive / INV_NoTopicNobodyAskedFor: a collection subscription an add made exists exactly while a live replicator record names the collection, whichever change applies last, and an orphan cleanup subscribes no collection nobody asked for",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/replicators.rs create_replicator_info_at, undo_superseded_subscription, unsubscribe_orphaned_collections, release_orphaned_collection, collection_is_replicated; crates/database/p2p/src/access/registry.rs ReplicatorRegistry::names_collection_at",
        model_ref: "MC_ReplicatorSubscriptionFence_{Green,Green_NoAutoSubscribe,Red_NoAddFence,Red_NoOrphanRecheck,Red_RestoresUnremoved,Red_RestoreByTransport,Red_NoVerifyRestore}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/replicators_tests.rs an_add_does_not_subscribe_a_collection_a_newer_removal_took_away, an_orphan_cleanup_restores_a_topic_a_newer_add_registered_for, an_orphan_cleanup_does_not_subscribe_a_collection_nobody_subscribed, undoing_a_superseded_subscription_keeps_a_topic_another_replicator_names, an_orphan_cleanup_restores_a_subscription_whose_topic_was_not_joined, an_orphan_cleanup_does_not_restore_after_the_last_replicator_is_removed",
    },
    Property {
        // The registry applies the newest durable generation, remembers a
        // full removal's, and narrowing a replicator removes only the
        // collections named by the removal.
        family: "B3 filtered replication",
        name: "newer_snapshot_wins / stale_snapshot_is_ignored / older_add_after_full_removal_stays_removed / add_after_remove_survives_stale_apply / removed_collection_is_gone / unrequested_collection_survives / retained_capability_survives / absent_capability_is_cleared",
        axis: Lean,
        anchor: "crates/database/p2p/src/access/registry.rs ReplicatorRegistry::set_replicator_info_at, remove_peer_at; crates/surfaces/p2p-adapter/src/replicator_persist.rs narrowed, removal_rewrite; crates/database/p2p/src/explicit_replay.rs ExplicitReplayCapabilityCache::replace_at, retain_at",
        model_ref: "ReplicatorRemoveAdd (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/access/registry.rs a_stale_replicator_snapshot_cannot_overwrite_a_newer_one, an_add_older_than_a_full_removal_does_not_restore_the_peer; crates/engine/storage/src/stores/peerstore_tests.rs replicator_removal_returns_the_record_its_transaction_wrote; crates/database/p2p/src/explicit_replay.rs removal_snapshots_prune_capabilities_in_either_apply_order",
    },
    Property {
        // A removal that names a peer nobody configured leaves no state for
        // it, and a removal commits and applies live as one task that
        // outlives its caller.
        family: "B3 filtered replication",
        name: "INV_CacheOnlyForAdded / INV_StrangerLeavesNothing / INV_DurableReachesLive / INV_LiveMatchesDisk / INV_CompletionSurvivesCaller: removing an unknown peer leaves nothing behind, and a committed removal reaches the live registry and publishes its completion",
        axis: Tla,
        anchor: "crates/database/p2p/src/explicit_replay.rs ExplicitReplayCapabilityCache::retain_at; crates/engine/storage/src/stores/peerstore/removal.rs RemoveReplicatorAttempt::run; crates/surfaces/p2p-adapter/src/pinc.rs owned_persisted_removal, detached, persisted_removal",
        model_ref: "MC_ReplicatorRemovalBounds_{Green,Red_ZeroCreates,Red_StrangerMarker,Red_DroppedTask,Red_CallerCompletion}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/p2p/src/explicit_replay.rs removing_peers_that_never_had_a_replicator_caches_nothing; crates/database/p2p/src/access/registry.rs removals_at_generation_zero_do_not_evict_a_watermark; crates/engine/storage/src/stores/peerstore_tests.rs removing_a_peer_that_never_had_a_replicator_writes_nothing; crates/surfaces/p2p-adapter/tests/pinc_peer.rs a_removal_applies_live_after_its_caller_stops_waiting; tools/integration-test/tests/testo/net/simple/replicator/remove_race.rs a_removal_whose_caller_stops_waiting_still_applies_live",
    },
    Property {
        family: "B3 filtered replication",
        name: "zero_never_creates / zero_clears_existing / zero_keeps_presence / stranger_writes_nothing / stranger_answers_zero / full_removal_leaves_no_row / marker_only_for_known / owned_completion_survives",
        axis: Lean,
        anchor: "crates/database/p2p/src/explicit_replay.rs ExplicitReplayCapabilityCache::retain_at; crates/engine/storage/src/stores/peerstore/removal.rs RemoveReplicatorAttempt::run; crates/surfaces/p2p-adapter/src/pinc.rs owned_persisted_removal",
        model_ref: "ReplicatorRemovalBounds (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/explicit_replay.rs removing_peers_that_never_had_a_replicator_caches_nothing; crates/engine/storage/src/stores/peerstore_tests.rs removing_a_peer_that_never_had_a_replicator_writes_nothing",
    },
];
