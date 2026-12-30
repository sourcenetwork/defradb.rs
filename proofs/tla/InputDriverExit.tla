--------------------------- MODULE InputDriverExit ---------------------------
\* A network can drop an input driver in flight or refuse it before its first poll.
\* The lost driver must never strand its own batch, steal a sibling's queued key,
\* or leave a late enqueue in a retired lane. Healthy idle exits must not close
\* new work, and a fresh request must never join an abandoned flight.
\* Rust: crates/building-blocks/inputs/src/service.rs LaneDriveState::cancel, Inner::pump
CONSTANT Fault                                                         \* Each red run breaks one queue transition.
VARIABLES phase, mode, early, retired, carried, queued, retry             \* Observe carried, waiting and freshly retried keys separately.
vars == <<phase,mode,early,retired,carried,queued,retry>>                 \* Preserve the driver and submission history.
Init == /\ phase = "exit" /\ mode \in {"cancel","refuse","idle","all"} \* A cancelled owner, refused helper, normal return or sole refusal.
        /\ early \in BOOLEAN /\ retired = FALSE                           \* The enqueue can race the driver's exit on either side.
        /\ carried = IF mode = "all" THEN "none" ELSE "running"           \* Only an unstarted lone driver has no current batch.
        /\ queued = IF early THEN "waiting" ELSE "held"                   \* A sender may hold a stale reference to the lane.
        /\ retry = "none"                                                 \* A fresh request has not joined yet.
Last == mode \in {"cancel","all"}                                         \* Only these exits leave no owner for pending work.
Exit == /\ phase = "exit" /\ phase' = "submit"                           \* Hand off the slot or retire the dead lane atomically.
        /\ retired' = IF Last THEN Fault # "leak" ELSE Fault = "steal"   \* A refused extra helper leaves a sibling in charge.
        /\ carried' = IF mode = "cancel" THEN IF Fault = "batch" THEN "running" ELSE "closed" \* Close the lost batch.
                       ELSE IF mode = "all" THEN "none" ELSE "ok"          \* Otherwise the survivor delivers its own result.
        /\ queued' = IF retired' /\ early THEN "closed" ELSE queued        \* Take only waiting keys in a retired lane.
        /\ UNCHANGED <<mode,early,retry>>                                 \* Keep the submission order fixed.
Submit == /\ phase = "submit" /\ phase' = "retry"                       \* Complete a sender that was holding an old lane reference.
          /\ queued' = IF retired THEN IF ~early /\ Fault = "late" THEN "waiting" ELSE "closed" \* Never strand a late push.
                         ELSE IF Last THEN "waiting" ELSE "ok"           \* A surviving or newly claimed idle slot fetches the key.
          /\ UNCHANGED <<mode,early,carried,retired,retry>>                \* The lost driver cannot come back.
Retry == /\ phase = "retry" /\ phase' = "done"                           \* A later request must be able to fetch a fresh answer.
         /\ retry' = IF retired /\ Fault = "stale" THEN "closed" ELSE "ok" \* Remove the abandoned lane before waking callers.
         /\ UNCHANGED <<mode,early,carried,queued,retired>>               \* Retrying does not rewrite the first answers.
Next == Exit \/ Submit \/ Retry                                            \* Check both enqueue orders for each ownership transition.
\* Settlement and subsequent requests must follow ownership, not whether a task started.
INV_Owner == phase = "done" =>                                          \* Check the caller-visible results after retry.
  /\ carried = (CASE mode = "cancel" -> "closed" [] mode = "all" -> "none" [] OTHER -> "ok") \* Settle the right batch.
  /\ queued = (IF Last THEN "closed" ELSE "ok")                           \* Leave a living driver's queue alone.
  /\ retry = "ok"                                                        \* No later caller is trapped in a retired lane.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
