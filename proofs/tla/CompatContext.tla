--------------------------- MODULE CompatContext ---------------------------
\* An embedding caller can drive a future with no runtime or a foreign one entered.
\* A direct or spawned poll must never inherit that context instead of the edge’s,
\* leave the edge entered on return, or lose the outer context on unwinding.
\* Rust: crates/foundation/edge/src/platform/native.rs Rt::drive_erased
CONSTANT Fault                                                          \* Misplace one runtime context.
VARIABLES phase, prior, panic, direct, spawned, current                   \* The caller's entry and observations on each path.
vars == <<phase,prior,panic,direct,spawned,current>>                      \* Model a scoped runtime entry.
Init == /\ phase = "call" /\ prior \in {"none","foreign"} /\ panic \in BOOLEAN \* A caller might already own a runtime.
        /\ current = prior /\ direct = "" /\ spawned = ""                \* Neither poll has run yet.
Poll == /\ phase = "call" /\ phase' = "poll"                            \* Drive the same operation directly and on a worker.
        /\ current' = IF Fault = "inherit" THEN prior ELSE "edge"        \* The direct guard shadows other entries.
        /\ direct' = current' /\ spawned' = IF Fault = "worker" THEN "foreign" ELSE "edge" \* Capture both identities.
        /\ UNCHANGED <<prior,panic>>                                      \* Retain the caller's original entry.
Leave == /\ phase = "poll" /\ phase' = "done"                           \* A normal return or unwind drops the guard.
         /\ current' = IF Fault = "leak" \/ (panic /\ Fault = "panic") THEN current ELSE prior \* No permanent entry.
         /\ UNCHANGED <<prior,panic,direct,spawned>>                      \* Preserve the observed poll identities.
Next == Poll \/ Leave                                                     \* The owned context lasts only for the drive.
\* All polls must see the owned context without changing the caller after return.
INV_Context == /\ (phase # "call" => direct = "edge" /\ spawned = "edge") \* Both paths agree with the owner.
               /\ (phase = "done" => current = prior)                    \* A panic restores the same stack as success.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
