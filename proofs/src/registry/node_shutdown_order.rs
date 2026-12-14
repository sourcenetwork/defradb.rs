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
        bound_by: "crates/entry-points/defra-node/tests/pinc_sweep_shutdown.rs shutdown_ends_a_sweep_held_in_a_merge_before_the_store_closes",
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
        // directory's lock, so no round holds that lock once the node's
        // shutdown returns: dropping the node then frees it, and the node
        // opened again on the same directory finds it free. The wait is the
        // caller's own when the waiting thread cannot start, under the same
        // deadline, and the latch is counted out by each thread even when a
        // job's value or an orphan it drains unwinds while being dropped.
        family: "Node shutdown order",
        name: "INV_CacheFreeOnReturn: when shutdown returns, no compiled-query round on a blocking thread still holds the cache lock, unless the pool's stop deadline gave up on it",
        axis: Tla,
        anchor: "crates/foundation/workers/src/pool/mod.rs PoolShared::all_stopped, Pool::stop, Pool::stopped; crates/foundation/workers/src/pool/blocking.rs Blocking::stopped; crates/database/db/src/compiled_queries/mod.rs run_round",
        model_ref: "MC_NodeShutdown_{Green,Red_BlockingJobOutlivesStop}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/foundation/workers/src/pool/tests.rs stop_waits_for_a_running_blocking_job_to_drop_what_it_holds, a_blocking_jobs_panicking_destructor_does_not_hold_the_stop; crates/entry-points/defra-node/tests/compiled_queries.rs a_node_closed_and_reopened_two_hundred_times_never_finds_its_cache_locked",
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
        // A signed query or transformed route keeps a request-scope permit
        // while its started worker writes, so P2P cannot stop first.
        family: "Node shutdown order",
        name: "INV_CommittedMarked: a signed query or transformed route commits with its durable head marker",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/signed_query/mod.rs execute_with_signing_context; crates/surfaces/http/src/server.rs Server::router; crates/engine/query/src/pooled/mod.rs PooledExecutor::execute_prepared; crates/foundation/workers/src/pool/detached.rs run_on; crates/entry-points/defra-node/src/network.rs NodeEdge::drain_requests",
        model_ref: "MC_SignedRequestDrain_{Green,Red_TaskDeadline,Red_Transform}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/src/signed_query/tests.rs a_signed_query_remains_admitted_past_the_edge_deadline; crates/entry-points/defra-node/tests/unit/verified_create.rs signed_writes_are_refused_once_requests_have_drained; crates/surfaces/http/tests/request_admission.rs a_route_added_by_router_transform_stays_admitted_until_it_ends",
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
        bound_by: "crates/entry-points/defra-node/src/signed_query/tests.rs a_signed_query_remains_admitted_past_the_edge_deadline; crates/surfaces/http/tests/request_admission.rs a_route_added_by_router_transform_stays_admitted_until_it_ends; crates/entry-points/defra-node/src/transaction/cancellation_tests.rs cancelling_a_commit_waiter_does_not_abandon_the_running_commit, cancelling_a_begin_waiter_abandons_the_unreturned_transaction",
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
