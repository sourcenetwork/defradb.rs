---------------------------- MODULE DrivenStop ------------------------------
\* Rust: crates/foundation/workers/src/pool/driven.rs, Driver::block_on and stop.
\* The pending task belongs to this thread. Stop may race with its last poll.
\* The driver must never lose a ready result, keep waiting after abandonment or release a task twice.
EXTENDS Naturals                                               \* Count task drops and stop signals.
CONSTANT Fault                                                  \* Select a broken loop or destructor.
VARIABLES phase, request, ready, outcome, drops, signals           \* Inputs, response and cleanup counts.
vars == <<phase, request, ready, outcome, drops, signals>>        \* Complete state.
Init == /\ phase = "check" /\ request \in {"run", "drain", "abandon"} \* Graceful stop is not abandonment.
        /\ ready \in BOOLEAN /\ outcome = "none"                 \* Completion may already hold the result.
        /\ drops = 0 /\ signals = 0                              \* Driver still owns its worker.
Check == /\ phase = "check" /\ phase' = "return"                \* One decision between polls.
         /\ outcome' = CASE Fault = "lost" /\ request = "abandon" -> "shutdown" \* Incorrectly override a result.
                         [] ready -> "result"                   \* Completion wins.
                         [] Fault = "drain" /\ request = "drain" -> "shutdown" \* Do not cancel admitted work.
                         [] request = "abandon" /\ Fault # "spin" -> "shutdown" \* End the wait now.
                         [] OTHER -> "turn"                     \* A live worker can progress.
         /\ drops' = IF outcome' = "shutdown" /\ Fault # "retain" THEN 1 ELSE 0 \* Drop before returning.
         /\ signals' = IF Fault = "signal" THEN 0 ELSE drops'   \* Notify exactly once.
         /\ UNCHANGED <<request, ready>>                         \* Preserve the observed state.
Drop == /\ phase = "return" /\ phase' = "done"                 \* Eventually the driver itself is dropped.
        /\ drops' = IF Fault = "twice" THEN drops + 1 ELSE 1     \* Only a remaining worker is taken.
        /\ signals' = 1                                         \* One final stop report.
        /\ UNCHANGED <<request, ready, outcome>>                 \* No second response.
Next == Check \/ Drop                                           \* Observe both cleanup points.
\* Only unfinished abandoned work fails, and by then this driver no longer owns the task.
INV_Driven == phase # "check" =>                               \* Compare decisions and cleanup independently.
    /\ (outcome = "result") = ready                            \* Never lose a completed poll.
    /\ (outcome = "shutdown") = (~ready /\ request = "abandon") \* Neither a spin nor a premature graceful stop.
    /\ drops = (IF phase = "done" \/ outcome = "shutdown" THEN 1 ELSE 0) \* Drop exactly once.
    /\ signals = drops                                          \* Account for the worker when it stops.
Spec == Init /\ [][Next]_vars                                   \* Allow pauses between transitions.
=============================================================================
