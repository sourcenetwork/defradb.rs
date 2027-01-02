use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str =
    "db, p2p, p2p-adapter, query, views (view-only peers and view sync eligibility, #3647 stage 2)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A view-only peer switches definitions only once its building
        // generation covers the answered snapshot, in one validated write.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "INV_ServingCovered / INV_AbandonedNeverServes / INV_NoWriteAbandoned / INV_ServesLast: a view-only peer never serves a building generation before its snapshot is covered, never serves or writes an abandoned one, and once no switch is pending serves the last activated definition",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version; crates/database/db/src/view/ops.rs DB::refresh_views; crates/database/views/src/generation/switch.rs complete_switch; crates/database/db/src/view/switch_run.rs DB::complete_view_switch; crates/database/views/src/sync/admit.rs admit_versions",
        model_ref: "MC_ViewSwitch_{Green,Green_Groups,Green_Peers,Red_SwitchArrived,Red_SwitchNoCheck,Red_AdmitNoCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Synced definitions arrive inactive; only a user's activation or
        // refresh starts a switch.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "INV_OnlyActivationStarts: only activation or refresh starts a switch, and a synced definition arrives inactive",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/definition.rs process_collection_definition_delta",
        model_ref: "MC_ViewSwitch_{Green,Red_SyncActivates}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The pull is retried at the edge, single-flight, capped backoff, a
        // push under the building definition starting an attempt, with no
        // deadline; the switch completes once a reachable peer serves it.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "PROP_SwitchCompletes / INV_BackoffCapped / INV_PushStartsAttempt / INV_GaugeExact / INV_PendingSound: the switch completes once a reachable peer serves the definition, the backoff is capped, a push starts an attempt, defradb.view.switch.pending is 1 exactly while a switch waits, and the listing's Pending is never negative and reads 0 only once every answered entry is admitted or superseded",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/view_pull/switch.rs SwitchPull; crates/surfaces/p2p-adapter/src/view_pull/puller.rs ViewPuller::pull_switch; crates/database/db/src/view/switch_run.rs DB::set_view_switch_status; crates/building-blocks/telemetry/src/view_switch.rs set_view_switch_pending; crates/database/p2p/src/sync/receive_gate.rs ArrivalRefusal",
        model_ref: "MC_ViewSwitch_{Green,Green_Peers,Red_LiveRoot,Red_ExistCheck,Red_NoCap,Red_PushIgnored,Red_GaugeAttempt,Red_PendingBuildCount}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A switch looks at this node's own definitions before each pull, and
        // lists why it pulls nothing for as long as they refuse the view.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "INV_NoRefusedPull / INV_ListedFollows / INV_ListedAsMeant: no pull of a switch starts from a look that found the view refused by this node's own definitions, once the wake each definition change sends is used up, a waiting switch lists a refusal exactly while one holds, and it never lists the progress of a pull that ended",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/view_pull/switch.rs SwitchPull; crates/database/db/src/view/switch_run.rs DB::view_switch_refusal, DB::set_view_switch_status; crates/database/db/src/view/switch.rs DB::start_view_switch; crates/database/db/src/view/sync_eligibility.rs DB::observe_view_sync",
        model_ref: "MC_ViewSwitchRefusal_{Green,Red_NoCheck,Red_NoWake,Red_WakeOnDifference,Red_Remembered}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Each node decides eligibility from its own policies, its active
        // definition's scope and the view's own state (truncated, OnDemand), and every
        // send, replay and admission path checks it as it runs.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "INV_NoSendIneligible / INV_FlowNeedsBoth / INV_SubscribedIffEligible / INV_MarkersKept / INV_LogOnce / INV_SentStays / INV_MaintainerTakesNothing / INV_OnlyMaintainersWrite / INV_ViewOnlyTakes / INV_NoIneligibleGeneration: no node sends, replays or admits a version of a view ineligible on it at that moment, by policy, by a scope that is not Single, or because it is truncated, OnDemand or still building after either (its own build's full pull aside), refusal runs in both directions, a view eligible again resubscribes, an ineligible sender keeps its retry markers, the node logs once, what was sent stays, and until admission on maintaining nodes is built a node that maintains the view takes no other node's versions, while only a maintaining node writes and a view-only peer still takes what its eligibility allows; and nothing of a generation whose definition is not Single, or reads a source under a policy there, is sent or taken, even while an activated definition that may sync builds",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/receive_gate.rs ArrivalRefusal; crates/surfaces/p2p-adapter/src/peer.rs add_p2p_collections, add_replicator; crates/surfaces/p2p-adapter/src/transport_doc_pusher.rs refuse_unsyncable_views, warn_unsyncable_views, refuse_unsyncable_view_pull; crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version; crates/database/db/src/view/sync_eligibility.rs DB::view_sync_refusal, DB::observe_view_sync, DB::view_generation_refusal_in, DB::view_send_refusal_in, DB::view_take_refusal_in; crates/database/db/src/view/pull.rs DB::view_pull_answer, DB::view_pull_local, DB::admit_view_versions, DB::view_to_pull; crates/database/views/src/eligibility/watch.rs SyncWatch::observe; crates/database/views/src/sync/maintained.rs taking_generations, maintained_here; crates/database/db/src/view/push.rs DB::queue_view_versions, DB::view_versions_send, DB::view_push_arrival; crates/database/db/src/view/staging.rs DB::view_group_page",
        model_ref: "MC_ViewEligibility_{Green,Green_Disagree,Green_LocalView,Green_LocalSource,Red_AtSubscribe,Red_SenderOnly,Red_DirectOnly,Red_LogEvery,Red_Purge,Red_NoResume,Red_DropMarkers,Green_Gate,Red_GateNotSent,Red_GateNotTaken,Red_GateOpensEarly,Green_Scope,Red_ScopeIgnored,Green_ViewOnlyFirst,Green_ViewOnlyActivate,Red_MaintainerTakes,Red_ViewOnlyWrites,Red_ViewOnlyHeld,Red_ActiveScopeOnly,Green_Moves,Red_ServedPolicyIgnored}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A name that leads nowhere, or to another collection, says nothing
        // about the policy of the documents the output was computed from.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "NothingProtectedSent / UnchangedSourceSent: no output computed from a collection under a policy is sent once that collection is gone or replaced, and output of an unchanged public collection still is",
        axis: Tla,
        anchor: "crates/database/views/src/generation/record.rs Generation::sources; crates/database/db/src/view/paged.rs DB::start_builds; crates/database/views/src/eligibility/mod.rs built_sources_refusal, definition_refusal; crates/database/db/src/view/sync_eligibility.rs DB::view_send_refusal_in",
        model_ref: "MC_ViewBuiltSources_{Green,Red_MissingIsPublic,Red_NameOnly}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Whatever ends a switch tells the refresh that waits on it: a
        // delete, a truncate whose own record fails, the node closing. The
        // refresh follows its own switch, never a newer one.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "INV_NoLostWaiter / INV_ToldTheTruth: a refresh waiting on a switch always has something that can still end its wait, and returns with what really ended the switch",
        axis: Tla,
        anchor: "crates/database/db/src/view/switch_run.rs DB::wait_view_switches, DB::settle_view_switches, DB::complete_view_switch; crates/database/db/src/collection/ops/truncate/mod.rs DB::truncate; crates/database/db/src/collection/ops/version.rs DeleteVersions; crates/database/db/src/collection/ops/delete.rs DeleteCollection; crates/database/views/src/switch_wait.rs SwitchWaits::started, SwitchWaits::end_latest; crates/database/views/src/queue.rs Turn::switched, Ticket::switch",
        model_ref: "MC_ViewSwitchWait_{Green,Red_DeleteSilent,Red_TruncateLeaves,Red_DeafToClose,Red_FollowsLatest}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A node that gains the collections a view reads moves from view-only
        // to maintaining at its next refresh, losing no source write.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "INV_NoLostWrite / INV_RefreshMaintains / PROP_BecomesMaintainer / INV_MaintainedTakesNoPeer / INV_RefuseOnlyIfNoneTakes: a build keeps the role it started with, a refresh replaces a running pull once the node holds every source, a write validates its read of h/vg/, so no maintained generation misses a write and a refresh called after the collection was added returns from a rebuild; the receiving generation's role decides admission, so a push lands in no maintained generation and is refused with ViewMaintainedHere only when no live generation is view-only",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::refresh_views; crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version; crates/database/db/src/view/switch.rs DB::split_by_role; crates/database/views/src/role.rs view_role; crates/database/views/src/generation/switch.rs start_switch; crates/database/db/src/view/switch_run.rs DB::settle_view_switches; crates/database/views/src/sync/maintained.rs taking_generations, maintained_here; crates/database/db/src/view/push.rs DB::view_push_arrival",
        model_ref: "MC_ViewRoleChange_{Green,Green_Writes,Green_Pushes,Red_JoinAny,Red_RoleAtSwitch,Red_WriteNoCheck,Red_PushNodeFlag,Red_PushAllGens}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A view's rows hold what its output embeds, so a view over a held
        // view is built here, never waited for from a peer.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "ViewReachStops.a_view_over_a_held_view_is_maintained / a_missing_source_is_still_missing / without_views_nothing_changes / old_walk_waits_for_an_embedded_type: a view over a view the node holds is maintained whether or not the node holds the types that view embeds, a source collection the node lacks still makes it a view-only peer, and a view that reads no view gets the role it always did",
        axis: Lean,
        anchor: "crates/database/views/src/reach.rs Reach::of, Reach::related; crates/database/views/src/role.rs view_role; crates/database/db/src/view/switch.rs DB::split_by_role",
        model_ref: "ViewReachStops (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/views/tests/role.rs a_view_over_a_held_view_needs_no_embedded_type; tools/integration-test/tests/testo/view/sync/embedded_types.rs a_stored_view_over_a_received_view_builds_from_its_rows",
    },
    Property {
        // One relation to a type the node does not list leaves out that field
        // alone: the schema of every other collection still builds.
        family: "View switch and sync eligibility (#3647 stage 2)",
        name: "SchemaListedTypes.every_target_is_listed / a_listed_target_keeps_its_field / a_scalar_keeps_its_field / nothing_missing_changes_nothing / old_schema_has_a_dangling_field: every field of the GraphQL schema names a type the schema has, only a field whose type is not listed is left out, and a node that lists every type gets the schema it always did",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/introspection/mod.rs listed_fields, build_introspection_schema",
        model_ref: "SchemaListedTypes (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/runner/introspection/unlisted_type_tests.rs a_field_of_an_unlisted_type_is_left_out_and_the_rest_is_kept, a_field_of_a_listed_type_is_kept; tools/integration-test/tests/testo/view/sync/embedded_types.rs a_view_whose_embedded_types_name_is_taken_leaves_the_schema_whole",
    },
];
