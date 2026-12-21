---- MODULE NodeShutdown ----
\* The story, in plain words.
\*
\* A node runs background tasks beside its requests. Three kinds matter here:
\*   * the ACP redrive (acp::redrive_owed), which settles registrations a
\*     previous run left owed. It runs on the worker pool and reads and
\*     writes storage;
\*   * a node service on the network edge (the pinc peer, its event
\*     handler, the replication loop), which also reaches storage;
\*   * a P2P sweep (the governance sweep, the orphan block sweep), which runs
\*     on the worker pool beside the pinc peer and merges or deletes in
\*     storage.
\* Requests (signed queries, HTTP requests, an accepted connection's included)
\* arrive while the node admits them. So do in-process writes: an unsigned
\* Node::execute_request, ScopedNode::execute and the commit of an explicit
\* transaction (TxnNode::commit). A write commits, then registers the durable head marker
\* that owes its head to the replicators; that registration needs P2P not yet
\* shutting down. A caller may also leave an explicit transaction open: an
\* HTTP client gone mid-transaction, or a commit refused at shutdown, whose
\* discard over HTTP is refused too. It holds a store transaction in the
\* registry until something ends it.
\*
\* Shutting the node down runs one sequence (defra-node Node::shutdown
\* in crates/entry-points/defra-node/src/lib.rs, and ShutdownHandle::stop in
\* crates/entry-points/defra-node/src/managed_p2p.rs):
\*   1. abort every task in the node's shutdown set (BackgroundTasks), then
\*      await each one until it let go of storage;
\*   2. stop admitting requests and drain those in flight, up to a deadline
\*      (NodeEdge::drain_requests, crates/entry-points/defra-node/src/network.rs: the
\*      request scope, a child of the node's scope, closes). The HTTP
\*      server is a task of the request scope, not a service: once the scope
\*      stops accepting, its accept loop stops and each connection finishes
\*      the requests in flight and closes (crates/building-blocks/net/src/server.rs serve,
\*      until_closing), so the drain waits for them;
\*   3. shut P2P down (ManagedP2PSystem::stop_transport): stop the services and
\*      await them. From its start no write can register its marker any more;
\*      With the embedded-vera feature the node's own Vera node stops here,
\*      after P2P and before the network drain; that step and its deadline
\*      are modeled apart, in EmbeddedVeraStop.tla, and the switches of the
\*      active device it waits for, in EmbeddedVeraSwitch.tla;
\*   4. stop accepting the rest of the node's network work and drain it, up
\*      to a deadline (NodeEdge::drain). This closes the node's scope, and
\*      with it the request scope if it was still open;
\*   5. end the explicit transactions callers left open
\*      (DbTransactionRegistry::cleanup_stale_transactions with no idle
\*      allowance). Regolith's close waits its whole timeout for a store
\*      transaction still open, then fails;
\*   6. stop the workers: the pool finishes what it admitted and stops, and
\*      its blocking threads run the jobs handed to them and stop (Pool::stop,
\*      PoolShared::all_stopped, Blocking::stopped);
\*   7. close regolith (close_database);
\*   8. flush telemetry, handing the exporter join to the network runtime, or
\*      to a thread of its own when the runtime refuses it;
\*   9. drop the network runtime (NodeEdge::stop_owned).
\* The P2P adapter's RetryTask and FailureRecorder in
\* crates/surfaces/p2p-adapter/src/retry_tasks.rs forward abort and poll to the same
\* edge and worker handles. They wrap completion errors only; the sequence
\* and waits here are unchanged by the public error boundary.
\* An aborted task stops at its next poll: a storage call it is in the middle
\* of finishes first. Awaiting the task is what tells shutdown it is over.
\* P2P waits for a sweep it aborted for TASK_STOP_TIMEOUT only
\* (PincPeerShutdown::shutdown, stop_task): a sweep not over by then is left
\* "abandoned", still told to stop, and P2P's shutdown goes on. Such a sweep
\* runs on the pool, so the pool's stop in step 6 ends it before regolith
\* closes in step 7.
\* The pool's stop has a deadline too (Pool::stop): a task still inside one
\* storage call when it passes keeps its worker, and Database::close goes
\* on to close regolith. A task's storage call runs in a transaction, whose
\* store slot regolith's close waits for (RegolithStore::close, quiesce): the
\* close waits until that call ended, or fails at its own timeout without
\* closing. Once the call ended, the task's worker drops it: an aborted
\* task checks its abort before it polls its job again, so it starts no
\* other call.
\* The compiled-query job task is one of the node's held tasks, on the pool.
\* It hands each round of jobs to one of the pool's blocking threads
\* (run_round in crates/database/db/src/compiled_queries/mod.rs). The round
\* holds the compiled-query runtime, and through it the cache directory's
\* lock, until it returns. Aborting the task ends the task at its next poll,
\* not the round: the blocking thread runs it to its end. The node opened
\* again on the same directory finds that lock free only if no round still
\* runs when shutdown returns (#4109).
\*
\* What must never happen:
\*   1. a task reads or writes storage after regolith closed
\*      - INV_NoStorageAfterClose;
\*   2. a task outlives the step that should have stopped it, because nobody
\*      holds it to stop it - INV_NothingDetached. A sweep P2P aborted and
\*      then stopped waiting for is not detached: it was told to stop, and
\*      the pool's stop ends it;
\*   3. the caller of shutdown runs the exporter join itself
\*      - INV_CallerNeverJoinsExporter;
\*   4. a write the node admitted commits after P2P began shutting down, so
\*      its head marker is never registered - INV_AdmittedWritesMarked. The
\*      one exception is a write that outlived the request drain's deadline:
\*      shutdown stops waiting for it, and its commit is past the promise;
\*   5. regolith's close waits for a transaction a caller left open
\*      - INV_CloseWaitsForNoTransaction;
\*   6. shutdown never finishes - LIVE_ShutdownTerminates;
\*   7. a sweep P2P stopped waiting for is still running when regolith
\*      closes, unless the pool's stop gave up on it and the close waited
\*      for its storage call to end - INV_AbandonedSweepEndsBeforeClose;
\*   8. shutdown returns while a compiled-query round still runs on a
\*      blocking thread, holding the cache lock, unless the pool's stop
\*      deadline gave up on it - INV_CacheFreeOnReturn.
\*
\* The Rust code each guard models:
\*   RedriveInSet    crates/entry-points/defra-node/src/assemble.rs assemble: the
\*                   redrive is a workers::spawn_background task the node pushes
\*                   into BackgroundTasks, instead of drop(network.spawn(..));
\*   AwaitServices   crates/surfaces/p2p-adapter/src/pinc_peer/shutdown.rs shuts down
\*                   Pinc and awaits its endpoint, receive loop and retry work.
\*   DrainDeadline   crates/foundation/edge/src/handle.rs Scope::drain (a drain that
\*                   waits up to `within`);
\*   SlotKeepsHandle crates/entry-points/defra-node/src/lib.rs Node::shutdown, the
\*                   telemetry slot that keeps the handle when the runtime
\*                   refuses the flush;
\*   RequestsFirst   crates/entry-points/defra-node/src/lib.rs Node::shutdown, which drains
\*                   the request scope (NodeEdge::drain_requests) before P2P,
\*                   with every HTTP request run as a task of it
\*                   (crates/surfaces/http/src/server.rs Server::router) with no
\*                   deadline of its own and inside the request timeout, so
\*                   neither a client that goes away nor a timeout ends the
\*                   request's admission before its handler ends. Regression:
\*                   a_transaction_committed_during_shutdown_is_refused_or_keeps_its_head_marker
\*                   in crates/entry-points/defra-node/tests/integration/commit_during_shutdown.rs, and
\*                   crates/surfaces/http/tests/integration/request_admission.rs;
\*   CommitsAdmitted crates/entry-points/defra-node/src/lib.rs Node::as_request, through
\*                   which Node::new_txn, TxnNode::commit, NodeCore::execute_as
\*                   and the unsigned
\*                   execute_prepared_request run as tasks of the request
\*                   scope, as signed queries do with no task deadline (see
\*                   SignedRequestDrain), and with them the ops API's
\*                   NodeCore::begin and NodeCore::commit
\*                   (crates/entry-points/defra-node/src/node_core/transaction.rs). The raw runner()
\*                   is outside the promise, as are the ops that write no
\*                   document head (truncate_collection_as purges, and the
\*                   schema and lens ops);
\*   EndsOpenTransactions crates/entry-points/defra-node/src/lib.rs Node::shutdown, which
\*                   ends the registry's transactions after the node's drain
\*                   and before close_database. Regression:
\*                   a_transaction_left_open_by_a_refused_commit_does_not_stall_shutdown
\*                   in crates/entry-points/defra-node/tests/integration/commit_during_shutdown.rs;
\*   SweepsHeld      crates/surfaces/p2p-adapter/src/pinc_peer/shutdown.rs
\*                   PincPeerShutdown::shutdown, which aborts and awaits each
\*                   sweep it holds when P2P shuts down. PincPeer::start
\*                   (pinc_peer/peer.rs) hands it the governance sweep and
\*                   setup_pinc (crates/entry-points/defra-node/src/pinc_runtime.rs)
\*                   the orphan block sweep, both through
\*                   PincPeerShutdown::hold_sweep, instead of
\*                   drop(start_governance_sweep(..)) and
\*                   drop(start_orphan_sweep(..)), which left the sweep running
\*                   on the pool until the workers stopped. Regression:
\*                   shutdown_ends_a_sweep_held_in_a_merge_before_the_store_closes
\*                   in crates/entry-points/defra-node/tests/integration/pinc_sweep_shutdown.rs;
\*   CloseWaitsForCalls crates/engine/storage/src/backends/regolith/store.rs
\*                   RegolithStore::close, whose quiesce waits, up to the
\*                   close timeout, for every transaction and commit still
\*                   holding a store slot, so regolith never closes under a
\*                   storage call the pool's stop gave up on.
\*   SweepFenced    crates/foundation/workers/src/pool/background.rs until,
\*                   which runs background work through stop_group::fenced:
\*                   a commit holds the work's CommitFence until its
\*                   post-commit work ran, and the abort waits for it, so
\*                   P2P's abort of a sweep lands only before a commit. RED
\*                   MC_NodeShutdown_Red_SweepCutsPostCommit.cfg; test
\*                   an_abort_waits_for_a_durable_retry_commits_post_commit_work
\*                   in crates/engine/storage/src/backends/regolith/post_commit.rs.
\*   StopWaitsBlocking crates/foundation/workers/src/pool/mod.rs
\*                   PoolShared::all_stopped and
\*                   crates/foundation/workers/src/pool/blocking.rs
\*                   Blocking::stopped: the pool's stop (Pool::stop, through
\*                   Database::close) completes only once every blocking
\*                   thread ran the jobs handed to it and stopped, or at its
\*                   deadline. The wait runs on a thread of its own; when the
\*                   OS will not start one, the same wait under the same
\*                   deadline runs on the caller, which is never a worker
\*                   here (a worker's own stop returns before this step), so
\*                   the wait cannot deadlock and no job outlives the stop
\*                   without the deadline passing. Each thread counts itself
\*                   out even when a job's value, or an orphan it drains,
\*                   unwinds while being dropped. RED
\*                   MC_NodeShutdown_Red_BlockingJobOutlivesStop.cfg; tests
\*                   stop_waits_for_a_running_blocking_job_to_drop_what_it_holds
\*                   in crates/foundation/workers/src/pool/tests.rs and
\*                   a_node_closed_and_reopened_two_hundred_times_never_finds_its_cache_locked
\*                   in crates/entry-points/defra-node/tests/integration/compiled_queries.rs.

EXTENDS Naturals  \* numbers, for comparing step positions

CONSTANTS
  RedriveInSet,     \* TRUE: the redrive is held in the shutdown set, on the pool
  AwaitServices,    \* TRUE: shutdown waits for each stopped service to end
  DrainDeadline,    \* TRUE: each drain gives up on requests at its deadline
  SlotKeepsHandle,  \* TRUE: a refused flush keeps its handle for its own thread
  RequestsFirst,    \* TRUE: requests stop and drain before P2P shuts down
  CommitsAdmitted,  \* TRUE: in-process begins and commits are admitted as requests are
  EndsOpenTransactions, \* TRUE: shutdown ends transactions left open
  SweepsHeld,       \* TRUE: P2P's shutdown stops and awaits the sweep
  CloseWaitsForCalls, \* TRUE: regolith's close waits for a storage call still running
  SweepFenced,      \* TRUE: the sweep's abort waits for a commit's post-commit work
  StopWaitsBlocking \* TRUE: the pool's stop waits for its blocking threads' jobs

Tasks == {"redrive", "service", "sweep"}  \* the three background tasks modeled

\* Where each task runs, so what stopping kills it when nobody stopped it first:
\* the pool's workers, or the network runtime. The old redrive ran detached on
\* the network runtime.
Host(t) == IF t = "service" THEN "edge"
           ELSE IF t = "sweep" \/ RedriveInSet THEN "pool" ELSE "edge"

\* Whether the node's shutdown set holds the redrive to abort and await it.
\* The service and the sweep are held by P2P's shutdown instead.
InSet(t) == t = "redrive" /\ RedriveInSet

\* The shutdown steps, numbered in the order the code runs them. The request
\* drain always has its place; without RequestsFirst it closes nothing and
\* waits for nothing, so requests are still admitted while P2P shuts down.
Order == [Running |-> 1, Abort |-> 2, Await |-> 3, Requests |-> 4, P2P |-> 5,
          Drain |-> 6, EndTxns |-> 7, StopWorkers |-> 8, CloseStore |-> 9,
          Flush |-> 10, DropRuntime |-> 11, Done |-> 12]

\* The position of a step in that order.
Pos(p) == Order[p]

\* The step that should have ended task t: the wait for the node's own
\* tasks, or P2P's shutdown for the service and the sweep.
StoppedBy(t) == IF t \in {"service", "sweep"} THEN "P2P" ELSE "Await"

VARIABLES
  phase,          \* which shutdown step the node is at
  status,         \* per task: "running", "stopping" (aborted), "abandoned"
                  \* (aborted, and its stop's wait timed out) or "done"
  inOp,           \* per task: TRUE while it is in the middle of a storage call
  inflight,       \* how many requests are in flight (0 or 1)
  commits,        \* how many in-process writes are in flight (0 or 1)
  admitting,      \* TRUE while the node admits requests
  overdue,        \* TRUE once the request drain gave up on a write
  markerLost,     \* TRUE once a write committed with P2P going down
  p2pDown,        \* TRUE once P2P began shutting down
  deadlinePassed, \* TRUE once the current drain's deadline went by
  storeOpen,      \* TRUE until regolith closes
  txnOpen,        \* TRUE while a transaction a caller left open is in the registry
  closeWaited,    \* TRUE once regolith's close waited out its timeout for one
  flush,          \* telemetry: "pending", "thread" (on its own thread) or "done"
  callerJoined,   \* TRUE if the shutdown caller ran the exporter join itself
  poolGaveUp,     \* TRUE once the pool's stop deadline passed on a task in a call or a blocking job
  closeFailed,    \* TRUE once regolith's close timed out waiting for a call
  sweepWrite,     \* the sweep's one merge: "none" (not committed),
                  \* "committed" (durable, post-commit work still to run) or
                  \* "settled" (its post-commit work ran)
  cut,            \* TRUE once the sweep's abort ended it between the two
  round           \* the compiled-query round on a blocking thread: "none"
                  \* (not started), "running" (holding the cache lock) or
                  \* "done" (returned, the lock let go)

writeVars == <<sweepWrite, cut, round>> \* what outlives an abort: the sweep's merge, the round
taskVars == <<status, inOp, writeVars>>                         \* the tasks
reqVars == <<inflight, commits, admitting, overdue, markerLost>> \* requests
endVars == <<storeOpen, txnOpen, closeWaited, flush, callerJoined, poolGaveUp,
             closeFailed>>                                 \* the end
vars == <<phase, taskVars, reqVars, p2pDown, deadlinePassed, endVars>> \* all

TypeOK ==
  /\ phase \in DOMAIN Order                              \* a known step
  /\ status \in [Tasks -> {"running", "stopping", "abandoned", "done"}] \* a known task state
  /\ inOp \in [Tasks -> BOOLEAN]                         \* a flag per task
  /\ inflight \in 0..1                                   \* at most one request
  /\ commits \in 0..1                                    \* at most one write
  /\ admitting \in BOOLEAN                               \* a flag
  /\ overdue \in BOOLEAN                                 \* a flag
  /\ markerLost \in BOOLEAN                              \* a flag
  /\ p2pDown \in BOOLEAN                                 \* a flag
  /\ deadlinePassed \in BOOLEAN                          \* a flag
  /\ storeOpen \in BOOLEAN                               \* a flag
  /\ txnOpen \in BOOLEAN                                 \* a flag
  /\ closeWaited \in BOOLEAN                             \* a flag
  /\ flush \in {"pending", "thread", "done"}             \* a known flush state
  /\ callerJoined \in BOOLEAN                            \* a flag
  /\ poolGaveUp \in BOOLEAN                              \* a flag
  /\ closeFailed \in BOOLEAN                             \* a flag
  /\ sweepWrite \in {"none", "committed", "settled"}     \* a known merge state
  /\ cut \in BOOLEAN                                     \* a flag
  /\ round \in {"none", "running", "done"}               \* a known round state

Init ==
  /\ phase = "Running"                       \* the node is serving
  /\ status = [t \in Tasks |-> "running"]    \* every task runs
  /\ inOp = [t \in Tasks |-> FALSE]          \* none is in a storage call
  /\ inflight = 0                            \* no request yet
  /\ commits = 0                             \* no in-process write yet
  /\ admitting = TRUE                        \* requests are admitted
  /\ overdue = FALSE                         \* no write was given up on
  /\ markerLost = FALSE                      \* no write lost its marker
  /\ p2pDown = FALSE                         \* P2P runs
  /\ deadlinePassed = FALSE                  \* no drain has started
  /\ storeOpen = TRUE                        \* regolith is open
  /\ txnOpen = FALSE                         \* no transaction left open yet
  /\ closeWaited = FALSE                     \* the close waited for nothing
  /\ flush = "pending"                       \* telemetry not flushed yet
  /\ callerJoined = FALSE                    \* the caller joined nothing
  /\ poolGaveUp = FALSE                      \* the pool has not stopped
  /\ closeFailed = FALSE                     \* regolith has not closed
  /\ sweepWrite = "none"                     \* the sweep committed nothing yet
  /\ cut = FALSE                             \* nothing was cut
  /\ round = "none"                          \* no round started yet

\* ---- What tasks and requests do on their own ----

\* A running task starts a storage call. It does not look at whether regolith
\* is open: nothing in a task can know that, so the shutdown order must.
BeginOp(t) ==
  /\ status[t] = "running"                   \* only a task not yet aborted
  /\ ~inOp[t]                                \* one call at a time
  /\ ~(poolGaveUp /\ Host(t) = "pool")       \* and whose pool still polls it
  /\ inOp' = [inOp EXCEPT ![t] = TRUE]       \* it is now inside storage
  /\ UNCHANGED <<phase, status, reqVars, p2pDown, deadlinePassed, endVars, writeVars>>

\* The storage call returns.
EndOp(t) ==
  /\ inOp[t]                                 \* it was inside storage
  /\ inOp' = [inOp EXCEPT ![t] = FALSE]      \* now it is out
  /\ UNCHANGED <<phase, status, reqVars, p2pDown, deadlinePassed, endVars, writeVars>>

\* An aborted task reaches its next poll outside a storage call and ends,
\* whether or not anyone still waits for it. With SweepFenced the sweep's
\* commit fence holds the abort off while a commit's post-commit work is
\* still to run (workers::Background's until, stop_group::fenced).
Finish(t) ==
  /\ status[t] \in {"stopping", "abandoned"} \* it was aborted
  /\ ~inOp[t]                                \* its current call is over
  /\ (t = "sweep" /\ SweepFenced) => sweepWrite # "committed" \* MUTATION sweep_fenced: no fence
  /\ status' = [status EXCEPT ![t] = "done"] \* it has ended
  /\ cut' = (cut \/ (t = "sweep" /\ sweepWrite = "committed")) \* cut between them
  /\ UNCHANGED <<phase, inOp, reqVars, p2pDown, deadlinePassed, endVars,
                 sweepWrite, round>>

\* The sweep's merge commits inside its storage call: durable from here. It
\* may be aborted already; the abort lands at its next poll, after this.
SweepCommits ==
  /\ inOp["sweep"]                          \* inside its storage call
  /\ status["sweep"] # "done"               \* the sweep still runs
  /\ sweepWrite = "none"                    \* keep the instance small: one merge
  /\ sweepWrite' = "committed"              \* durable; post-commit work to run
  /\ UNCHANGED <<phase, status, inOp, cut, round, reqVars, p2pDown,
                 deadlinePassed, endVars>>

\* The committed merge's post-commit work runs (composite release, ACP
\* registration, field-block finalization, events) on the sweep's polls.
SweepSettles ==
  /\ sweepWrite = "committed"               \* post-commit work is due
  /\ status["sweep"] # "done"               \* and the sweep still runs it
  /\ sweepWrite' = "settled"                \* it ran
  /\ UNCHANGED <<phase, status, inOp, cut, round, reqVars, p2pDown,
                 deadlinePassed, endVars>>

\* The compiled-query job task hands a round of jobs to a blocking thread,
\* until shutdown aborts the task. The round holds the cache lock from here.
StartRound ==
  /\ Pos(phase) <= Pos("Abort")              \* the job task is not aborted yet
  /\ round = "none"                          \* keep the instance small: one round
  /\ round' = "running"                      \* a blocking thread runs it
  /\ UNCHANGED <<phase, status, inOp, sweepWrite, cut, reqVars, p2pDown,
                 deadlinePassed, endVars>>

\* The round returns and drops the runtime it held, letting go of the cache
\* lock. The task's abort does not end it early: only this does.
EndRound ==
  /\ round = "running"                       \* it was running
  /\ round' = "done"                         \* it returned
  /\ UNCHANGED <<phase, status, inOp, sweepWrite, cut, reqVars, p2pDown,
                 deadlinePassed, endVars>>

\* A request arrives while the node still admits them.
Arrive ==
  /\ admitting                               \* admission is open
  /\ inflight = 0                            \* keep the instance small
  /\ inflight' = 1                           \* one request in flight
  /\ UNCHANGED <<phase, taskVars, commits, admitting, overdue, markerLost,
                 p2pDown, deadlinePassed, endVars>>

\* An in-process write starts: admitted while the node admits requests, or,
\* unadmitted, any time the store is still open.
ArriveCommit ==
  /\ IF CommitsAdmitted THEN admitting       \* through the request scope
     ELSE storeOpen                          \* or straight to the runner
  /\ commits = 0                             \* keep the instance small
  /\ commits' = 1                            \* one write in flight
  /\ UNCHANGED <<phase, taskVars, inflight, admitting, overdue, markerLost,
                 p2pDown, deadlinePassed, endVars>>

\* The in-process write commits; its marker is registered only if P2P is not
\* yet going down.
CompleteCommit ==
  /\ commits = 1                             \* there is one
  /\ commits' = 0                            \* and it committed
  /\ markerLost' = (markerLost \/ p2pDown)   \* committed with no marker
  /\ UNCHANGED <<phase, taskVars, inflight, admitting, overdue, p2pDown,
                 deadlinePassed, endVars>>

\* A request completes, committing its write; its marker is registered only
\* if P2P is not yet going down. Nothing forces this: a request may hang.
Complete ==
  /\ inflight = 1                            \* there is one
  /\ inflight' = 0                           \* and it is done
  /\ markerLost' = (markerLost \/ p2pDown)   \* committed with no marker
  /\ UNCHANGED <<phase, taskVars, commits, admitting, overdue, p2pDown,
                 deadlinePassed, endVars>>

\* A caller begins an explicit transaction and leaves it open: admitted while
\* the node admits requests, or, unadmitted, any time the store is open.
BeginTxn ==
  /\ IF CommitsAdmitted THEN admitting ELSE storeOpen \* where it may begin
  /\ ~txnOpen                                \* keep the instance small
  /\ txnOpen' = TRUE                         \* it holds a store transaction
  /\ UNCHANGED <<phase, taskVars, reqVars, p2pDown, deadlinePassed, storeOpen,
                 closeWaited, flush, callerJoined, poolGaveUp, closeFailed>>

\* The telemetry thread of its own finishes the exporter join.
ThreadFlush ==
  /\ flush = "thread"                        \* the join was handed to it
  /\ flush' = "done"                         \* and it ran there
  /\ UNCHANGED <<phase, taskVars, reqVars, p2pDown, deadlinePassed, storeOpen,
                 txnOpen, closeWaited, callerJoined, poolGaveUp, closeFailed>>

\* Time passes during a drain until its deadline.
DeadlinePasses ==
  /\ phase \in {"Requests", "Drain"}         \* only a drain has a deadline
  /\ DrainDeadline                           \* and only if it sets one
  /\ ~deadlinePassed                         \* it passes once per drain
  /\ deadlinePassed' = TRUE                  \* now it has
  /\ UNCHANGED <<phase, taskVars, reqVars, p2pDown, endVars>>

\* ---- The shutdown sequence ----

\* Someone calls shutdown.
Begin ==
  /\ phase = "Running"                       \* the node was serving
  /\ phase' = "Abort"                        \* shutdown starts
  /\ UNCHANGED <<taskVars, reqVars, p2pDown, deadlinePassed, endVars>>

\* Every task the node's shutdown set holds is aborted; a task it does not
\* hold keeps running.
Abort ==
  /\ phase = "Abort"                         \* this step
  /\ status' = [t \in Tasks |->              \* for each task:
                  IF InSet(t) /\ status[t] = "running"
                  THEN "stopping"            \* held: told to stop
                  ELSE status[t]]            \* not held: nobody tells it
  /\ phase' = "Await"                        \* next: wait for them
  /\ UNCHANGED <<inOp, reqVars, p2pDown, deadlinePassed, endVars, writeVars>>

\* Shutdown waits until every task it holds has ended.
Await ==
  /\ phase = "Await"                         \* this step
  /\ \A t \in Tasks : InSet(t) => status[t] = "done" \* those ended
  /\ phase' = "Requests"                     \* next: the requests
  /\ UNCHANGED <<taskVars, reqVars, p2pDown, deadlinePassed, endVars>>

\* Work the drains count: requests, and admitted in-process writes.
Pending == inflight + (IF CommitsAdmitted THEN commits ELSE 0)

\* The request drain stops admission and ends when nothing is in flight, or at
\* its deadline, giving up on the work still in flight. Without
\* RequestsFirst requests share the node's scope and nothing happens here.
Requests ==
  /\ phase = "Requests"                      \* this step
  /\ IF RequestsFirst
     THEN /\ Pending = 0 \/ deadlinePassed   \* drained, or out of time
          /\ admitting' = FALSE              \* no request admitted any more
          /\ overdue' = (overdue \/ Pending > 0) \* given up on, if any is left
     ELSE UNCHANGED <<admitting, overdue>>   \* requests keep coming
  /\ deadlinePassed' = FALSE                 \* the next drain has its own
  /\ phase' = "P2P"                          \* next: P2P
  /\ UNCHANGED <<taskVars, inflight, commits, markerLost, p2pDown, endVars>>

\* P2P's shutdown starts: no write registers its marker from here on, the
\* service is told to stop, and so is the sweep when P2P holds it.
P2PStart ==
  /\ phase = "P2P"                           \* this step
  /\ ~p2pDown                                \* it has not started
  /\ p2pDown' = TRUE                         \* P2P is going down
  /\ status' = [t \in Tasks |->              \* for each task:
                  IF (t = "service" \/ (t = "sweep" /\ SweepsHeld))
                     /\ status[t] = "running"
                  THEN "stopping"            \* P2P's: told to stop
                  ELSE status[t]]            \* any other: left as it is
  /\ UNCHANGED <<phase, inOp, reqVars, deadlinePassed, endVars, writeVars>>

\* P2P's wait for the sweep it aborted passes TASK_STOP_TIMEOUT before the
\* sweep ended (a storage call that runs long, a busy worker): P2P stops
\* waiting for it, and the sweep stays told to stop.
SweepStopTimesOut ==
  /\ phase = "P2P"                           \* during P2P's shutdown
  /\ p2pDown                                 \* which started
  /\ SweepsHeld                              \* and waits for the sweep
  /\ status["sweep"] = "stopping"            \* which has not ended yet
  /\ status' = [status EXCEPT !["sweep"] = "abandoned"] \* waited for no more
  /\ UNCHANGED <<phase, inOp, reqVars, p2pDown, deadlinePassed, endVars, writeVars>>

\* P2P's shutdown returns, once the service ended if it waits for it, and
\* once the sweep it holds ended or its wait for it timed out.
P2PEnd ==
  /\ phase = "P2P"                           \* this step
  /\ p2pDown                                 \* it started
  /\ AwaitServices => status["service"] = "done" \* and the service is over
  /\ SweepsHeld => status["sweep"] \in {"done", "abandoned"} \* and the sweep, or its wait timed out
  /\ phase' = "Drain"                        \* next: the node's drain
  /\ UNCHANGED <<taskVars, reqVars, p2pDown, deadlinePassed, endVars>>

\* The node's drain closes its scope, the request scope with it, and ends when
\* nothing is in flight, or when its deadline passed.
Drain ==
  /\ phase = "Drain"                         \* this step
  /\ Pending = 0 \/ deadlinePassed           \* drained, or out of time
  /\ admitting' = FALSE                      \* no request admitted any more
  /\ deadlinePassed' = FALSE                 \* the next drain has its own
  /\ phase' = "EndTxns"                      \* next: transactions left open
  /\ UNCHANGED <<taskVars, inflight, commits, overdue, markerLost, p2pDown,
                 endVars>>

\* Shutdown ends the transactions left open, while their workers still run.
EndTxns ==
  /\ phase = "EndTxns"                       \* this step
  /\ IF EndsOpenTransactions
     THEN txnOpen' = FALSE                   \* each one ended
     ELSE UNCHANGED txnOpen                  \* left in the registry
  /\ phase' = "StopWorkers"                  \* next: the pool
  /\ UNCHANGED <<taskVars, reqVars, p2pDown, deadlinePassed, storeOpen,
                 closeWaited, flush, callerJoined, poolGaveUp, closeFailed>>

\* The pool stops. A background task still on it is dropped with its worker,
\* and that drop consults no commit fence: only P2P's abort waits for one, so
\* a sweep the pool stops can end inside a commit's post-commit work. That is
\* why the promise below is about the abort, not about every stop. With
\* StopWaitsBlocking the stop also waits until each blocking thread returned
\* from its job, so a compiled-query round has let go of the cache lock.
StopWorkers ==
  /\ phase = "StopWorkers"                   \* this step
  /\ \A t \in Tasks : Host(t) = "pool" => ~inOp[t] \* every worker reached a poll
  /\ StopWaitsBlocking => round # "running"  \* MUTATION stop_waits_blocking: no wait
  /\ status' = [t \in Tasks |->              \* each task the pool hosts ends
                  IF Host(t) = "pool" THEN "done" ELSE status[t]]
  /\ inOp' = [t \in Tasks |->                \* and is out of storage
                IF Host(t) = "pool" THEN FALSE ELSE inOp[t]]
  /\ phase' = "CloseStore"                   \* next: regolith
  /\ UNCHANGED <<reqVars, p2pDown, deadlinePassed, endVars, writeVars>>

\* The pool's stop deadline passes with a pool task still inside one storage
\* call, or, when the stop waits for them, a blocking thread still in its
\* job: that task keeps its worker and that job its thread, every other pool
\* task ends, and the database goes on to close regolith.
StopWorkersTimesOut ==
  /\ phase = "StopWorkers"                   \* this step
  /\ \/ \E t \in Tasks : Host(t) = "pool" /\ inOp[t] \* a worker is still in a call
     \/ StopWaitsBlocking /\ round = "running"      \* or a blocking thread in its job
  /\ status' = [t \in Tasks |->              \* each pool task out of storage ends
                  IF Host(t) = "pool" /\ ~inOp[t] THEN "done" ELSE status[t]]
  /\ poolGaveUp' = TRUE                      \* the pool gave up on the rest
  /\ phase' = "CloseStore"                   \* next: regolith
  /\ UNCHANGED <<inOp, reqVars, p2pDown, deadlinePassed, storeOpen, txnOpen,
                 closeWaited, flush, callerJoined, closeFailed, writeVars>>

\* A task the pool gave up on finishes its storage call, and its worker drops
\* it at its next poll: it was aborted, or the worker stops.
WorkerDrops(t) ==
  /\ poolGaveUp                              \* the pool gave up on its worker
  /\ Host(t) = "pool"                        \* a pool task
  /\ ~inOp[t]                                \* out of its storage call
  /\ status[t] # "done"                      \* not ended yet
  /\ status' = [status EXCEPT ![t] = "done"] \* dropped
  /\ UNCHANGED <<phase, inOp, reqVars, p2pDown, deadlinePassed, endVars, writeVars>>

\* A storage call still running from a task the pool gave up on.
CallLeft == poolGaveUp /\ \E t \in Tasks : Host(t) = "pool" /\ inOp[t]

\* Regolith closes, after waiting out its timeout for a transaction still
\* open. It waits for a storage call still running, holding its slot.
CloseStore ==
  /\ phase = "CloseStore"                    \* this step
  /\ CloseWaitsForCalls => ~CallLeft         \* no call still holds a slot
  /\ storeOpen' = FALSE                      \* storage is gone
  /\ closeWaited' = (closeWaited \/ txnOpen) \* waited out its timeout for one
  /\ phase' = "Flush"                        \* next: telemetry
  /\ UNCHANGED <<taskVars, reqVars, p2pDown, deadlinePassed, txnOpen, flush,
                 callerJoined, poolGaveUp, closeFailed>>

\* Regolith's close times out waiting for that call and fails: the store is
\* not closed under it.
CloseTimesOut ==
  /\ phase = "CloseStore"                    \* this step
  /\ CloseWaitsForCalls /\ CallLeft          \* still waiting for a call
  /\ closeFailed' = TRUE                     \* the close failed
  /\ phase' = "Flush"                        \* next: telemetry
  /\ UNCHANGED <<taskVars, reqVars, p2pDown, deadlinePassed, storeOpen, txnOpen,
                 closeWaited, flush, callerJoined, poolGaveUp>>

\* The runtime runs the flush on one of its blocking threads.
FlushAccepted ==
  /\ phase = "Flush"                         \* this step
  /\ flush' = "done"                         \* flushed off the caller
  /\ phase' = "DropRuntime"                  \* next: the runtime
  /\ UNCHANGED <<taskVars, reqVars, p2pDown, deadlinePassed, storeOpen,
                 txnOpen, closeWaited, callerJoined, poolGaveUp, closeFailed>>

\* The runtime refuses the flush. With the slot, the handle goes to a thread of
\* its own; without it, the refused closure drops the handle on the caller,
\* whose drop runs the join right there.
FlushRefused ==
  /\ phase = "Flush"                         \* this step
  /\ IF SlotKeepsHandle
     THEN /\ flush' = "thread"               \* handed to its own thread
          /\ UNCHANGED callerJoined          \* the caller waits for nothing
     ELSE /\ flush' = "done"                 \* flushed, but by the caller
          /\ callerJoined' = TRUE            \* the caller ran the join
  /\ phase' = "DropRuntime"                  \* next: the runtime
  /\ UNCHANGED <<taskVars, reqVars, p2pDown, deadlinePassed, storeOpen,
                 txnOpen, closeWaited, poolGaveUp, closeFailed>>

\* The network runtime goes, and with it every task and request on it.
DropRuntime ==
  /\ phase = "DropRuntime"                   \* this step
  /\ status' = [t \in Tasks |->              \* each task the runtime hosts ends
                  IF Host(t) = "edge" THEN "done" ELSE status[t]]
  /\ inOp' = [t \in Tasks |->                \* and is out of storage
                IF Host(t) = "edge" THEN FALSE ELSE inOp[t]]
  /\ inflight' = 0                           \* a hung request is cancelled
  /\ commits' = IF CommitsAdmitted THEN 0 ELSE commits \* and an admitted write
  /\ phase' = "Done"                         \* shutdown returns
  /\ UNCHANGED <<admitting, overdue, markerLost, p2pDown, deadlinePassed,
                 endVars, writeVars>>

\* Any one thing happens.
Next ==
  \/ \E t \in Tasks : BeginOp(t) \/ EndOp(t) \/ Finish(t) \/ WorkerDrops(t) \* a task acts
  \/ SweepCommits \/ SweepSettles                         \* the sweep's merge
  \/ StartRound \/ EndRound                               \* the compiled-query round
  \/ Arrive \/ Complete \/ ArriveCommit \/ CompleteCommit  \* requests, writes
  \/ BeginTxn                                             \* a transaction left open
  \/ ThreadFlush \/ DeadlinePasses \/ SweepStopTimesOut    \* time and threads
  \/ Begin \/ Abort \/ Await \/ Requests \/ P2PStart       \* shutdown steps
  \/ P2PEnd \/ Drain \/ EndTxns \/ StopWorkers \/ StopWorkersTimesOut
  \/ CloseStore \/ CloseTimesOut
  \/ FlushAccepted \/ FlushRefused \/ DropRuntime

\* Fairness: shutdown is called and each of its steps is taken once possible;
\* a storage call returns; an aborted task reaches its next poll; time passes;
\* a thread runs. A request is not promised to complete.
Spec ==
  /\ Init                                             \* start serving
  /\ [][Next]_vars                                    \* then take steps
  /\ WF_vars(Begin)                                   \* shutdown is called
  /\ WF_vars(Abort) /\ WF_vars(Await) /\ WF_vars(Requests) \* steps proceed
  /\ WF_vars(P2PStart) /\ WF_vars(P2PEnd) /\ WF_vars(Drain)
  /\ WF_vars(EndTxns) /\ WF_vars(StopWorkers \/ StopWorkersTimesOut)
  /\ WF_vars(CloseStore \/ CloseTimesOut)
  /\ WF_vars(FlushAccepted \/ FlushRefused) /\ WF_vars(DropRuntime)
  /\ \A t \in Tasks : WF_vars(EndOp(t)) /\ WF_vars(Finish(t)) \* tasks move
  /\ \A t \in Tasks : WF_vars(WorkerDrops(t))
  /\ WF_vars(SweepSettles)                            \* post-commit work runs
  /\ WF_vars(EndRound)                                \* a blocking job returns
  /\ WF_vars(DeadlinePasses) /\ WF_vars(ThreadFlush)  \* time and threads

\* ---- What must hold ----

\* No task is inside storage once regolith closed.
INV_NoStorageAfterClose == \A t \in Tasks : inOp[t] => storeOpen

\* Once shutdown is past the step that should have ended a task, that task is
\* not left running or stopping: it was held, stopped and waited for. The one
\* exception is a sweep P2P aborted whose wait timed out: it was held and told
\* to stop, and only the wait for it gave up.
INV_NothingDetached ==
  \A t \in Tasks : Pos(phase) > Pos(StoppedBy(t)) =>
    \/ status[t] = "done"                           \* stopped and waited for
    \/ t = "sweep" /\ status[t] = "abandoned"       \* stopped, wait timed out

\* A sweep P2P stopped waiting for is over before regolith closes: it runs on
\* the pool, whose stop comes first. When the pool's stop gave up on it, the
\* close came only once its storage call ended, and it starts no other.
INV_AbandonedSweepEndsBeforeClose ==
  (status["sweep"] = "abandoned" /\ ~storeOpen) => poolGaveUp /\ ~inOp["sweep"]

\* P2P's abort of the sweep never ends it between a merge's durable commit
\* and that commit's post-commit work: a replay would find the block merged
\* and never run that work again.
INV_AbortNeverCutsPostCommit == ~cut

\* When shutdown returns, no compiled-query round still holds the cache lock
\* on a blocking thread, so the node opened again on the same directory finds
\* it free; the one exception is a round the pool's stop deadline gave up on.
INV_CacheFreeOnReturn == (phase = "Done" /\ round = "running") => poolGaveUp

\* The shutdown caller never runs the exporter join itself.
INV_CallerNeverJoinsExporter == ~callerJoined

\* Every write registered its head marker, unless shutdown gave up on it at
\* the request drain's deadline.
INV_AdmittedWritesMarked == markerLost => overdue

\* Regolith's close never waits for a transaction a caller left open.
INV_CloseWaitsForNoTransaction == ~closeWaited

\* Shutdown always returns.
LIVE_ShutdownTerminates == <>(phase = "Done")

====
