use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str =
    "defra-node, embedded, edge, vera-embedded, acp, http, query, db, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A node's shutdown aborts every task it holds and waits for each to
        // let go of storage before the pool stops and regolith closes; the
        // drain gives up at its deadline; a refused telemetry flush moves to
        // a thread of its own instead of the caller. Requests and in-process
        // writes stop and drain before P2P, so every admitted write registers
        // its head marker; the transactions callers left open end before
        // regolith closes.
        family: "Node shutdown order",
        name: "INV_NoStorageAfterClose / INV_NothingDetached / INV_CallerNeverJoinsExporter / INV_AdmittedWritesMarked / INV_CloseWaitsForNoTransaction / LIVE_ShutdownTerminates: no task reaches storage after regolith closes, none outlives shutdown, every admitted write is marked, the close waits for no transaction left open, shutdown returns",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/lib.rs Node::shutdown, Node::as_request; crates/entry-points/defra-node/src/node_core/transaction.rs NodeCore::begin, NodeCore::commit, NodeCore::commit_begun; crates/entry-points/defra-node/src/network.rs NodeEdge::drain_requests; crates/surfaces/http/src/server.rs Server::router; crates/entry-points/defra-node/src/owed_drainer.rs redrive; crates/entry-points/defra-node/src/managed_p2p.rs ShutdownHandle::stop; crates/surfaces/p2p-adapter/src/retry_tasks.rs RetryTask, FailureRecorder; crates/foundation/edge/src/task.rs Service::stopped; crates/foundation/edge/src/handle.rs Scope::drain; crates/building-blocks/net/src/server.rs serve, until_closing",
        model_ref: "MC_NodeShutdown_{Green,Red_RedriveDetached,Red_ServicesNotAwaited,Red_NoDrainDeadline,Red_FlushOnCaller,Red_RequestsDuringP2P,Red_CommitNotAdmitted,Red_OpenTransaction}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // P2P's shutdown aborts each sweep the pinc peer holds, the
        // governance sweep and the orphan block sweep, and awaits it up to
        // TASK_STOP_TIMEOUT, so no sweep is left in a merge past P2P, through
        // the drain, to the workers' stop and the store's close. A sweep whose
        // wait timed out stays aborted and the pool's stop ends it before the
        // store closes; when the pool's stop deadline passes on it inside a
        // storage call, regolith's close waits for that call's store slot or
        // fails without closing, and the sweep starts no other call.
        family: "Node shutdown order",
        name: "INV_NothingDetached / INV_AbandonedSweepEndsBeforeClose / INV_NoStorageAfterClose: no P2P sweep outlives P2P's shutdown unless aborted, one P2P stopped waiting for ends before regolith closes or is out of storage when it closes, and regolith never closes under a storage call the pool's stop gave up on",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/pinc_peer/shutdown.rs PincPeerShutdown::shutdown, PincPeerShutdown::hold_sweep; crates/surfaces/p2p-adapter/src/pinc_peer/peer.rs PincPeer::start; crates/entry-points/defra-node/src/pinc_runtime.rs setup_pinc; crates/foundation/workers/src/pool/background.rs Background; crates/engine/storage/src/backends/regolith/store.rs RegolithStore::close",
        model_ref: "MC_NodeShutdown_{Green,Red_SweepDetached,Red_CloseUnderACall}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/tests/integration/pinc_sweep_shutdown.rs shutdown_ends_a_sweep_held_in_a_merge_before_the_store_closes",
    },
    Property {
        // P2P's abort of a sweep lands only before a merge's commit: the
        // sweep's background work runs through the same fenced stop as a
        // stop group member, so a commit holds the abort off until its
        // post-commit work ran.
        family: "Node shutdown order",
        name: "INV_AbortNeverCutsPostCommit: P2P's abort of a sweep never ends it between a merge's durable commit and that commit's post-commit work",
        axis: Tla,
        anchor: "crates/foundation/workers/src/pool/background.rs until; crates/foundation/workers/src/stop_group.rs fenced, CommitFence::hold; crates/engine/storage/src/backends/regolith/retry.rs transact",
        model_ref: "MC_NodeShutdown_{Green,Red_SweepCutsPostCommit}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/backends/regolith/post_commit.rs an_abort_waits_for_a_durable_retry_commits_post_commit_work",
    },
    Property {
        // The pool's stop, which the database's close runs before regolith
        // closes, waits for each blocking thread to run the jobs handed to it
        // and stop, up to the pool's deadline. A compiled-query round on a
        // blocking thread holds the runtime, and through it the cache
        // directory's lock, so no round holds that lock once the pool has
        // stopped: the shutdown then closes the compiled queries, which frees
        // the directory, and the node opened again on it finds it free
        // (`CompiledQueryShutdown.tla` models that close). The wait is the
        // caller's own when the waiting thread cannot start, under the same
        // deadline, and the latch is counted out by each thread even when a
        // job's value or an orphan it drains unwinds while being dropped.
        family: "Node shutdown order",
        name: "INV_CacheFreeOnReturn: when shutdown returns, no compiled-query round on a blocking thread still holds the cache lock, unless the pool's stop deadline gave up on it",
        axis: Tla,
        anchor: "crates/foundation/workers/src/pool/mod.rs PoolShared::all_stopped, Pool::stop, Pool::stopped; crates/foundation/workers/src/pool/blocking.rs Blocking::stopped; crates/database/db/src/compiled_queries/mod.rs run_round",
        model_ref: "MC_NodeShutdown_{Green,Red_BlockingJobOutlivesStop}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/foundation/workers/src/pool/tests.rs stop_waits_for_a_running_blocking_job_to_drop_what_it_holds, a_blocking_jobs_panicking_destructor_does_not_hold_the_stop; crates/entry-points/defra-node/tests/integration/compiled_queries.rs a_node_closed_and_reopened_two_hundred_times_never_finds_its_cache_locked",
    },
    Property {
        // A node dropped without shutdown aborts every task its shutdown set
        // holds, including the transaction sweep and Prolly reclaim. Drop
        // returns immediately, even while the node's pool is retained.
        family: "Node shutdown order",
        name: "LIVE_DroppedNodeReleasesPool / INV_DropNeverWaits: a dropped node releases its pool and store without waiting for a task",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/assemble.rs assemble; crates/entry-points/defra-node/src/background_tasks.rs BackgroundTasks; crates/database/db/src/txn/registry/cleanup.rs start_stale_transaction_cleanup; crates/foundation/workers/src/pool/background.rs Background",
        model_ref: "MC_NodeDrop_{Green,Red_SweepOutsideSet,Red_NoAbortOnDrop,Red_DropAwaits}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/tests/node_drop.rs a_dropped_http_node_releases_its_threads_and_descriptors; crates/entry-points/defra-node/src/background_tasks.rs prolly_reclaim_starts_with_the_node_and_stops_on_shutdown_or_drop",
    },
    Property {
        // Explicit shutdown aborts each node-owned task and gives it at most
        // one second to let go before the pool stops and regolith closes.
        family: "Node shutdown order",
        name: "INV_ShutdownStopsEveryTask: shutdown aborts every node-owned task and bounds each wait to one second",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/assemble.rs assemble; crates/entry-points/defra-node/src/background_tasks.rs BackgroundTasks; crates/database/db/src/txn/registry/cleanup.rs start_stale_transaction_cleanup; crates/foundation/workers/src/pool/background.rs Background",
        model_ref: "MC_NodeDrop_{Green,Red_SweepOutsideSet,Red_NoAbortOnDrop,Red_DropAwaits}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A node that runs its own Vera node stops it after the request
        // drain, waits for it up to a deadline and closes its transports:
        // a remembered decision outlives it by no more than the freshness of
        // the state it was read at, and once it has ended its
        // directory is free for the next node. A Vera node that hangs past
        // the deadline keeps its directory.
        family: "Node shutdown order",
        name: "INV_NoDecisionPastFreshness / INV_AdmittedRequestsDecided / INV_StoppedNodeFreesDirectory / LIVE_ShutdownReturns / LIVE_NextStartReturns: once the embedded Vera node is gone a remembered access decision is repeated no longer than its state stays fresh and no new one is given, shutdown stops it under no admitted request but one the request drain gave up on, a node that shut down holds the directory of an ended Vera node no longer, shutdown returns, the next start over the directory starts or fails at its deadline",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/lib.rs Node::shutdown; crates/entry-points/defra-node/src/embedded_vera.rs start, EmbeddedVeraRecovery::open; crates/entry-points/cli/src/commands/start/run.rs Node::run; crates/entry-points/cli/src/commands/start/server_acp_embedded.rs setup; crates/engine/vera/src/vera_rs/provider.rs decision_state; crates/engine/vera-embedded/src/host.rs HostedNode::start, HostedNode::start_offline_recovery, HostedNode::stop; crates/engine/vera-embedded/src/link.rs Link; crates/engine/vera-embedded/src/call.rs call",
        model_ref: "MC_EmbeddedVeraStop_{Green,Red_StaleDecision,Red_StopBeforeRequests,Red_NoStopDeadline,Red_LinkStaysOpen,Red_NoStartDeadline}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera-embedded/tests/hosted_node.rs once_the_node_stops_the_provider_verifies_no_new_decision; crates/engine/vera-embedded/tests/stopped_node_decisions.rs a_remembered_decision_is_not_given_past_the_configured_freshness_limit",
    },
    Property {
        // A device's Vera node is replaced by a switch while the host
        // watches it, reads it and may stop it: a watch lets go when a
        // switch or the stop asks for the node, a stop drops a switch in
        // progress at its next poll, returns success only once every node
        // thread released the directory, and leaves a bounded reaper at its
        // deadline or when its caller drops it, a switch that left the node
        // halted empties the slot and a restart with keys Vera takes starts
        // it again, the slot records the device its node runs as and a
        // refused certificate records nothing, a switch that finds no node
        // leaves the device a failed switch recorded, and a closed link
        // stays closed.
        family: "Node shutdown order",
        name: "INV_ClosedAfterStop / INV_NoStartAfterStop / INV_SlotRuns / INV_StoppedMeansEnded / INV_DeviceNamesNode / INV_CommittedLink / INV_EmptyKeepsTarget / LIVE_NoNodeAfterStop / LIVE_DropStops / LIVE_SwitchEnds / LIVE_WatchWakes / LIVE_StopReturns / LIVE_Recovers: once the hosted Vera node's stop returned no transport reaches a Vera node, no poll of a switch or restart that begins after the stop began launches a node (one already running may spawn a node, which a successful stop waits for), an unwritten slot never holds a halted node, a stop that reports success leaves no Vera node thread holding the directory (a stop deadline does not establish it), an unwritten slot records the device its node runs as, including after a refused switch, and the open link reaches the replacement, a slot a switch emptied keeps the device that switch was heading to, no node runs on after the stop unless the reaper gave up and none after the host dropped it, a switch ends, a watch parked for writers wakes once they are gone, the stop returns, and a switch that left no node is undone by a restart with keys Vera takes",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/host/held.rs Held::replace, Held::watch, Asking; crates/engine/vera-embedded/src/host/switch.rs HostedNode::switch, Settling::settle, Settling::drop, settle, committed; crates/engine/vera-embedded/src/host/restart.rs HostedNode::start_again, HostedNode::stop_foreign; crates/engine/vera-embedded/src/host.rs HostedNode::start_offline_recovery, HostedNode::stop, Reaper::drop, HostedNode::unless_stopped; crates/engine/vera-embedded/src/host/release.rs released; crates/engine/vera-embedded/src/link.rs Link::open; crates/entry-points/defra-node/src/lib.rs Node::shutdown",
        model_ref: "MC_EmbeddedVeraSwitch_{Green,Green_ReportFails,Red_WatchHolds,Red_AskStays,Red_NoReaper,Red_NoAbort,Red_NoSwitchDeadline,Red_KeepsHalted,Red_NoRestart,Red_LinkReopens,Red_NoReleaseWait,Red_KeepsDevice,Red_ReportForgetsCommit,Red_DropKeepsHalted,Red_ReportKeepsLink,Red_EmptyRewritesDevice,Red_RecognizesByTerm}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera-embedded/src/host/restart_tests.rs a_restart_restores_the_shared_endpoint_on_the_new_node, a_failed_route_restore_stops_the_restarted_node; crates/engine/vera-embedded/src/host/tests.rs a_hybrid_follow_without_a_signed_route_is_refused_only_for_its_term; crates/entry-points/defra-node/tests/embedded_vera/switching.rs two_devices_switch_the_active_role_and_settle_what_the_backup_owed; crates/entry-points/defra-node/tests/embedded_vera/switch_recovery.rs a_stopped_takeover_restarts_with_the_devices_own_voter, a_stop_during_a_switch_starts_no_node, a_stop_during_a_switch_waits_for_the_node, a_failed_follow_report_leaves_the_started_backup_running, a_dropped_switch_leaves_a_recoverable_slot; crates/engine/vera-embedded/src/host/tests.rs a_stop_dropped_while_a_call_reads_the_node_still_stops_it; crates/engine/vera-embedded/src/host/switch/tests.rs a_refused_certificate_of_an_earlier_term_is_no_commit",
    },
    Property {
        // The host changes the hosted Vera node's devices beside switches,
        // restarts and the stop: the slot records a list only once Vera
        // took it, a switch heads to a device built from the slot's, a
        // change ends at the start deadline or when a stop begins, and a
        // restart listens where the first node bound.
        family: "Node shutdown order",
        name: "INV_ListMatches / INV_AddressStable / LIVE_DevicesEnd / LIVE_StopReturns: an unwritten slot records the list of devices its node holds, including after a refused or cut-short change and across a switch and a restart, a node started again in place listens on the consensus address the first bound, a change of the list returns, and the stop returns",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/host/devices.rs HostedNode::set_devices, with_devices; crates/engine/vera-embedded/src/host/switch.rs HostedNode::switch, activated, following; crates/engine/vera-embedded/src/host/restart.rs HostedNode::start_again; crates/engine/vera-embedded/src/host.rs HostedNode::unless_stopped, HostedNode::consensus_addr; crates/entry-points/defra-node/src/embedded_vera_devices.rs Node::set_embedded_vera_devices",
        model_ref: "MC_EmbeddedVeraDevices_{Green,Red_RecordsEarly,Red_HeadsFromConfig,Red_Unbounded,Red_PicksAgain}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/tests/embedded_vera/devices.rs a_device_list_set_at_runtime_outlives_a_handover_and_its_return; crates/entry-points/defra-node/tests/embedded_vera/device_rebind.rs a_switch_binds_the_port_the_first_node_bound; crates/engine/vera-embedded/src/host/restart_tests.rs a_restart_binds_the_first_nodes_address_when_configured_for_port_zero; crates/engine/vera-embedded/src/host/tests.rs a_stop_begun_under_a_device_change_drops_the_change",
    },
    Property {
        // A backup's host records the address its active device moved to
        // before it reports it, a start dials the recorded address in place
        // of the configured one, and the record replaces only the
        // configured address it was recorded for, so a backup that follows
        // another device after a switch ignores it.
        family: "Node shutdown order",
        name: "INV_DialsActive / LIVE_WatchEnds: a backup that starts again dials the active device whenever its host's configuration names that device's address or its host was told where the device moved, and a watch that saw a new address records it",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/host/active.rs HostedNode::active_moved, applied, dialed, recorded, load, store; crates/engine/vera-embedded/src/host/device.rs settings",
        model_ref: "MC_EmbeddedVeraActiveAddress_{Green,Red_NotFromRecord,Red_ReportsFirst,Red_Unkeyed}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/tests/embedded_vera/device_terms.rs a_backup_dials_the_address_its_active_device_moved_to_after_its_own_restart; crates/engine/vera-embedded/src/host/active.rs a_backup_starts_against_the_recorded_address, a_record_replaces_only_the_address_it_was_recorded_for",
    },
    Property {
        // Each write of a backup's record of where its active device moved
        // stages it in a file of its own, so two `active_moved` calls that
        // overlap each publish a whole record, and a crash leaves one.
        family: "Node shutdown order",
        name: "INV_RecordWhole / INV_WritesSucceed: the record of the active device's address holds one whole record at every moment, a crash included, and overlapping writes both publish theirs",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/host/active.rs store, Staged::open, Staged::publish, HostedNode::active_moved",
        model_ref: "MC_EmbeddedVeraActiveRecord_{Green,Red_SharedStaging}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera-embedded/src/host/active.rs overlapping_writes_each_publish_a_whole_record, a_stored_record_is_read_back_and_an_unfinished_write_leaves_the_old_one",
    },
    Property {
        // A signed query or transformed route keeps a request-scope permit
        // while its started worker writes, so P2P cannot stop first.
        family: "Node shutdown order",
        name: "INV_CommittedMarked: a signed query or transformed route commits with its durable head marker",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/signed_query/mod.rs execute_with_signing_context; crates/surfaces/http/src/server.rs Server::router; crates/engine/query/src/pooled/mod.rs PooledExecutor::execute_prepared; crates/foundation/workers/src/pool/detached.rs run_on; crates/entry-points/defra-node/src/network.rs NodeEdge::drain_requests",
        model_ref: "MC_SignedRequestDrain_{Green,Red_TaskDeadline,Red_Transform}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/src/signed_query/tests.rs a_signed_query_remains_admitted_past_the_edge_deadline; crates/entry-points/defra-node/tests/unit/verified_create.rs signed_writes_are_refused_once_requests_have_drained; crates/surfaces/http/tests/integration/request_admission.rs a_route_added_by_router_transform_stays_admitted_until_it_ends",
    },
    Property {
        // A transaction guard follows its admitted commit task rather than a
        // caller that can stop waiting while the task still runs.
        family: "Node shutdown order",
        name: "INV_CommitNotAbandoned: cancelling the waiter does not abandon an edge-admitted commit in flight",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/node_core/transaction.rs NodeCore::commit_begun; crates/engine/query/src/txn/guard.rs TransactionGuard::drop; crates/database/db/src/txn/owner/table.rs Table::abandon",
        model_ref: "MC_GuardedCommit_{Green,Red_CallerOwns}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/src/transaction/cancellation_tests.rs cancelling_a_commit_waiter_does_not_abandon_the_running_commit",
    },
    Property {
        // Request admission follows the worker; transaction ownership follows
        // its commit task when the caller gives up waiting.
        family: "Node shutdown order",
        name: "start_keeps_permit / finish_keeps_permit / dropped_waiter_keeps_permit / expired_task_loses_permit / task_guard_survives_cancellation / caller_guard_is_abandoned / begin_open_has_owner / abandoned_begin_is_closed",
        axis: Lean,
        anchor: "crates/entry-points/defra-node/src/signed_query/mod.rs execute_with_signing_context; crates/entry-points/defra-node/src/node_core/transaction.rs NodeCore::commit_begun; crates/foundation/workers/src/pool/detached.rs run_on",
        model_ref: "RequestDrain (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/src/signed_query/tests.rs a_signed_query_remains_admitted_past_the_edge_deadline; crates/surfaces/http/tests/integration/request_admission.rs a_route_added_by_router_transform_stays_admitted_until_it_ends; crates/entry-points/defra-node/src/transaction/cancellation_tests.rs cancelling_a_commit_waiter_does_not_abandon_the_running_commit, cancelling_a_begin_waiter_abandons_the_unreturned_transaction",
    },
    Property {
        // The result of a detached begin abandons its transaction if its
        // caller leaves before receiving the handle.
        family: "Node shutdown order",
        name: "INV_OpenHasOwner: an edge-admitted begin cannot leave an unowned transaction open",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/node_core/transaction.rs NodeCore::begin; crates/engine/query/src/txn/guard.rs TransactionGuard::drop",
        model_ref: "MC_DetachedBegin_{Green,Red_NoResultGuard}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/src/transaction/cancellation_tests.rs cancelling_a_begin_waiter_abandons_the_unreturned_transaction",
    },
];
