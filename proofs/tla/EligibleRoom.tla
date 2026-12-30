--------------------------- MODULE EligibleRoom ---------------------------
\* A caller can wait for either an individual job or one job in a batch.
\* A worker can return its permits or become eligible with room already free.
\* Either change must wake the caller. Closing must wake it without admitting it.
\* No caller may take two places, take a peer's place when bound, or keep a
\* reservation while waiting or after cancellation.
\* Rust: crates/foundation/workers/src/pool/routing.rs PoolShared::wait_for_room, PoolShared::admit_anywhere
\* Rust: crates/foundation/workers/src/worker/shared.rs Admitted::drop, WorkerShared::unmark, WorkerShared::shutdown
EXTENDS Naturals                                                          \* Number the two workers on one node.
CONSTANT Fault                                                            \* Each fault breaks a different wait rule.
VARIABLES phase, bound, batch, cancel, free, watched, held, closed, awake  \* Track eligibility separately from the wake it causes.
vars == <<phase,bound,batch,cancel,free,watched,held,closed,awake>>         \* The entire state of this wait.
Init == /\ phase = "full" /\ bound \in BOOLEAN /\ batch \in BOOLEAN        \* Singles and batches may both name a worker.
        /\ cancel \in BOOLEAN /\ free = {} /\ held = {} /\ watched = {}    \* The caller might cancel while pending.
        /\ closed = FALSE /\ awake = FALSE                                \* The pool starts open with no wake due.
Allowed == IF bound THEN {0} ELSE {0,1}                                    \* Only unbound jobs can use the peer.
Watch == /\ phase = "full" /\ phase' = "waiting"                          \* Subscribe before the final capacity check.
         /\ watched' = IF Fault = "pin" \/ (batch /\ Fault = "batch")    \* Pinning either path loses peer progress.
                       THEN {0} ELSE Allowed                              \* Watch every eligible worker.
         /\ held' = IF Fault = "reserve" THEN {0,1} ELSE {}                \* A pending job must not reserve multiple places.
         /\ UNCHANGED <<bound,batch,cancel,free,closed,awake>>             \* Waiting does not free a job.
Release == /\ phase = "waiting" /\ phase' = "retry"                       \* Either worker may finish first.
           /\ free' \in {{0},{1},{0,1}}                                    \* One or both candidates have room now.
           /\ awake' = (free' \cap watched # {})                          \* Publish both permits before waking subscribers.
           /\ UNCHANGED <<bound,batch,cancel,watched,held,closed>>         \* The caller may drop its wait before polling again.
Recover == /\ phase = "waiting" /\ ~bound /\ phase' = "retry"             \* A stalled peer recovers without dropping a job.
           /\ free' = {1} /\ awake' = (1 \in watched /\ Fault # "recover") \* Its existing room becomes usable at that instant.
           /\ UNCHANGED <<bound,batch,cancel,watched,held,closed>>         \* No other worker has to finish a job.
Close == /\ phase = "waiting" /\ phase' = "retry" /\ closed' = TRUE       \* A batch has already handed over its earlier jobs.
         /\ free' \in {{},{0}} /\ awake' = (Fault # "silent")              \* Shutdown may race a release or arrive on its own.
         /\ UNCHANGED <<bound,batch,cancel,watched,held>>                 \* Already admitted jobs keep their own permits.
Ready == free \cap (IF Fault = "steal" THEN {0,1} ELSE watched)           \* Use only room allowed by routing.
Retry == /\ phase = "retry" /\ phase' = "done"                            \* Process the wake without a new submission.
         /\ held' = IF closed /\ Fault # "late" THEN {}                    \* Shutdown wins even when a slot would fit.
                    ELSE IF cancel /\ Fault # "leak" THEN {}               \* Cancellation leaves no reservation behind.
                    ELSE IF Fault = "twice" THEN Ready                     \* Taking every available place is a bug.
                    ELSE IF 0 \in Ready THEN {0} ELSE Ready                \* Pick one available candidate.
         /\ UNCHANGED <<bound,batch,cancel,free,watched,closed,awake>>     \* The target does not change while waiting.
Next == Watch \/ Release \/ Recover \/ Close \/ Retry                       \* A single change must be sufficient.
\* An eligible change wakes the waiter; only a live, open request can claim one allowed place.
INV_Room == /\ (phase = "retry" /\ (closed \/ free \cap Allowed # {}) => awake) \* A sleeping caller cannot rely on another release.
            /\ IF phase # "done" THEN held = {}                            \* No capacity is held while parked.
               ELSE IF closed \/ cancel \/ free \cap Allowed = {} THEN held = {} \* No job after shutdown or cancellation.
               ELSE held \in {{0},{1}} /\ held \subseteq (free \cap Allowed) \* Progress means exactly one permitted owner.
Spec == Init /\ [][Next]_vars                                              \* Waiting between steps leaves the decision unchanged.
=============================================================================
