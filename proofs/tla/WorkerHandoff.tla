--------------------------- MODULE WorkerHandoff ---------------------------
\* A batch submitter holds an admitted job while a worker starts draining.
\* The worker must never leave before handoff, admit new jobs, lose either
\* wake, leak room on cancellation, or run a published job more than once.
\* Rust: crates/foundation/workers/src/worker/shared.rs Admitted::drop, WorkerShared::shutdown
EXTENDS Naturals                                                        \* Count deliveries to a caller.
CONSTANT Fault                                                          \* Break one drain obligation at a time.
VARIABLES phase, publish, stopped, wake, room, runs, late                 \* Track one held job and one late submission.
vars == <<phase,publish,stopped,wake,room,runs,late>>                     \* A held job can be handed over or cancelled.
Init == /\ phase = "held" /\ publish \in BOOLEAN                        \* One admission exists outside the inbox.
        /\ stopped = FALSE /\ wake = FALSE /\ room = FALSE              \* The job owns the only slot.
        /\ runs = 0 /\ late = FALSE                                     \* No work has been executed yet.
Drain == /\ phase = "held" /\ phase' = "parked"                         \* Shutdown arrives before the batch does.
         /\ stopped' = (Fault = "early")                               \* An empty inbox is not sufficient to stop.
         /\ late' = (Fault = "late")                                   \* Closing admission refuses another caller.
         /\ UNCHANGED <<publish,wake,room,runs>>                        \* Draining does not dispose of the held job.
Handoff == /\ phase = "parked" /\ phase' = "resume"                     \* The caller queues the job or drops it.
           /\ wake' = (IF publish THEN Fault # "silent" ELSE Fault # "cancel") \* Either outcome wakes the parked worker.
           /\ room' = (~publish /\ Fault # "leak")                      \* Only cancellation releases room immediately.
           /\ UNCHANGED <<publish,stopped,runs,late>>                    \* No job can run on the submitter.
Finish == /\ phase = "resume" /\ phase' = "done"                        \* A woken worker checks its obligations again.
          /\ runs' = IF ~publish THEN 0 ELSE IF Fault = "twice" THEN 2 ELSE 1 \* Run only the published job, once.
          /\ room' = (room \/ publish) /\ stopped' = wake                \* A silent handoff leaves shutdown stuck.
          /\ UNCHANGED <<publish,wake,late>>                             \* Admission stays closed.
Next == Drain \/ Handoff \/ Finish                                        \* The held interval ends before the final turn.
\* A held job prevents exit, then publication runs once or cancellation frees room without running.
INV_Handoff == /\ ~late /\ (phase # "done" => ~stopped)                 \* Refuse new jobs and forbid early exit.
               /\ (phase = "done" => (stopped /\ room /\                \* The last release makes shutdown complete.
                      runs = (IF publish THEN 1 ELSE 0)))                \* The caller cannot lose or duplicate a result.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
