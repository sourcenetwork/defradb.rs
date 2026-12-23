---- MODULE CompiledQueryCacheLock ----
\* The compiled-queries cache directory lock, opened and closed by a node, in
\* plain words.
\*
\* A node that keeps its compiled queries on disk opens a directory
\* (`<store>/compiled-queries`) and takes an exclusive lock on it. The lock is a
\* file the cache holds open: it is held for exactly as long as that cache is
\* alive, and released only when the cache's value is dropped. Until it is
\* released, any other open of the same directory fails with "cache directory is
\* locked by another process", in the same process too.
\*
\* A node's shutdown stops its background tasks, lets the requests in flight
\* drain, closes the compiled queries and then closes the database. The query
\* runtime (which owns the cache) is still held by the query runner afterwards,
\* so "the runtime goes away" is a much later event than "shutdown returned". A
\* reopen of the same directory between those two events must still succeed, so
\* close must release the lock itself, before it returns: nothing here sleeps or
\* retries, and nothing hides a refused close.
\*
\* What must never happen:
\*   1. a reopen in the same process finds the directory locked once close has
\*      returned - INV_ReopenFindsLockFree;
\*   2. the directory is released while the cache that holds it is still open
\*      and serving, so two caches own one directory - INV_AtMostOneOwner;
\*   3. dropping the runtime a later node still uses frees that node's directory
\*      - INV_SecondKeepsItsLock.
\*
\* Assumed here, not proved: that the close never meets a job round still
\* holding the store. That is a separate wait, and `CompiledQueryShutdown.tla`
\* is the model of it: it proves that a shutdown stops the job task, waits for
\* the round a blocking thread is running, and only then lets the store go, and
\* its `MC_CompiledQueryShutdown_Red_NoWait` and `_Red_WaitRunsOut`
\* configurations are the cases where it does not. This model starts at the
\* close, with that wait already done.
\*
\* Rust: `defradb start`'s shutdown in
\* crates/entry-points/cli/src/commands/start/run.rs has the same order.
\*
\* Rust: CompiledQueries::start in
\* crates/database/db/src/compiled_queries/mod.rs (opens the cache, which takes
\* the lock in sagax's directory lock) and CompiledQueries::into_task (hands the
\* runtime and the job task to the shutdown); Node::teardown in
\* crates/entry-points/defra-node/src/lib.rs (closes after the job task and its
\* round are done); SagaxRuntime::close in
\* crates/engine/query/src/sagax_bridge/mod.rs; and QueryCache::close in sagax
\* (sagax-cache:src/cache.rs: takes the SegmentStore out and drops it, which
\* closes the lock file). The bug this models is #4109: before QueryCache::close,
\* the lock was released only when the last engine handle dropped, which is
\* Node's drop, long after shutdown returned.
EXTENDS Naturals

CONSTANTS
  \* TRUE: close takes the cache's store and drops it, so the lock is released
  \* before close returns. FALSE: the lock is released only when the runtime
  \* itself is dropped, after close returned (the pre-#4109 behaviour).
  ReleaseInClose,
  \* TRUE: dropping the first cache's runtime also frees a directory a later
  \* node holds - the failure INV_SecondKeepsItsLock names. FALSE: the drop frees
  \* only the lock of the cache that runtime holds, whether the later node has
  \* opened yet or not.
  DropFreesSecondCache

VARIABLES
  lockState,   \* "Free" or "Held": whether any cache owns the directory now
  owner,       \* "None", "First", "Second": the cache that owns the directory
  cacheState,  \* "Closed" or "Open": whether the owning cache is open
  closeDone,   \* BOOLEAN: a close has returned
  runtimeLive, \* BOOLEAN: the value the first cache lives in still exists
  refused,     \* BOOLEAN: a reopen found the directory locked and was refused
  broken       \* BOOLEAN: a drop freed a directory a live cache still owned

vars == <<lockState, owner, cacheState, closeDone, runtimeLive, refused, broken>>

TypeOK ==
    /\ lockState \in {"Free", "Held"}
    /\ owner \in {"None", "First", "Second"}
    /\ cacheState \in {"Closed", "Open"}
    /\ closeDone \in BOOLEAN
    /\ runtimeLive \in BOOLEAN
    /\ refused \in BOOLEAN
    /\ broken \in BOOLEAN

\* The directory is locked exactly while some cache owns it, and a cache that
\* owns it is open. This is what makes the lock a property of the cache, not of
\* the process or of the runtime that holds it.
INV_LockFollowsCache ==
    (lockState = "Held") <=> (owner # "None")

\* Two caches never own one directory: holding the lock names exactly one owner,
\* and a cache is only open while it is that owner. The second node is modelled
\* by `owner = "Second"`, so a reopen that succeeded is the only way to reach it.
INV_AtMostOneOwner ==
    /\ (lockState = "Held") => (owner # "None")
    /\ (cacheState = "Open") => (owner # "None")

\* The invariant the bug broke: a reopen of the same directory in the same
\* process is never refused. It is refused exactly when it finds the lock still
\* held - "compiled queries could not start: cache directory is locked by
\* another process" - so this invariant says the lock was gone before the reopen
\* ran, which is the moment close returned.
INV_ReopenFindsLockFree ==
    refused = FALSE

\* The lock is never released while the cache that holds it is still open: a
\* release means close ran first, so nothing runs against a freed directory.
INV_NoReleaseWhileServing ==
    (owner = "First" /\ runtimeLive) => (lockState = "Held")

\* Dropping the first cache's runtime never frees a directory a later node took
\* and is still serving: that drop frees only the cache it holds. The second
\* node's lock went with the first runtime when this fails, so a third open of
\* the directory would be let in beside it.
INV_SecondKeepsItsLock ==
    broken = FALSE

Init ==
    /\ lockState = "Free"
    /\ owner = "None"
    /\ cacheState = "Closed"
    /\ closeDone = FALSE
    /\ runtimeLive = TRUE
    /\ refused = FALSE
    /\ broken = FALSE

\* A node opens its cache: the lock is taken. The runtime exists to hold it.
Open ==
    \* The first open only: a closed cache is never reopened, as sagax refuses one.
    /\ ~closeDone
    /\ cacheState = "Closed"
    /\ lockState = "Free"
    /\ owner = "None"
    /\ cacheState' = "Open"
    /\ lockState' = "Held"
    /\ owner' = "First"
    /\ UNCHANGED <<closeDone, runtimeLive, refused, broken>>

\* Shutdown closes the cache. With ReleaseInClose the lock goes as close does,
\* because close takes the store out and drops it; without it the lock stays
\* until the runtime is dropped.
Close ==
    /\ cacheState = "Open"
    /\ cacheState' = "Closed"
    /\ lockState' = IF ReleaseInClose THEN "Free" ELSE "Held"
    /\ owner' = IF ReleaseInClose THEN "None" ELSE owner
    /\ closeDone' = TRUE
    /\ UNCHANGED <<runtimeLive, refused, broken>>

\* The runtime is dropped, later than close: this is Node's drop, or the drop of
\* the last query runner. Dropping it drops the cache it holds, so the cache is
\* closed by this step and its lock goes with it. Without ReleaseInClose this is
\* the only thing that releases the lock, which is why the bug was a race
\* against the drop.
DropRuntime ==
    \* Dropping the first runtime releases only the lock of the cache it holds: it
    \* may drop before a later node opened or after, and either way a directory a
    \* later node took is left alone. DropFreesSecondCache is the mutation that
    \* frees that later node's directory too, while its cache is still open - the
    \* failure INV_SecondKeepsItsLock names.
    /\ runtimeLive
    /\ LET freesSecond == DropFreesSecondCache /\ owner = "Second" /\ cacheState = "Open"
       IN /\ IF freesSecond
             THEN /\ lockState' = "Free"
                  /\ owner' = "None"
                  /\ cacheState' = "Closed"
                  /\ broken' = TRUE
             ELSE IF owner = "First"
                  THEN /\ lockState' = "Free"
                       /\ owner' = "None"
                       /\ cacheState' = "Closed"
                       /\ broken' = broken
                  ELSE /\ UNCHANGED <<lockState, owner, cacheState, broken>>
    /\ runtimeLive' = FALSE
    /\ UNCHANGED <<closeDone, refused>>

\* A node is built over the same directory in the same process. It succeeds
\* only if the lock is free at that moment, and takes the lock when it does.
Reopen ==
    /\ closeDone
    /\ cacheState = "Closed"
    \* A reopen takes the directory when it is free, and is refused when it is
    \* not: that refusal is the error #4109 reported.
    /\ IF lockState = "Free"
       THEN /\ refused' = refused
            /\ lockState' = "Held"
            /\ owner' = "Second"
            /\ cacheState' = "Open"
       ELSE /\ refused' = TRUE
            /\ lockState' = lockState
            /\ owner' = owner
            /\ cacheState' = cacheState
    /\ UNCHANGED <<closeDone, runtimeLive, broken>>

\* The host drops a runtime that never opened anything, so the model also covers
\* the path where DropRuntime is enabled before any close.
DropIdle ==
    /\ runtimeLive
    /\ cacheState = "Closed"
    /\ owner = "None"
    /\ runtimeLive' = FALSE
    /\ UNCHANGED <<lockState, owner, cacheState, closeDone, refused, broken>>

\* The second cache closes in turn, so a run can always come to rest: without it the
\* model stops with the reopened cache still open, which is a deadlock, not a result.
CloseSecond ==
    /\ owner = "Second"
    /\ cacheState = "Open"
    /\ cacheState' = "Closed"
    /\ lockState' = "Free"
    /\ owner' = "None"
    /\ UNCHANGED <<closeDone, runtimeLive, refused, broken>>

Next ==
    \/ Open
    \/ Close
    \/ DropRuntime
    \/ DropIdle
    \/ Reopen
    \/ CloseSecond

Spec == Init /\ [][Next]_vars /\ WF_vars(Open) /\ WF_vars(Close) /\ WF_vars(Reopen)

\* The second node is eventually built: a run that never reopens proves nothing
\* about the reopen, so the green configs assert this as a property.
ReopenEventually ==
    <> (owner = "Second")

====
