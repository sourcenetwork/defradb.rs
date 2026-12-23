---- MODULE P2PMergeStop ----
\* The story, in plain words.
\*
\* P2P's replication loop hands each merge to the database's worker pool
\* (PooledMergeHandler in crates/database/db/src/merge/pooled.rs). A merge
\* waits in a worker's queue, starts, and runs a storage transaction. Some
\* merges never end on their own: a merge validator that never answers holds
\* its merge forever, though it still lets the worker poll it.
\*
\* The node shuts down (PincPeerShutdown::shutdown in
\* crates/surfaces/p2p-adapter/src/pinc_peer/shutdown.rs, then Node::shutdown):
\*   1. P2P stops the merges it handed to the pool (StopGroup::stop);
\*   2. P2P waits, up to TASK_STOP_TIMEOUT, until none is left
\*      (StopGroup::stopped);
\*   3. the node drains the rest of its work;
\*   4. the database starts to close (Database::close sets its closed flag),
\*      its pool stops once every task it admitted ended, and the store
\*      closes.
\* A stopped merge ends at its next poll: its transaction is dropped, which
\* rolls its writes back (RegolithTxn::drop). Its block keeps P2P's durable
\* pending record, so the next start merges it again.
\*
\* A merge that committed is different: its writes are durable, and the
\* work it registered for after its commit (events, ACP registration,
\* replica settlement, releasing the merged composite) still has to run. A
\* replay finds the block already merged and does not rebuild that work, so
\* a stop must never cut it off: from its commit until that work ended, the
\* merge holds its member's commit fence and the stop waits.
\*
\* A worker may be busy with another merge stuck in a storage call, so a
\* merge can still sit in its queue when P2P's wait gives up. The node goes
\* on; when the worker reaches that merge it runs nothing, and the pool's
\* stop waits for that before the store closes.
\*
\* What must never happen:
\*   1. a merge P2P started is still running when the database starts to
\*      close, unless P2P's wait timed out on a merge stuck in one storage
\*      call - INV_HeldMergeEndsBeforeClose;
\*   2. a merge stopped before it committed leaves its block neither merged
\*      nor pending for the next start - INV_NothingLost;
\*   2b. a merge that committed ends without its post-commit work done -
\*      INV_CommittedWorkCompletes;
\*   3. the store closes with a merge still running - INV_NoMergeAfterStoreClose;
\*   4. shutdown never finishes - LIVE_ShutdownTerminates.
\*
\* The Rust code each guard models:
\*   StopEndsJob       crates/foundation/workers/src/stop_group.rs Member::run,
\*                     which polls the group's stop before the merge on every
\*                     poll, so a stopped merge ends at its next poll and one
\*                     that starts after the stop runs nothing. Without it
\*                     a merge runs to its end (workers::run_on's contract);
\*   WaitForMerges     crates/surfaces/p2p-adapter/src/pinc_peer/shutdown.rs
\*                     PincPeerShutdown::shutdown, which awaits
\*                     StopGroup::stopped before P2P's shutdown returns;
\*   CountQueued       crates/database/db/src/merge/pooled.rs, which takes
\*                     each merge's StopGroup::member before it submits the
\*                     merge, so a merge still queued counts as live;
\*   KeepRecordOnAbort crates/database/p2p/src/sync/replication/handlers.rs,
\*                     where a block's pending record is released only on a
\*                     merge outcome; a merge that errors (a stopped one
\*                     returns workers::Error::ShutDown) keeps it;
\*   FenceCommit       crates/engine/storage/src/backends/regolith/retry.rs
\*                     transact and transaction.rs RegolithTxn::commit, which
\*                     hold workers::CommitFence from the commit until its
\*                     post-commit work ended, and Member::run, which lets a
\*                     stop end the job only while no commit holds the fence.
\* Regression: p2p_merge_shutdown::shutdown_ends_a_replication_merge_held_in_a_validator_before_the_close
\* in crates/entry-points/defra-node/tests/integration/p2p_merge_shutdown.rs, the testo
\* net::p2p_merge_shutdown scenario, and for FenceCommit
\* a_stop_waits_for_a_durable_retry_commits_post_commit_work and
\* a_stop_waits_for_a_durable_commits_post_commit_work in
\* crates/engine/storage/src/backends/regolith/post_commit.rs.

EXTENDS Naturals  \* numbers, for the step order

CONSTANTS
  Jobs,              \* the merges P2P may hand to the pool
  StopEndsJob,       \* TRUE: a stopped merge ends at its next poll
  WaitForMerges,     \* TRUE: P2P waits for its merges before it returns
  CountQueued,       \* TRUE: a queued merge counts as live for that wait
  KeepRecordOnAbort, \* TRUE: a stopped merge keeps its block's pending record
  FenceCommit        \* TRUE: a stop waits while a commit's post-commit work runs

\* The shutdown steps, numbered in the order the code runs them.
Order == [Running |-> 1, Stop |-> 2, Wait |-> 3, Drain |-> 4, Close |-> 5,
          Done |-> 6]

VARIABLES
  phase,       \* which shutdown step the node is at
  status,      \* per merge: "idle" (not handed over), "queued", "running",
               \* "postCommit" (committed, its after-commit work running) or "done"
  inCall,      \* per merge: TRUE while it is inside one storage call
  committed,   \* per merge: TRUE once its transaction committed
  pending,     \* per merge: TRUE while its block's durable pending record exists
  followUp,    \* per merge: TRUE once its post-commit work ran to its end
  stopped,     \* TRUE once P2P stopped its merges
  waitTimedOut \* TRUE if P2P's wait gave up on a merge stuck in a storage call

vars == <<phase, status, inCall, committed, pending, followUp, stopped, waitTimedOut>> \* all

TypeOK ==
  /\ phase \in DOMAIN Order                                  \* a known step
  /\ status \in [Jobs -> {"idle", "queued", "running", "postCommit", "done"}] \* a known merge state
  /\ inCall \in [Jobs -> BOOLEAN]                             \* a flag per merge
  /\ committed \in [Jobs -> BOOLEAN]                          \* a flag per merge
  /\ pending \in [Jobs -> BOOLEAN]                            \* a flag per merge
  /\ followUp \in [Jobs -> BOOLEAN]                           \* a flag per merge
  /\ stopped \in BOOLEAN                                      \* a flag
  /\ waitTimedOut \in BOOLEAN                                 \* a flag

Init ==
  /\ phase = "Running"                    \* the node is serving
  /\ status = [j \in Jobs |-> "idle"]     \* no merge handed over yet
  /\ inCall = [j \in Jobs |-> FALSE]      \* none in storage
  /\ committed = [j \in Jobs |-> FALSE]   \* none committed
  /\ pending = [j \in Jobs |-> FALSE]     \* no block received yet
  /\ followUp = [j \in Jobs |-> FALSE]    \* no post-commit work ran
  /\ stopped = FALSE                      \* P2P has not stopped its merges
  /\ waitTimedOut = FALSE                 \* nothing timed out

\* Whether a stopped merge ends at this poll instead of going on.
Halts == StopEndsJob /\ stopped

\* ---- What merges do on their own ----

\* The replication loop receives a block, records it as pending, and hands
\* its merge to the pool. It does so until P2P's shutdown has waited.
Submit(j) ==
  /\ phase \in {"Running", "Stop", "Wait"}  \* the replication loop still runs
  /\ status[j] = "idle"                     \* this merge was not handed over
  /\ status' = [status EXCEPT ![j] = "queued"] \* it waits in a worker's queue
  /\ pending' = [pending EXCEPT ![j] = TRUE]   \* its block's record is durable
  /\ UNCHANGED <<phase, inCall, committed, followUp, stopped, waitTimedOut>>

\* A worker takes the merge from its queue. Stopped already, it runs nothing.
Start(j) ==
  /\ phase # "Done"                          \* the pool still runs
  /\ status[j] = "queued"                    \* it was waiting
  /\ status' = [status EXCEPT ![j] = IF Halts THEN "done" ELSE "running"] \* ends or runs
  /\ UNCHANGED <<phase, inCall, committed, pending, followUp, stopped, waitTimedOut>>

\* The merge enters a storage call, unless this poll ends it.
BeginCall(j) ==
  /\ status[j] = "running"                   \* it runs
  /\ ~inCall[j]                              \* between storage calls
  /\ ~Halts                                  \* and was not stopped
  /\ inCall' = [inCall EXCEPT ![j] = TRUE]   \* now inside storage
  /\ UNCHANGED <<phase, status, committed, pending, followUp, stopped, waitTimedOut>>

\* The storage call returns without committing (a read, a validator's
\* answer that defers).
EndCall(j) ==
  /\ inCall[j]                               \* it was inside storage
  /\ inCall' = [inCall EXCEPT ![j] = FALSE]  \* now out
  /\ UNCHANGED <<phase, status, committed, pending, followUp, stopped, waitTimedOut>>

\* The merge's transaction commits: the block is merged, and the work it
\* registered for after its commit starts. A held merge never takes this step.
Commit(j) ==
  /\ inCall[j]                               \* inside its storage call
  /\ status[j] = "running"                   \* before its commit
  /\ status' = [status EXCEPT ![j] = "postCommit"] \* its after-commit work runs
  /\ inCall' = [inCall EXCEPT ![j] = FALSE]  \* out of the commit call
  /\ committed' = [committed EXCEPT ![j] = TRUE] \* its writes are durable
  /\ UNCHANGED <<phase, pending, followUp, stopped, waitTimedOut>>

\* The post-commit work ends, the merge returns its outcome, and the block's
\* pending record is released.
FinishPostCommit(j) ==
  /\ status[j] = "postCommit"                \* its after-commit work ran
  /\ status' = [status EXCEPT ![j] = "done"] \* the merge ended
  /\ followUp' = [followUp EXCEPT ![j] = TRUE]  \* that work is done
  /\ pending' = [pending EXCEPT ![j] = FALSE]    \* its record is released
  /\ UNCHANGED <<phase, inCall, committed, stopped, waitTimedOut>>

\* A stopped merge reaches its next poll and ends: between storage calls
\* before its commit, its transaction is dropped and rolled back. Without
\* the commit fence the stop also ends a merge whose post-commit work runs,
\* and that work is cut off.
Halt(j) ==
  /\ \/ status[j] = "running" /\ ~inCall[j]   \* between storage calls, uncommitted
     \/ status[j] = "postCommit" /\ ~FenceCommit \* or past its commit, unfenced
  /\ Halts                                   \* and was stopped
  /\ status' = [status EXCEPT ![j] = "done"] \* it ended, uncommitted
  /\ pending' = IF KeepRecordOnAbort THEN pending \* its record stays
                ELSE [pending EXCEPT ![j] = FALSE] \* or is wrongly released
  /\ UNCHANGED <<phase, inCall, committed, followUp, stopped, waitTimedOut>>

\* ---- The shutdown sequence ----

\* Someone calls shutdown.
Begin ==
  /\ phase = "Running"                       \* the node was serving
  /\ phase' = "Stop"                         \* shutdown starts
  /\ UNCHANGED <<status, inCall, committed, pending, followUp, stopped, waitTimedOut>>

\* P2P stops the merges it handed to the pool.
StopMerges ==
  /\ phase = "Stop"                          \* this step
  /\ stopped' = TRUE                         \* every merge is told to stop
  /\ phase' = "Wait"                         \* next: wait for them
  /\ UNCHANGED <<status, inCall, committed, pending, followUp, waitTimedOut>>

\* A merge the wait counts as still live.
Live(j) == IF CountQueued THEN status[j] \in {"queued", "running", "postCommit"} \* any not ended
           ELSE status[j] \in {"running", "postCommit"}                       \* started only

\* P2P's wait returns once no counted merge is live, or at its deadline. The
\* deadline only passes on a merge stuck inside one storage call, on slow
\* post-commit work, or on a merge still queued behind a worker busy with
\* such a call: a merge its worker polls ends well inside the deadline once
\* stopped.
Wait ==
  /\ phase = "Wait"                          \* this step
  /\ WaitForMerges =>                        \* when P2P waits:
       \A j \in Jobs : Live(j) =>             \* only a merge that cannot end yet is left:
         inCall[j] \/ status[j] \in {"queued", "postCommit"} \* in a call, queued or committing
  /\ waitTimedOut' = (WaitForMerges /\ \E j \in Jobs : Live(j)) \* gave up on one
  /\ phase' = "Drain"                        \* next: the node's drain
  /\ UNCHANGED <<status, inCall, committed, pending, followUp, stopped>>

\* The node drains the rest of its work.
Drain ==
  /\ phase = "Drain"                         \* this step
  /\ phase' = "Close"                         \* next: the database closes
  /\ UNCHANGED <<status, inCall, committed, pending, followUp, stopped, waitTimedOut>>

\* The database's pool stops once every task it admitted ended (a merge
\* still queued runs nothing when its worker reaches it), then the store
\* closes.
CloseStore ==
  /\ phase = "Close"                         \* the database is closing
  /\ \A j \in Jobs : status[j] \in {"idle", "done"} \* the pool's tasks ended
  /\ phase' = "Done"                         \* the store is closed
  /\ UNCHANGED <<status, inCall, committed, pending, followUp, stopped, waitTimedOut>>

\* Any one thing happens.
Next ==
  \/ \E j \in Jobs : Submit(j) \/ Start(j) \/ BeginCall(j) \/ EndCall(j)
                     \/ Commit(j) \/ FinishPostCommit(j) \/ Halt(j) \* a merge acts
  \/ Begin \/ StopMerges \/ Wait \/ Drain \/ CloseStore \* shutdown steps

\* Fairness: shutdown is called and its steps are taken once possible; a
\* worker takes a queued merge; a storage call returns; post-commit work
\* ends; a stopped merge reaches its next poll. A merge is never promised to
\* commit.
Spec ==
  /\ Init                                               \* start serving
  /\ [][Next]_vars                                      \* then take steps
  /\ WF_vars(Begin) /\ WF_vars(StopMerges) /\ WF_vars(Wait) \* steps proceed
  /\ WF_vars(Drain) /\ WF_vars(CloseStore)
  /\ \A j \in Jobs : WF_vars(Start(j)) /\ WF_vars(EndCall(j)) /\ WF_vars(Halt(j)) \* merges move
  /\ \A j \in Jobs : WF_vars(FinishPostCommit(j))       \* post-commit work ends

\* ---- What must hold ----

\* Once the database starts to close, no merge P2P handed over is left,
\* unless P2P's wait gave up on one stuck in a storage call.
INV_HeldMergeEndsBeforeClose ==
  (Order[phase] >= Order["Close"] /\ ~waitTimedOut) =>
    \A j \in Jobs : status[j] \in {"idle", "done"}

\* A merge that ended is merged or still pending for the next start.
INV_NothingLost ==
  \A j \in Jobs : status[j] = "done" => committed[j] \/ pending[j]

\* A merge that committed ended only once its post-commit work ran: a
\* replay finds the block merged and never rebuilds that work.
INV_CommittedWorkCompletes ==
  \A j \in Jobs : (status[j] = "done" /\ committed[j]) => followUp[j]

\* No merge runs once the store closed.
INV_NoMergeAfterStoreClose ==
  phase = "Done" => \A j \in Jobs : status[j] \in {"idle", "done"}

\* Shutdown always returns.
LIVE_ShutdownTerminates == <>(phase = "Done")

====
