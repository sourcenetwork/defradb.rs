---- MODULE SystemRootsLoader ----
\* Several HTTPS or WSS dials can arrive at once on a process that has not yet
\* read the operating system's root certificates. One background OS thread at a
\* time may read those certificates, because spawning one thread per connection
\* would exhaust threads and stall the network edge. Only a loaded store is
\* kept: a transient thread-spawn failure or a panicking loader thread fails the
\* dials that waited on it, and a later dial starts a new load. Each dial starts
\* at most one load, so a loader that keeps panicking cannot make its waiters
\* spawn thread after thread. Every caller that retries must eventually receive
\* the loaded root store.
\*
\* This models SystemRootsLoader::get_with, SystemRootsLoader::finish,
\* SystemRootsLoader::fail, spawn_loader_thread and LazyTls::get_with in
\* crates/building-blocks/net/src/tls.rs.
\*
\* Import standard integer arithmetic for counting spawns, panics and retries.
EXTENDS Naturals
\* The set of concurrent callers, the caps on transient spawn failures and on
\* loader panics, and six switches that each plant one bug when flipped from
\* the real implementation.
CONSTANTS Callers, MaxSpawnFails, MaxPanics, KeepLoadingOnFinish, CacheSpawnFailure,
          ClearLoadingOnSpawnFail, RegisterNotifiedEarly, CachePanic, CheckPanics
\* Two more guards, each a definition a RED config overrides with Off:
\* Elect is the loading CAS that elects one loader, CheckWon the panic
\* re-check after winning it.
Elect == TRUE
CheckWon == TRUE
Off == FALSE
\* Track the cached roots cell, the election flag, each caller's step, each
\* caller's Notify registration and wakeup bit, each call's snapshot of the
\* panic count and how many loads it started, running threads, total spawns,
\* transient spawn failures and loader panics so far.
VARIABLES roots, loading, pc, armed, woken, seen, attempts, activeThreads, totalSpawns,
          spawnFails, panics
\* Tuple of all state variables, used for fairness and unchanged clauses.
vars == <<roots, loading, pc, armed, woken, seen, attempts, activeThreads, totalSpawns,
          spawnFails, panics>>
\* The possible states of the OnceCell holding the loaded root store; the two
\* error states are reachable only with a caching bug planted.
RootsStates == {"none", "ok", "spawn_err", "panic_err"}
\* The program counter steps of one LazyTls::get_with call.
PcStates == {"enter", "check1", "register", "check2", "panic_check", "cas", "won_check", "spawn",
             "check3", "late_reg", "wait", "failed", "done"}
\* Upper bound on thread counts big enough to catch buggy multi-spawn races.
Cardinality_Bound == 4
\* Type invariant ensuring every variable stays in its expected domain.
TypeOK ==
    \* The OnceCell is empty, holds the loaded store, or holds a cached error.
    /\ roots \in RootsStates
    \* The atomic election flag is a boolean.
    /\ loading \in BOOLEAN
    \* Each caller is at one of the modeled steps of get_with.
    /\ pc \in [Callers -> PcStates]
    \* Each caller either holds a registered Notify waiter or does not.
    /\ armed \in [Callers -> BOOLEAN]
    \* Each caller either has a pending wakeup from notify_waiters or does not.
    /\ woken \in [Callers -> BOOLEAN]
    \* Each call's snapshot of the panic count, taken as it entered get_with.
    /\ seen \in [Callers -> 0..MaxPanics]
    \* How many loads (spawn attempts) each call has started.
    /\ attempts \in [Callers -> 0..Cardinality_Bound]
    \* The number of background loader threads currently executing.
    /\ activeThreads \in 0..Cardinality_Bound
    \* The cumulative count of loader threads successfully spawned.
    /\ totalSpawns \in 0..Cardinality_Bound
    \* The cumulative count of transient thread-spawn failures.
    /\ spawnFails \in 0..MaxSpawnFails
    \* The cumulative count of loader threads that panicked.
    /\ panics \in 0..MaxPanics
\* Helper that models Notify::notify_waiters by waking every armed caller.
WakeAllArmed == [c \in Callers |-> IF armed[c] THEN TRUE ELSE woken[c]]
\* Helper: the roots cell holds a cached error, so a read of it fails the call.
Failed(r) == r \in {"spawn_err", "panic_err"}
\* Initially the cell is empty, no thread is loading, and all callers enter.
Init ==
    \* No root store has been loaded yet.
    /\ roots = "none"
    \* No caller owns the loader election slot.
    /\ loading = FALSE
    \* Every caller is about to enter get_with.
    /\ pc = [c \in Callers |-> "enter"]
    \* No caller has registered a Notify waiter yet.
    /\ armed = [c \in Callers |-> FALSE]
    \* No caller has received a wakeup signal yet.
    /\ woken = [c \in Callers |-> FALSE]
    \* No call has taken its panic snapshot yet.
    /\ seen = [c \in Callers |-> 0]
    \* No call has started a load yet.
    /\ attempts = [c \in Callers |-> 0]
    \* Zero background loader threads are running.
    /\ activeThreads = 0
    \* Zero background loader threads have been spawned.
    /\ totalSpawns = 0
    \* Zero transient spawn failures have happened yet.
    /\ spawnFails = 0
    \* Zero loader threads have panicked yet.
    /\ panics = 0
\* Step 0: a call enters get_with and snapshots the panic count.
Enter(c) ==
    \* Enabled when caller c starts a fresh call.
    /\ pc[c] = "enter"
    \* Remember how many loads had panicked before this call began.
    /\ seen' = [seen EXCEPT ![c] = panics]
    \* A fresh call has started no load.
    /\ attempts' = [attempts EXCEPT ![c] = 0]
    \* Move to the fast-path roots check.
    /\ pc' = [pc EXCEPT ![c] = "check1"]
    \* Entering changes no shared state.
    /\ UNCHANGED <<roots, loading, armed, woken, activeThreads, totalSpawns, spawnFails, panics>>
\* Step 1: fast-path read of self.roots.get() at the top of the loop.
Check1(c) ==
    \* Enabled when caller c is at the fast-path read.
    /\ pc[c] = "check1"
    \* If roots is populated, return immediately; otherwise proceed to register.
    /\ pc' = [pc EXCEPT ![c] = IF roots = "ok" THEN "done"
                               ELSE IF Failed(roots) THEN "failed"
                               ELSE "register"]
    \* Reading roots changes no other variable.
    /\ UNCHANGED <<roots, loading, armed, woken, seen, attempts, activeThreads, totalSpawns,
                   spawnFails, panics>>
\* Step 2: register changed.notified() before re-checking roots and running CAS.
Register(c) ==
    \* Enabled when caller c is at the registration step.
    /\ pc[c] = "register"
    \* In the real code, arm Notify now; with the late-notify bug, skip arming.
    /\ armed' = [armed EXCEPT ![c] = RegisterNotifiedEarly]
    \* A fresh registration starts with no wakeup observed yet.
    /\ woken' = [woken EXCEPT ![c] = FALSE]
    \* Advance to the post-registration roots.get() check.
    /\ pc' = [pc EXCEPT ![c] = "check2"]
    \* Registering changes no shared loader state.
    /\ UNCHANGED <<roots, loading, seen, attempts, activeThreads, totalSpawns, spawnFails, panics>>
\* Step 3: re-check self.roots.get() after registering Notify to close the window.
Check2(c) ==
    \* Enabled when caller c is at the post-registration roots check.
    /\ pc[c] = "check2"
    \* Return if roots appeared, otherwise read the panic count.
    /\ pc' = [pc EXCEPT ![c] = IF roots = "ok" THEN "done"
                               ELSE IF Failed(roots) THEN "failed"
                               ELSE "panic_check"]
    \* Clear Notify registration if returning early; keep it if continuing.
    /\ armed' = [armed EXCEPT ![c] = IF roots = "none" THEN armed[c] ELSE FALSE]
    \* Clear any pending wakeup bit if returning early.
    /\ woken' = [woken EXCEPT ![c] = IF roots = "none" THEN woken[c] ELSE FALSE]
    \* No shared loader state changes during this read.
    /\ UNCHANGED <<roots, loading, seen, attempts, activeThreads, totalSpawns, spawnFails, panics>>
\* Step 4: a load panicked since this call began, so the call fails with it.
PanicCheck(c) ==
    \* Enabled when caller c is reading the panic count.
    /\ pc[c] = "panic_check"
    \* Real code returns RootLoaderPanicked; the buggy switch ignores panics.
    /\ LET gaveUp == CheckPanics /\ panics # seen[c]
       IN /\ pc' = [pc EXCEPT ![c] = IF gaveUp THEN "failed" ELSE "cas"]
          \* Drop the Notify registration and wakeup bit when returning.
          /\ armed' = [armed EXCEPT ![c] = IF gaveUp THEN FALSE ELSE armed[c]]
          /\ woken' = [woken EXCEPT ![c] = IF gaveUp THEN FALSE ELSE woken[c]]
    \* No shared loader state changes during this read.
    /\ UNCHANGED <<roots, loading, seen, attempts, activeThreads, totalSpawns, spawnFails, panics>>
\* Step 5: try loading.compare_exchange(false, true) to become the sole loader.
Cas(c) ==
    \* Enabled when caller c is attempting the election CAS.
    /\ pc[c] = "cas"
    \* If loading was false, claim it and re-read the panic count; otherwise skip to check3.
    \* Without Elect the CAS always succeeds, as a plain store would.
    /\ IF ~loading \/ ~Elect THEN
           \* Claim the election flag atomically.
           /\ loading' = TRUE
           \* Move to the post-election panic check.
           /\ pc' = [pc EXCEPT ![c] = "won_check"]
       ELSE
           \* Another caller or completed load already holds the flag.
           /\ loading' = loading
           \* Re-check roots before parking on notified.await.
           /\ pc' = [pc EXCEPT ![c] = "check3"]
    \* Election does not alter roots, Notify state, or thread counters.
    /\ UNCHANGED <<roots, armed, woken, seen, attempts, activeThreads, totalSpawns, spawnFails,
                   panics>>
\* Step 5b: the CAS winner re-reads the panic count. A load that panicked after
\* PanicCheck released loading for this CAS; the call fails with that load and
\* hands the slot back instead of starting a second load of its own.
WonCheck(c) ==
    \* Enabled when caller c has just won the election CAS.
    /\ pc[c] = "won_check"
    /\ LET gaveUp == CheckWon /\ panics # seen[c]
       IN /\ pc' = [pc EXCEPT ![c] = IF gaveUp THEN "failed" ELSE "spawn"]
          \* Giving up releases loading = FALSE, as SpawnFail does.
          /\ loading' = IF gaveUp THEN FALSE ELSE loading
          \* Giving up drops c's registration and wakes every other armed waiter.
          /\ armed' = [armed EXCEPT ![c] = IF gaveUp THEN FALSE ELSE armed[c]]
          /\ woken' = IF gaveUp THEN [WakeAllArmed EXCEPT ![c] = FALSE] ELSE woken
    \* No other shared loader state changes.
    /\ UNCHANGED <<roots, seen, attempts, activeThreads, totalSpawns, spawnFails, panics>>
\* Step 6a: the elected caller successfully spawns the background loader thread.
SpawnSucceed(c) ==
    \* Enabled when caller c holds the election slot and is spawning the thread.
    /\ pc[c] = "spawn"
    \* Keep counters within the model-checking bound.
    /\ activeThreads < Cardinality_Bound
    /\ totalSpawns < Cardinality_Bound
    /\ attempts[c] < Cardinality_Bound
    \* One new background loader thread begins running.
    /\ activeThreads' = activeThreads + 1
    \* Record that a loader thread was spawned.
    /\ totalSpawns' = totalSpawns + 1
    \* This call started one more load.
    /\ attempts' = [attempts EXCEPT ![c] = attempts[c] + 1]
    \* Caller c proceeds to check3 and then waits for the thread to finish.
    /\ pc' = [pc EXCEPT ![c] = "check3"]
    \* Spawning does not change roots, loading, Notify state, or failure counts.
    /\ UNCHANGED <<roots, loading, armed, woken, seen, spawnFails, panics>>
\* Step 6b: spawning the background thread fails transiently (e.g., EAGAIN).
SpawnFail(c) ==
    \* Enabled when caller c is spawning and the failure budget is not exhausted.
    /\ pc[c] = "spawn"
    /\ spawnFails < MaxSpawnFails
    /\ attempts[c] < Cardinality_Bound
    \* Record this transient spawn failure.
    /\ spawnFails' = spawnFails + 1
    \* This call started one more load, which failed to start.
    /\ attempts' = [attempts EXCEPT ![c] = attempts[c] + 1]
    \* Real code leaves roots empty; the buggy switch caches the spawn error.
    /\ roots' = IF CacheSpawnFailure /\ roots = "none" THEN "spawn_err" ELSE roots
    \* Real code releases loading = FALSE; the buggy switch leaves it stuck TRUE.
    /\ loading' = IF ClearLoadingOnSpawnFail THEN FALSE ELSE loading
    \* Caller c returns Err(RootLoaderSpawn) and drops its Notify registration.
    /\ pc' = [pc EXCEPT ![c] = "failed"]
    \* Drop caller c's own Notify registration when returning.
    /\ armed' = [armed EXCEPT ![c] = FALSE]
    \* Wake every other armed waiter so one can retry; clear c's wakeup bit.
    /\ woken' = [WakeAllArmed EXCEPT ![c] = FALSE]
    \* No thread was spawned on failure.
    /\ UNCHANGED <<seen, activeThreads, totalSpawns, panics>>
\* Step 7: final self.roots.get() check right before notified.await.
Check3(c) ==
    \* Enabled when caller c is at the pre-wait roots check.
    /\ pc[c] = "check3"
    \* If roots is ready, return; otherwise enter wait (or late_reg under the bug).
    /\ pc' = [pc EXCEPT ![c] = IF roots = "ok" THEN "done"
                               ELSE IF Failed(roots) THEN "failed"
                               ELSE IF RegisterNotifiedEarly THEN "wait"
                               ELSE "late_reg"]
    \* Drop Notify registration if returning; otherwise preserve it.
    /\ armed' = [armed EXCEPT ![c] = IF roots = "none" THEN armed[c] ELSE FALSE]
    \* Drop pending wakeup if returning; otherwise preserve it.
    /\ woken' = [woken EXCEPT ![c] = IF roots = "none" THEN woken[c] ELSE FALSE]
    \* No shared loader state changes during this read.
    /\ UNCHANGED <<roots, loading, seen, attempts, activeThreads, totalSpawns, spawnFails, panics>>
\* Buggy-only step: caller registers notified() only after Check3 saw empty roots.
LateRegister(c) ==
    \* Enabled only when RegisterNotifiedEarly is FALSE and c passed Check3.
    /\ pc[c] = "late_reg"
    \* Arm Notify too late, after a concurrent finish() may have already notified.
    /\ armed' = [armed EXCEPT ![c] = TRUE]
    \* Start with no wakeup because any prior notify_waiters() was missed.
    /\ woken' = [woken EXCEPT ![c] = FALSE]
    \* Park on notified.await.
    /\ pc' = [pc EXCEPT ![c] = "wait"]
    \* No shared loader state changes.
    /\ UNCHANGED <<roots, loading, seen, attempts, activeThreads, totalSpawns, spawnFails, panics>>
\* Step 8: notified.await completes once notify_waiters() has woken this caller.
Wake(c) ==
    \* Enabled when caller c is parked and its Notify waiter has been signalled.
    /\ pc[c] = "wait"
    /\ woken[c]
    \* Consume the Notify registration and loop back to check1 in the same call.
    /\ armed' = [armed EXCEPT ![c] = FALSE]
    /\ woken' = [woken EXCEPT ![c] = FALSE]
    /\ pc' = [pc EXCEPT ![c] = "check1"]
    \* Waking changes no shared loader state.
    /\ UNCHANGED <<roots, loading, seen, attempts, activeThreads, totalSpawns, spawnFails, panics>>
\* The loader thread loads the store: SystemRootsLoader::finish.
FinishOk ==
    \* Enabled while at least one background loader thread is running.
    /\ activeThreads > 0
    \* OnceCell::set stores the store on the first completion and ignores duplicates.
    /\ roots' = IF roots = "none" THEN "ok" ELSE roots
    \* Real code keeps loading TRUE; the buggy switch clears it to FALSE.
    /\ loading' = IF KeepLoadingOnFinish THEN loading ELSE FALSE
    \* One background loader thread exits.
    /\ activeThreads' = activeThreads - 1
    \* Wake every caller that registered Notify before this point.
    /\ woken' = WakeAllArmed
    \* Finishing does not alter callers' pcs, registrations, or counters.
    /\ UNCHANGED <<pc, armed, seen, attempts, totalSpawns, spawnFails, panics>>
\* The loader thread panics and catch_unwind reports it: SystemRootsLoader::fail.
FinishPanic ==
    \* Enabled while a loader thread runs and the panic budget is not exhausted.
    /\ activeThreads > 0
    /\ panics < MaxPanics
    \* Count the panic before releasing loading, so woken waiters see it.
    /\ panics' = panics + 1
    \* Real code caches nothing; the buggy switch caches the panic for good.
    /\ roots' = IF CachePanic /\ roots = "none" THEN "panic_err" ELSE roots
    \* Release the election slot so a later call can load again.
    /\ loading' = FALSE
    \* One background loader thread exits.
    /\ activeThreads' = activeThreads - 1
    \* Wake every caller that registered Notify before this point.
    /\ woken' = WakeAllArmed
    \* Panicking does not alter callers' pcs, registrations, or other counters.
    /\ UNCHANGED <<pc, armed, seen, attempts, totalSpawns, spawnFails>>
\* A caller whose dial failed retries with a fresh LazyTls::get_with call.
RetryAfterFail(c) ==
    \* Enabled when caller c's call returned an error.
    /\ pc[c] = "failed"
    \* The next call takes a new panic snapshot and starts with no loads.
    /\ pc' = [pc EXCEPT ![c] = "enter"]
    \* Retrying changes no shared state.
    /\ UNCHANGED <<roots, loading, armed, woken, seen, attempts, activeThreads, totalSpawns,
                   spawnFails, panics>>
\* Any single caller step or background thread completion can happen next.
Next ==
    \/ FinishOk
    \/ FinishPanic
    \/ \E c \in Callers :
           \/ Enter(c)
           \/ Check1(c)
           \/ Register(c)
           \/ Check2(c)
           \/ PanicCheck(c)
           \/ Cas(c)
           \/ WonCheck(c)
           \/ SpawnSucceed(c)
           \/ SpawnFail(c)
           \/ Check3(c)
           \/ LateRegister(c)
           \/ Wake(c)
           \/ RetryAfterFail(c)
\* Fairness ensures enabled progress steps eventually execute (except SpawnFail
\* and FinishPanic, which are optional faults the system is not forced into).
Fairness ==
    \* A running loader thread eventually finishes.
    /\ WF_vars(FinishOk)
    \* Every caller's normal progress steps eventually execute when enabled.
    /\ \A c \in Callers :
           /\ WF_vars(Enter(c))
           /\ WF_vars(Check1(c))
           /\ WF_vars(Register(c))
           /\ WF_vars(Check2(c))
           /\ WF_vars(PanicCheck(c))
           /\ WF_vars(Cas(c))
           /\ WF_vars(WonCheck(c))
           /\ WF_vars(SpawnSucceed(c))
           /\ WF_vars(Check3(c))
           /\ WF_vars(LateRegister(c))
           /\ WF_vars(Wake(c))
           /\ WF_vars(RetryAfterFail(c))
\* Complete temporal specification with initial state, transitions, and fairness.
Spec == Init /\ [][Next]_vars /\ Fairness
\* Promise 1: one loader thread at a time.
INV_OneLoaderAtATime == activeThreads <= 1
\* Promise 2: every spawn after the first follows a panic, so once a load
\* succeeds no further loader thread is spawned.
INV_SpawnsFollowPanics == totalSpawns <= panics + 1
\* Promise 3: whenever loading is TRUE, either a caller is mid-spawn, a loader
\* thread is running, or roots is already populated (never stranded).
INV_LoadingBackedByThreadOrRoots ==
    loading => (activeThreads > 0 \/ roots # "none"
                \/ \E c \in Callers : pc[c] \in {"won_check", "spawn"})
\* Promise 4: neither a spawn failure nor a loader panic is cached in the OnceCell.
INV_NoCachedError == roots \in {"none", "ok"}
\* Promise 5: no caller ever completes with Ok before roots holds Ok.
INV_OkResultMatchesRoots == \A c \in Callers : pc[c] = "done" => roots = "ok"
\* Promise 6: each call starts at most one load, so the waiters of a panicked
\* load fail with it rather than spawning loader after loader.
INV_OneLoadPerCall == \A c \in Callers : attempts[c] <= 1
\* Promise 7: a call reaches its spawn only with a panic snapshot that is
\* still current, so a caller that passed PanicCheck before another caller's
\* load panicked never starts even its first load on that stale snapshot.
INV_FreshSnapshotAtSpawn == \A c \in Callers : pc[c] = "spawn" => seen[c] = panics
\* Promise 8 (liveness): every caller that retries eventually receives the
\* loaded root store, despite racing, transient spawn failures and panics.
LIVE_AllCallersSucceed == <>(\A c \in Callers : pc[c] = "done")
====
