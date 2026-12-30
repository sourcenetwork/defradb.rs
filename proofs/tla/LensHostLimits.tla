--------------------------- MODULE LensHostLimits ---------------------------
\* A migration author tries a finite lens offline before using it in a database.
\* The host must enforce the same per-document limits, not report success for a
\* transform that exhausted its budget. Empty lists must still pass through.
\* Rust: tools/lens-host/src/main.rs
\* `run`
EXTENDS Naturals                                                  \* Compare work against the per-document budget.
CONSTANT Fault                                                     \* One incorrect choice in each negative run.
VARIABLES phase, input, policy, output                              \* Observe both the selected profile and the actual outcome.
vars == <<phase, input, policy, output>>                            \* Record the whole offline run.
Database == [fuel |-> 4, ticks |-> 2, period |-> 1, memory |-> 8, calls |-> 1] \* Scaled limits, including the shared tick period.
Idle == [fuel |-> 0, ticks |-> 0, period |-> 0, memory |-> 0, calls |-> 0] \* No guest is running yet.
Host == [Database EXCEPT !.fuel = IF Fault = "fuel" THEN 0 ELSE @,  \* Zero means no fuel cap.
                         !.ticks = IF Fault = "ticks" THEN 0 ELSE @, \* Keep the deadline.
                         !.period = IF Fault = "period" THEN 2 ELSE @, \* Keep the same elapsed time between ticks.
                         !.memory = IF Fault = "memory" THEN 0 ELSE @, \* Keep the instance limit.
                         !.calls = IF Fault = "calls" THEN 0 ELSE @] \* Bound simultaneous calls too.
Init == /\ input \in {"empty", "small", "costly"}                 \* No guest, a small finite guest or a costly finite guest.
        /\ phase = "load" /\ policy = Idle /\ output = "none"   \* Nothing has run yet.
Load == /\ phase = "load" /\ phase' = "run"                        \* Select limits before executing a module.
        /\ policy' = IF input = "empty" /\ Fault # "empty" THEN Idle ELSE Host \* Empty inputs do not need a runtime.
        /\ UNCHANGED <<input, output>>                              \* Do not print the input early.
Run == /\ phase = "run" /\ phase' = "done"                         \* Complete one batch.
       /\ output' = IF policy = Idle THEN "input"                 \* Preserve the array as supplied.
                    ELSE IF input = "costly" /\ policy.fuel # 0 /\ Fault # "leak" THEN "fuel error" \* Never emit a partial result.
                    ELSE IF Fault = "reject" THEN "error" ELSE "json" \* Small work produces JSON.
       /\ UNCHANGED <<input, policy>>                               \* Keep the profile for the whole call.
Next == Load \/ Run                                                 \* Always choose the profile before running.
\* The offline outcome agrees with a database call; no guest is started for an empty list.
INV_Profile == phase = "done" =>                                    \* Inspect what the author sees.
    IF input = "empty" THEN policy = Idle /\ output = "input"     \* Passthrough does not consume a budget.
    ELSE policy = Database /\ output = (IF input = "costly" THEN "fuel error" ELSE "json") \* Enforce the complete profile.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
