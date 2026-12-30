--------------------------- MODULE FinalHandle ----------------------------
\* A caller keeps the completion but releases the last handle to a running pool.
\* Final drop must never invalidate a requested drain or revive abandoned work.
\* Rust: crates/foundation/workers/src/pool/mod.rs PoolShared::shutdown, Handle::drop
CONSTANT Fault                                                   \* A single alternative close policy.
VARIABLES phase, request, closing, forced, result                \* A pending job is held behind a gate.
vars == <<phase,request,closing,forced,result>>                   \* Observe the completion independently of the handle.
Init == /\ phase = "held" /\ result = "pending"                \* The job already entered.
        /\ request \in {"none", "drain", "abandon", "timeout"}  \* A call can precede last drop.
        /\ closing = FALSE /\ forced = FALSE                     \* The pool begins open.
Request == /\ phase = "held" /\ phase' = "drop"               \* The handle still belongs to the caller.
           /\ closing' = (request # "none")                     \* A deadline is imposed after closing.
           /\ forced' = (request \in {"abandon", "timeout"})     \* The worker can already have been told to stop.
           /\ UNCHANGED <<request,result>>                        \* The gate is still shut.
Drop == /\ phase = "drop" /\ phase' = "release"                \* Release the final handle.
        /\ closing' = TRUE                                      \* Admission always stops.
        /\ forced' = ((forced /\ Fault # "revive") \/ Fault = "cancel" \/ (~closing /\ Fault # "leak")) \* Only a new shutdown forces abandonment.
        /\ UNCHANGED <<request,result>>                           \* No completion is consumed by dropping the pool.
Release == /\ phase = "release" /\ phase' = "done"             \* Release the pending job.
           /\ result' = IF forced THEN "stopped" ELSE "value"    \* A live waiter returns its answer.
           /\ UNCHANGED <<request,closing,forced>>                \* Shutdown cannot be undone.
Next == Request \/ Drop \/ Release                                \* One caller acts in order.
\* Only a prior graceful request permits the outstanding job to finish.
INV_Drain == phase = "done" =>                                  \* Check the outcome at the completion handle.
    /\ closing /\ result = (IF request = "drain" THEN "value" ELSE "stopped") \* No new work and no surprise cancellation.
Spec == Init /\ [][Next]_vars                                    \* Stuttering does not change the policy.
=============================================================================
