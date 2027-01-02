--------------------------- MODULE BlockingCompletion ---------------------------
\* An Edge caller can cancel blocking work that still owns a resource.
\* It must never observe completion or join the task before release, lose a
\* terminal result, or dispose the captured resource twice.
\* Rust: crates/foundation/edge/src/platform/native.rs Rt::blocking, JoinHandle::is_finished
EXTENDS Naturals                                                       \* Count captured resource drops.
CONSTANT Fault                                                          \* Inject one incorrect observation.
VARIABLES phase, abort, finished, joined, drops                          \* Cancellation can precede completion.
vars == <<phase,abort,finished,joined,drops>>                             \* One submitted job and its join handle.
Init == /\ phase = "held" /\ abort \in BOOLEAN /\ drops = 0               \* The closure has entered and waits for release.
        /\ finished = FALSE /\ joined = "pending"                         \* Its handle is live.
Probe == /\ phase = "held" /\ phase' = "probe"                           \* Observe before releasing the closure.
         /\ finished' = (abort /\ Fault = "early")                       \* A request to cancel is not an exit.
         /\ joined' = IF abort /\ Fault = "join" THEN "cancelled" ELSE "pending" \* No premature join.
         /\ UNCHANGED <<abort,drops>>                                      \* The closure still owns the resource.
Release == /\ phase = "probe" /\ phase' = "done"                         \* The closure returns and its captures drop.
           /\ drops' = IF Fault = "twice" THEN 2 ELSE 1                   \* Release exactly once.
           /\ finished' = (Fault # "stale")                               \* Finish becomes observable after disposal.
           /\ joined' = IF abort /\ Fault # "success" THEN "cancelled" ELSE "ok" \* The terminal result honors cancellation.
           /\ UNCHANGED abort                                             \* Do not change the request.
Next == Probe \/ Release                                                  \* Poll on both sides of release.
\* Completion and join are not visible while a closure can still use its resource.
INV_Finished == /\ finished = (drops = 1)                                \* A positive probe requires one disposal.
                /\ joined = (IF phase # "done" THEN "pending" ELSE IF abort THEN "cancelled" ELSE "ok") \* No early or wrong result.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
