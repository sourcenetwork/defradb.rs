---- MODULE SystemRootsLoader ----
\* Several HTTPS or WSS dials can arrive at once on a process that has not yet
\* read the operating system's root certificates. Only one background OS thread
\* may ever be spawned to read those certificates, because spawning one thread
\* per connection would exhaust threads and stall the network edge. Every caller
\* must eventually receive the loaded root store, even if spawning the thread
\* fails transiently at first and must be retried by a later dial.
\*
\* This models SystemRootsLoader::get_with, SystemRootsLoader::finish, and
\* LazyTls::get_with in crates/building-blocks/net/src/tls.rs.
\*
\* Import standard integer arithmetic for counting spawns and retries.
EXTENDS Naturals
\* The set of concurrent callers, the cap on transient spawn failures, and four
\* switches that each plant one bug when flipped from the real implementation.
CONSTANTS Callers, MaxSpawnFails, KeepLoadingOnFinish, CacheSpawnFailure,
          ClearLoadingOnSpawnFail, RegisterNotifiedEarly
\* Track the cached roots cell, the election flag, each caller's step, each
\* caller's Notify registration and wakeup bit, running threads, total spawns,
\* and how many transient spawn failures have occurred so far.
VARIABLES roots, loading, pc, armed, woken, activeThreads, totalSpawns, spawnFails
\* Tuple of all state variables, used for fairness and unchanged clauses.
vars == <<roots, loading, pc, armed, woken, activeThreads, totalSpawns, spawnFails>>
\* The possible states of the OnceCell holding the loaded root store.
RootsStates == {"none", "ok", "spawn_err"}
\* The program counter steps inside SystemRootsLoader::get_with.
PcStates == {"check1", "register", "check2", "cas", "spawn", "check3", "late_reg", "wait", "failed", "done"}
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
    \* The number of background loader threads currently executing.
    /\ activeThreads \in 0..Cardinality_Bound
    \* The cumulative count of loader threads successfully spawned.
    /\ totalSpawns \in 0..Cardinality_Bound
    \* The cumulative count of transient thread-spawn failures.
    /\ spawnFails \in 0..MaxSpawnFails
\* Helper that models Notify::notify_waiters by waking every armed caller.
WakeAllArmed == [c \in Callers |-> IF armed[c] THEN TRUE ELSE woken[c]]
\* Initially the cell is empty, no thread is loading, and all callers enter check1.
Init ==
    \* No root store has been loaded yet.
    /\ roots = "none"
    \* No caller owns the loader election slot.
    /\ loading = FALSE
    \* Every caller begins at the fast-path roots.get() check.
    /\ pc = [c \in Callers |-> "check1"]
    \* No caller has registered a Notify waiter yet.
    /\ armed = [c \in Callers |-> FALSE]
    \* No caller has received a wakeup signal yet.
    /\ woken = [c \in Callers |-> FALSE]
    \* Zero background loader threads are running.
    /\ activeThreads = 0
    \* Zero background loader threads have been spawned.
    /\ totalSpawns = 0
    \* Zero transient spawn failures have happened yet.
    /\ spawnFails = 0
\* Step 1: fast-path read of self.roots.get() at the top of the loop.
Check1(c) ==
    \* Enabled when caller c is at the fast-path read.
    /\ pc[c] = "check1"
    \* If roots is populated, return immediately; otherwise proceed to register.
    /\ pc' = [pc EXCEPT ![c] = IF roots = "ok" THEN "done"
                               ELSE IF roots = "spawn_err" THEN "failed"
                               ELSE "register"]
    \* Reading roots changes no other variable.
    /\ UNCHANGED <<roots, loading, armed, woken, activeThreads, totalSpawns, spawnFails>>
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
    /\ UNCHANGED <<roots, loading, activeThreads, totalSpawns, spawnFails>>
\* Step 3: re-check self.roots.get() after registering Notify to close the window.
Check2(c) ==
    \* Enabled when caller c is at the post-registration roots check.
    /\ pc[c] = "check2"
    \* Return if roots appeared, otherwise attempt the loading CAS.
    /\ pc' = [pc EXCEPT ![c] = IF roots = "ok" THEN "done"
                               ELSE IF roots = "spawn_err" THEN "failed"
                               ELSE "cas"]
    \* Clear Notify registration if returning early; keep it if continuing.
    /\ armed' = [armed EXCEPT ![c] = IF roots = "none" THEN armed[c] ELSE FALSE]
    \* Clear any pending wakeup bit if returning early.
    /\ woken' = [woken EXCEPT ![c] = IF roots = "none" THEN woken[c] ELSE FALSE]
    \* No shared loader state changes during this read.
    /\ UNCHANGED <<roots, loading, activeThreads, totalSpawns, spawnFails>>
\* Step 4: try loading.compare_exchange(false, true) to become the sole loader.
Cas(c) ==
    \* Enabled when caller c is attempting the election CAS.
    /\ pc[c] = "cas"
    \* If loading was false, claim it and proceed to spawn; otherwise skip to check3.
    /\ IF ~loading THEN
           \* Claim the election flag atomically.
           /\ loading' = TRUE
           \* Move to the thread spawn step.
           /\ pc' = [pc EXCEPT ![c] = "spawn"]
       ELSE
           \* Another caller or completed load already holds the flag.
           /\ loading' = loading
           \* Re-check roots before parking on notified.await.
           /\ pc' = [pc EXCEPT ![c] = "check3"]
    \* Election does not alter roots, Notify state, or thread counters.
    /\ UNCHANGED <<roots, armed, woken, activeThreads, totalSpawns, spawnFails>>
\* Step 5a: the elected caller successfully spawns the background loader thread.
SpawnSucceed(c) ==
    \* Enabled when caller c holds the election slot and is spawning the thread.
    /\ pc[c] = "spawn"
    \* Keep counters within the model-checking bound.
    /\ activeThreads < Cardinality_Bound
    /\ totalSpawns < Cardinality_Bound
    \* One new background loader thread begins running.
    /\ activeThreads' = activeThreads + 1
    \* Record that a loader thread was spawned.
    /\ totalSpawns' = totalSpawns + 1
    \* Caller c proceeds to check3 and then waits for the thread to finish.
    /\ pc' = [pc EXCEPT ![c] = "check3"]
    \* Spawning does not change roots, loading, Notify state, or failure count.
    /\ UNCHANGED <<roots, loading, armed, woken, spawnFails>>
\* Step 5b: spawning the background thread fails transiently (e.g., EAGAIN).
SpawnFail(c) ==
    \* Enabled when caller c is spawning and the failure budget is not exhausted.
    /\ pc[c] = "spawn"
    /\ spawnFails < MaxSpawnFails
    \* Record this transient spawn failure.
    /\ spawnFails' = spawnFails + 1
    \* Real code leaves roots empty; the buggy switch caches the spawn error.
    /\ roots' = IF CacheSpawnFailure /\ roots = "none" THEN "spawn_err" ELSE roots
    \* Real code releases loading = FALSE; the buggy switch leaves it stuck TRUE.
    /\ loading' = IF ClearLoadingOnSpawnFail THEN FALSE ELSE loading
    \* Caller c returns Err(error) and drops its Notify registration.
    /\ pc' = [pc EXCEPT ![c] = "failed"]
    \* Drop caller c's own Notify registration when returning.
    /\ armed' = [armed EXCEPT ![c] = FALSE]
    \* Wake every other armed waiter so one can retry; clear c's wakeup bit.
    /\ woken' = [WakeAllArmed EXCEPT ![c] = FALSE]
    \* No thread was spawned on failure.
    /\ UNCHANGED <<activeThreads, totalSpawns>>
\* Step 6: final self.roots.get() check right before notified.await.
Check3(c) ==
    \* Enabled when caller c is at the pre-wait roots check.
    /\ pc[c] = "check3"
    \* If roots is ready, return; otherwise enter wait (or late_reg under the bug).
    /\ pc' = [pc EXCEPT ![c] = IF roots = "ok" THEN "done"
                               ELSE IF roots = "spawn_err" THEN "failed"
                               ELSE IF RegisterNotifiedEarly THEN "wait"
                               ELSE "late_reg"]
    \* Drop Notify registration if returning; otherwise preserve it.
    /\ armed' = [armed EXCEPT ![c] = IF roots = "none" THEN armed[c] ELSE FALSE]
    \* Drop pending wakeup if returning; otherwise preserve it.
    /\ woken' = [woken EXCEPT ![c] = IF roots = "none" THEN woken[c] ELSE FALSE]
    \* No shared loader state changes during this read.
    /\ UNCHANGED <<roots, loading, activeThreads, totalSpawns, spawnFails>>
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
    /\ UNCHANGED <<roots, loading, activeThreads, totalSpawns, spawnFails>>
\* Step 7: notified.await completes once notify_waiters() has woken this caller.
Wake(c) ==
    \* Enabled when caller c is parked and its Notify waiter has been signalled.
    /\ pc[c] = "wait"
    /\ woken[c]
    \* Consume the Notify registration and loop back to check1.
    /\ armed' = [armed EXCEPT ![c] = FALSE]
    /\ woken' = [woken EXCEPT ![c] = FALSE]
    /\ pc' = [pc EXCEPT ![c] = "check1"]
    \* Waking changes no shared loader state.
    /\ UNCHANGED <<roots, loading, activeThreads, totalSpawns, spawnFails>>
\* Background loader thread runs SystemRootsLoader::finish(Ok(roots)).
Finish ==
    \* Enabled while at least one background loader thread is running.
    /\ activeThreads > 0
    \* OnceCell::set stores Ok on the first completion and ignores duplicates.
    /\ roots' = IF roots = "none" THEN "ok" ELSE roots
    \* Real code keeps loading TRUE; the buggy switch clears it to FALSE.
    /\ loading' = IF KeepLoadingOnFinish THEN loading ELSE FALSE
    \* One background loader thread exits.
    /\ activeThreads' = activeThreads - 1
    \* Wake every caller that registered Notify before this point.
    /\ woken' = WakeAllArmed
    \* Finishing does not alter callers' pcs, registrations, spawn count, or failures.
    /\ UNCHANGED <<pc, armed, totalSpawns, spawnFails>>
\* A caller whose dial failed transiently retries a fresh LazyTls::get_with call.
RetryAfterFail(c) ==
    \* Enabled when caller c observed a spawn error and has not yet succeeded.
    /\ pc[c] = "failed"
    \* Only retry when the transient error was not cached as permanent failure,
    \* or retry anyway so TLC sees that caching the error traps retries forever.
    /\ pc' = [pc EXCEPT ![c] = "check1"]
    \* Retrying starts with a clean Notify state and changes no shared state.
    /\ UNCHANGED <<roots, loading, armed, woken, activeThreads, totalSpawns, spawnFails>>
\* Any single caller step or background thread completion can happen next.
Next ==
    \/ Finish
    \/ \E c \in Callers :
           \/ Check1(c)
           \/ Register(c)
           \/ Check2(c)
           \/ Cas(c)
           \/ SpawnSucceed(c)
           \/ SpawnFail(c)
           \/ Check3(c)
           \/ LateRegister(c)
           \/ Wake(c)
           \/ RetryAfterFail(c)
\* Fairness ensures enabled progress steps eventually execute (except SpawnFail,
\* which is an optional fault, not something the system is forced to trigger).
Fairness ==
    \* A running loader thread eventually finishes.
    /\ WF_vars(Finish)
    \* Every caller's normal progress steps eventually execute when enabled.
    /\ \A c \in Callers :
           /\ WF_vars(Check1(c))
           /\ WF_vars(Register(c))
           /\ WF_vars(Check2(c))
           /\ WF_vars(Cas(c))
           /\ WF_vars(SpawnSucceed(c))
           /\ WF_vars(Check3(c))
           /\ WF_vars(LateRegister(c))
           /\ WF_vars(Wake(c))
           /\ WF_vars(RetryAfterFail(c))
\* Complete temporal specification with initial state, transitions, and fairness.
Spec == Init /\ [][Next]_vars /\ Fairness
\* Promise 1: at most one OS loader thread is ever successfully spawned.
INV_AtMostOneSuccessfulSpawn == totalSpawns <= 1
\* Promise 2: whenever loading is TRUE, either a caller is mid-spawn, a loader
\* thread is running, or roots is already populated (never stranded).
INV_LoadingBackedByThreadOrRoots ==
    loading => (activeThreads > 0 \/ roots # "none" \/ \E c \in Callers : pc[c] = "spawn")
\* Promise 3: a transient spawn failure is never cached into the OnceCell.
INV_NoCachedSpawnError == roots # "spawn_err"
\* Promise 4: no caller ever completes with Ok before roots holds Ok.
INV_OkResultMatchesRoots == \A c \in Callers : pc[c] = "done" => roots = "ok"
\* Promise 5 (liveness): every caller eventually receives the loaded root store,
\* even after concurrent racing and transient thread-spawn failures.
LIVE_AllCallersSucceed == <>(\A c \in Callers : pc[c] = "done")
====
