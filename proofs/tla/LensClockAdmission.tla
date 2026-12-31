--------------------------- MODULE LensClockAdmission ---------------------------
\* A lens caller needs the engine clock before it can process any input.
\* A pool can refuse the timer immediately or accept it without running it yet.
\* Refusal must not publish an engine; dropping the last owner stops an accepted clock.
\* Rust: crates/foundation/lens/src/engine/clock.rs
\* `start`, `StopOnDrop`
EXTENDS Naturals                                                        \* Count the stores sharing a clock.
CONSTANT Fault                                                          \* Each control breaks one admission or release decision.
VARIABLES phase, job, owners, live, readInput                              \* Observe timer ownership and any demand for a document.
vars == <<phase, job, owners, live, readInput>>                             \* Every recorded fact belongs to the same engine.
Init == /\ phase = "start" /\ owners = 0                                   \* Two stores are about to share an engine.
        /\ job \in {"queued", "refused", "ended"}                          \* The worker may not have polled the timer yet.
        /\ live = FALSE /\ readInput = FALSE                              \* No input was touched before startup.
Accept == IF job = "queued" THEN Fault # "reject" ELSE Fault = job        \* Only outstanding work can supply future ticks.
Start == /\ phase = "start" /\ phase' = "shared" /\ UNCHANGED job             \* Inspect the handle once, without waiting.
         /\ owners' = IF Accept THEN 2 ELSE 0                               \* A failed engine cannot be published.
         /\ live' = Accept /\ readInput' = (Accept \/ Fault = "read")       \* A caller cannot poll its input through a failed clock.
Release == /\ phase \in {"shared", "last"} /\ UNCHANGED <<job, readInput>>   \* Release the two callers in order.
           /\ phase' = IF phase = "shared" THEN "last" ELSE "done"          \* The final drop must cancel the job.
           /\ owners' = IF owners > 0 THEN owners - 1 ELSE 0                \* Refused engines have no owners to release.
           /\ live' = (live /\ (IF owners = 2 THEN Fault # "early" ELSE Fault = "leak"))  \* Keep a clock only while shared.
Next == Start \/ Release                                                   \* Observe startup, one drop, and final cleanup.
\* No refusal may reach the input; a queued job must live for precisely the engine's lifetime.
INV_Clock == phase # "start" =>                                            \* Check each visible state after admission.
    /\ readInput = (job = "queued")                                        \* Only a caller with a pending clock may consume input.
    /\ live = (job = "queued" /\ phase # "done")                           \* One remaining store must still receive ticks.
    /\ (owners > 0) = live                                                 \* No owner can be left without its clock.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
