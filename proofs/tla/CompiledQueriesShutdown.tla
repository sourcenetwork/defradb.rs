---- MODULE CompiledQueriesShutdown ----
\* The story, in plain words.
\*
\* A database's compiled queries keep an on-disk cache whose directory is
\* locked exclusively for as long as any handle to SagaxRuntime is alive.
\* Background compilation runs in two layers:
\*   * an async daemon task on the worker pool (run_jobs in
\*     crates/database/db/src/compiled_queries/mod.rs), which wakes when a
\*     query queues a job or a peer sends a shape;
\*   * a synchronous BlockingRound sent to Pool::spawn_blocking, which carries
\*     a cloned PeerInbox (and through it an Arc<SagaxRuntime>) alongside a
\*     BlockingGuard tracked by InFlightBlocking. Field and binding order ensure
\*     PeerInbox always drops before BlockingGuard signals completion, whether
\*     the job finishes normally, panics, or is dropped before running.
\*
\* This model covers uninterrupted CompiledQueryTask::shutdown and
\* CompiledQueries::shutdown (and Drop without shutdown). In defra-node,
\* BackgroundTasks::shutdown wraps CompiledQueryTask::shutdown in a 30s
\* COMPILED_QUERY_STOP_TIMEOUT deadline so node teardown remains bounded; if
\* that deadline ever expires, it logs a warning that the cache directory may
\* stay locked until the in-flight blocking job exits.
\*
\* A caller may end compiled queries in two ways:
\*   * graceful shutdown (CompiledQueryTask::shutdown / CompiledQueries::shutdown),
\*     which sets the cooperative stop Event, awaits the async runner task, and
\*     then awaits InFlightBlocking::wait_drained so that even if the worker
\*     pool stopped first and dropped the async runner daemon while a blocking
\*     thread was still running, shutdown still waits until the blocking thread
\*     has dropped its PeerInbox;
\*   * dropping the handle without shutdown (BackgroundTasks::drop,
\*     CompiledQueryTask::drop, or CompiledQueries::drop), which sets the same
\*     stop Event and returns at once without waiting (matching NodeDrop.tla).
\*
\* What must never happen:
\*   1. uninterrupted graceful shutdown returns while run_jobs or its blocking
\*      thread still holds Arc<SagaxRuntime>, even when the worker pool stops
\*      before shutdown (which leaves the cache directory locked when the caller
\*      drops the node and immediately reopens the same path)
\*      - INV_ShutdownReleasesRuntime;
\*   2. once stop is set, the blocking thread starts another queued job instead
\*      of stopping after at most the single job already in flight
\*      - INV_NoNewJobAfterStop;
\*   3. dropping the handle waits for run_jobs or the blocking thread
\*      - INV_DropNeverWaits;
\*   4. graceful shutdown hangs forever - LIVE_ShutdownTerminates;
\*   5. dropping the handle without shutdown leaks the cache directory lock
\*      forever - LIVE_DropReleasesCacheLock.
\*
\* The Rust code each guard models:
\*   WaitForBlocking   crates/database/db/src/compiled_queries/mod.rs
\*                     CompiledQueryTask::stop, CompiledQueryTask::shutdown,
\*                     run_round and run_jobs: stop sets an Event rather than
\*                     aborting the workers::Background wrapper, so run_jobs
\*                     always awaits completion.await after spawn_blocking has
\*                     submitted a job.
\*   WaitForInFlight   crates/database/db/src/compiled_queries/mod.rs
\*                     InFlightBlocking::wait_drained, BlockingGuard,
\*                     BlockingRound and CompiledQueryTask::shutdown: shutdown
\*                     waits for the in-flight blocking counter to reach zero
\*                     after runner.await, so stopping the worker pool (which
\*                     drops the async daemon without waiting for blocking
\*                     threads) cannot cause shutdown to return early.
\*   StopBetweenJobs   crates/database/db/src/compiled_queries/sharing.rs
\*                     PeerInbox::round_until: checks stop.is_set() before
\*                     every runtime.run_job() and before accept_next().
\*   DropAwaits        FALSE in the code: CompiledQueryTask::drop and
\*                     CompiledQueries::drop only call stop() (setting the
\*                     Event) and never wait.

EXTENDS Naturals  \* numbers, for counting queued compilation jobs

CONSTANTS
  WaitForBlocking,  \* TRUE: run_jobs awaits completion.await instead of aborting mid-blocking-call
  WaitForInFlight,  \* TRUE: shutdown also awaits InFlightBlocking::wait_drained after runner.await
  StopBetweenJobs,  \* TRUE: round_until checks stop before starting each queued job
  DropAwaits        \* TRUE: Drop waits for the runner and blocking job to finish

VARIABLES
  caller,           \* "running", "shutting" (awaiting shutdown), "shut" or "dropped"
  stop,             \* TRUE once the cooperative stop Event is set
  poolUp,           \* TRUE while the worker pool's workers are running
  runner,           \* "idle", "submitting", "awaiting" (completion.await), or "done"
  blocking,         \* "idle", "queued", "running", or "dropped_handle" (PeerInbox dropped, guard about to signal)
  queuedJobs,       \* 0..2 compilation jobs waiting in SagaxRuntime
  startedAfterStop, \* TRUE if the blocking thread started a new job after stop was set
  dropWaited        \* TRUE if Drop waited for background work

vars == <<caller, stop, poolUp, runner, blocking, queuedJobs, startedAfterStop, dropWaited>>

\* Whether any handle to SagaxRuntime (and thus the cache directory lock) is still held.
RuntimeHeld ==
  \/ caller # "dropped"
  \/ runner # "done"
  \/ blocking \in {"queued", "running"}

TypeOK ==
  /\ caller \in {"running", "shutting", "shut", "dropped"}
  /\ stop \in BOOLEAN
  /\ poolUp \in BOOLEAN
  /\ runner \in {"idle", "submitting", "awaiting", "done"}
  /\ blocking \in {"idle", "queued", "running", "dropped_handle"}
  /\ queuedJobs \in 0..2
  /\ startedAfterStop \in BOOLEAN
  /\ dropWaited \in BOOLEAN

Init ==
  /\ caller = "running"         \* node or embedder is serving queries
  /\ stop = FALSE               \* stop Event is clear
  /\ poolUp = TRUE              \* worker pool is running
  /\ runner = "idle"            \* run_jobs is parked at select(stop, wake)
  /\ blocking = "idle"          \* no blocking job submitted
  /\ queuedJobs = 2             \* two compilation jobs queued by recent queries
  /\ startedAfterStop = FALSE   \* no job started after stop
  /\ dropWaited = FALSE         \* Drop has not waited

\* ---- run_jobs, worker pool, and blocking thread steps ----

\* run_jobs wakes with work to do and begins submitting a round to spawn_blocking.
BeginSubmit ==
  /\ poolUp
  /\ runner = "idle"
  /\ ~stop
  /\ queuedJobs > 0
  /\ runner' = "submitting"
  /\ UNCHANGED <<caller, stop, poolUp, blocking, queuedJobs, startedAfterStop, dropWaited>>

\* While waiting for a blocking queue slot, stop arrives and select cancels submit
\* before anything is pushed to the blocking pool (dropping BlockingRound on the worker).
CancelBeforeSubmit ==
  /\ poolUp
  /\ runner = "submitting"
  /\ stop
  /\ runner' = "done"
  /\ UNCHANGED <<caller, stop, poolUp, blocking, queuedJobs, startedAfterStop, dropWaited>>

\* spawn_blocking accepts the BlockingRound (holding PeerInbox and BlockingGuard)
\* and run_jobs moves to completion.await.
SubmitBlocking ==
  /\ poolUp
  /\ runner = "submitting"
  /\ blocking = "idle"
  /\ runner' = "awaiting"
  /\ blocking' = "queued"
  /\ UNCHANGED <<caller, stop, poolUp, queuedJobs, startedAfterStop, dropWaited>>

\* Without WaitForBlocking, Background::abort cancels run_jobs right at completion.await
\* while the blocking thread still holds PeerInbox (the original bug).
AbortCancelsAwait ==
  /\ ~WaitForBlocking
  /\ stop
  /\ runner = "awaiting"
  /\ runner' = "done"
  /\ UNCHANGED <<caller, stop, poolUp, blocking, queuedJobs, startedAfterStop, dropWaited>>

\* The worker pool stops (e.g. an embedder calls DB::close() / Pool::stop() before
\* CompiledQueries::shutdown()). Workers drop the async run_jobs daemon immediately,
\* resolving runner.await, while any already-submitted blocking job keeps running on
\* its blocking thread until BlockingRound finishes and drops.
PoolStops ==
  /\ poolUp
  /\ poolUp' = FALSE
  /\ runner' = "done"
  /\ UNCHANGED <<caller, stop, blocking, queuedJobs, startedAfterStop, dropWaited>>

\* A blocking thread dequeues the BlockingRound and enters round_until.
BlockingDequeue ==
  /\ blocking = "queued"
  /\ blocking' = "running"
  /\ UNCHANGED <<caller, stop, poolUp, runner, queuedJobs, startedAfterStop, dropWaited>>

\* Inside round_until, the blocking thread takes one queued job and runs it.
\* With StopBetweenJobs it never starts a new job once stop is set.
BlockingRunOneJob ==
  /\ blocking = "running"
  /\ queuedJobs > 0
  /\ StopBetweenJobs => ~stop
  /\ queuedJobs' = queuedJobs - 1
  /\ startedAfterStop' = (startedAfterStop \/ stop)
  /\ UNCHANGED <<caller, stop, poolUp, runner, blocking, dropWaited>>

\* The blocking thread finishes round_until (either no jobs left, or stop was set
\* with StopBetweenJobs) and drops PeerInbox BEFORE BlockingGuard signals drained.
BlockingFinish ==
  /\ blocking = "running"
  /\ (queuedJobs = 0 \/ (StopBetweenJobs /\ stop))
  /\ blocking' = "dropped_handle"
  /\ UNCHANGED <<caller, stop, poolUp, runner, queuedJobs, startedAfterStop, dropWaited>>

\* BlockingGuard drops, decrementing active to 0 and waking wait_drained, and the
\* closure returns firing Completion::send. If run_jobs is still awaiting completion,
\* it wakes back up (exiting if stop is set, otherwise returning to idle).
BlockingSignal ==
  /\ blocking = "dropped_handle"
  /\ blocking' = "idle"
  /\ runner' = IF runner = "awaiting"
               THEN IF stop THEN "done" ELSE "idle"
               ELSE runner
  /\ UNCHANGED <<caller, stop, poolUp, queuedJobs, startedAfterStop, dropWaited>>

\* An idle run_jobs observes stop and exits cleanly, dropping its runtime handle.
IdleExitsOnStop ==
  /\ poolUp
  /\ runner = "idle"
  /\ stop
  /\ runner' = "done"
  /\ UNCHANGED <<caller, stop, poolUp, blocking, queuedJobs, startedAfterStop, dropWaited>>

\* ---- Caller lifecycle steps ----

\* The caller begins graceful shutdown: sets the cooperative stop Event.
BeginShutdown ==
  /\ caller = "running"
  /\ caller' = "shutting"
  /\ stop' = TRUE
  /\ UNCHANGED <<poolUp, runner, blocking, queuedJobs, startedAfterStop, dropWaited>>

\* Graceful shutdown returns once run_jobs has ended AND (with WaitForInFlight)
\* InFlightBlocking::wait_drained has seen every blocking job drop its guard.
ShutdownReturns ==
  /\ caller = "shutting"
  /\ runner = "done"
  /\ WaitForInFlight => blocking = "idle"
  /\ caller' = "shut"
  /\ UNCHANGED <<stop, poolUp, runner, blocking, queuedJobs, startedAfterStop, dropWaited>>

\* The caller drops the handle, either after shutdown or directly without shutdown.
\* Drop sets the stop Event; with DropAwaits it also waits (forbidden).
DropHandle ==
  /\ caller \in {"running", "shut"}
  /\ caller' = "dropped"
  /\ stop' = TRUE
  /\ dropWaited' = (dropWaited \/ DropAwaits)
  /\ UNCHANGED <<poolUp, runner, blocking, queuedJobs, startedAfterStop>>

Next ==
  \/ BeginSubmit \/ CancelBeforeSubmit \/ SubmitBlocking \/ AbortCancelsAwait
  \/ PoolStops
  \/ BlockingDequeue \/ BlockingRunOneJob \/ BlockingFinish \/ BlockingSignal
  \/ IdleExitsOnStop
  \/ BeginShutdown \/ ShutdownReturns \/ DropHandle

\* Fairness: once stop is set or a blocking job is queued/running, the worker and
\* blocking thread make progress; a shutdown that can return does. PoolStops is
\* optional (non-fair), so TLC explores both normal shutdown and pool-stopped-first.
Spec ==
  /\ Init
  /\ [][Next]_vars
  /\ WF_vars(CancelBeforeSubmit)
  /\ WF_vars(BlockingDequeue)
  /\ WF_vars(BlockingRunOneJob)
  /\ WF_vars(BlockingFinish)
  /\ WF_vars(BlockingSignal)
  /\ WF_vars(IdleExitsOnStop)
  /\ WF_vars(ShutdownReturns)

\* ---- What must hold ----

\* Once uninterrupted graceful shutdown has returned, neither run_jobs nor any
\* blocking thread still holds Arc<SagaxRuntime>, even if the pool stopped first,
\* so dropping the handle/node immediately frees the cache directory lock.
INV_ShutdownReleasesRuntime ==
  caller = "shut" => (runner = "done" /\ blocking \notin {"queued", "running"})

\* While the worker pool is still up, run_jobs never exits early while a blocking
\* job it submitted is still queued or running (stop does not abort completion.await).
INV_RunnerOutlivesBlocking ==
  (poolUp /\ blocking \in {"queued", "running"}) => runner # "done"

\* Once stop is set, the blocking thread never starts another queued job.
INV_NoNewJobAfterStop == ~startedAfterStop

\* Dropping the handle never waits for background work.
INV_DropNeverWaits == ~dropWaited

\* Graceful shutdown always finishes.
LIVE_ShutdownTerminates == (caller = "shutting") ~> (caller = "shut")

\* Dropping the handle (with or without shutdown first) eventually releases the cache lock.
LIVE_DropReleasesCacheLock == (caller = "dropped") ~> ~RuntimeHeld

====
