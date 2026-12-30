--------------------------- MODULE WorkerHookLoss ---------------------------
\* A native worker runs its hook between jobs. The hook can unwind after startup.
\* The pool must never advertise a dead worker, lose an accepted completion, or
\* refuse the healthy worker's sentinel. Closing must precede visible worker exit.
\* Rust: crates/foundation/workers/src/pool/start.rs run_worker, CloseOnExit
EXTENDS Naturals                                                     \* Count job factory calls.
VARIABLES phase, lost, open, queued, ran, late                       \* Observe submission, worker teardown and the orphan completion.
vars == <<phase, lost, open, queued, ran, late>>          \* Carry every observation through the step.
CONSTANT Fault                                                        \* Each red run breaks one transition.
Init == /\ phase = "poll" /\ lost \in BOOLEAN /\ open = TRUE        \* A worker may lose its hook or run normally.
        /\ queued = "pending" /\ ran = 0 /\ late = "none"             \* One accepted job has not started yet.
Poll == /\ phase = "poll" /\ phase' = "exit"                        \* The hook returns or unwinds.
        /\ open' = IF lost THEN Fault = "open" ELSE Fault # "healthy" \* Unwind shuts the pool before worker drop.
        /\ UNCHANGED <<lost,queued,ran,late>>                         \* The worker has not drained its inbox yet.
Exit == /\ phase = "exit" /\ phase' = "submit"                      \* Worker drop counts it out only after settlement.
        /\ queued' = IF ~lost THEN "ran" ELSE IF Fault = "orphan" THEN "pending" ELSE "shutdown" \* Fail orphan jobs.
        /\ ran' = IF lost THEN 0 ELSE 1                               \* A lost worker cannot run the queued factory.
        /\ UNCHANGED <<lost,open,late>>                                \* Exiting cannot silently reopen admission.
Submit == /\ phase = "submit" /\ phase' = "done"                    \* A caller targets the same worker again.
          /\ late' = IF open \/ Fault = "ignore" THEN "accepted" ELSE "shutdown" \* Admission checks closure before launch.
          /\ ran' = IF open /\ ~lost THEN ran+1 ELSE ran              \* The healthy worker runs the new job once.
          /\ UNCHANGED <<lost,open,queued>>                            \* The earlier outcome stays settled.
Next == Poll \/ Exit \/ Submit                                         \* The caller observes each stage in order.
\* Closure precedes exit and preserves both previously queued and later outcomes.
INV_Admission == /\ (phase # "poll" => open = ~lost)                  \* Hook loss must already block new submissions.
                 /\ (phase = "done" => IF lost                         \* Check outcomes once both callers have returned.
                      THEN queued = "shutdown" /\ late = "shutdown" /\ ran = 0 \* No abandoned or spuriously accepted job.
                      ELSE queued = "ran" /\ late = "accepted" /\ ran = 2) \* Healthy work still runs exactly once.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
