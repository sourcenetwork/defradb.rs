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
\* Each workload stresses just one limit; zero in a host limit means no cap.
Work == [fuel |-> IF input = "costly" THEN 5 ELSE 1,               \* One guest needs more than four fuel units.
         memory |-> IF input = "large" THEN 9 ELSE 1,              \* One needs more than eight units of instance memory.
         busy |-> IF input = "busy" THEN 1 ELSE 0,                 \* An earlier call can still hold the only permit.
         elapsed |-> IF input = "slow" THEN 3 ELSE 0]              \* Count uninterrupted work starting just after a clock tick.
\* The first callback is two periods away; subsequent callbacks are one period apart.
Expired == policy.ticks # 0 /\ Work.elapsed >= (policy.ticks + 1) * policy.period \* The last callback interrupts the guest.
\* Observe the call while the earlier permit, if any, is still held.
Result == CASE policy.calls # 0 /\ Work.busy >= policy.calls -> "wait" \* Wait rather than start an extra guest.
            [] policy.memory # 0 /\ Work.memory > policy.memory -> "memory error" \* Cannot allocate this instance.
            [] Expired -> "timeout"                                \* The guest spent its final tick.
            [] policy.fuel # 0 /\ Work.fuel > policy.fuel ->         \* Fuel exhaustion must not emit JSON.
                 IF Fault = "leak" THEN "json" ELSE "fuel error"     \* Only the leak bug publishes a failed result.
            [] OTHER -> IF Fault = "reject" THEN "error" ELSE "json" \* The guest fits every limit.
Init == /\ input \in {"empty", "small", "costly", "large", "slow", "busy"} \* Try each reason to withhold a result.
        /\ phase = "load" /\ policy = Idle /\ output = "none"   \* Nothing has run yet.
Load == /\ phase = "load" /\ phase' = "run"                        \* Select limits before executing a module.
        /\ policy' = IF input = "empty" /\ Fault # "empty" THEN Idle ELSE Host \* Empty inputs do not need a runtime.
        /\ UNCHANGED <<input, output>>                              \* Do not print the input early.
Run == /\ phase = "run" /\ phase' = "done"                         \* Observe admission, failure or a completed result.
       /\ output' = IF policy = Idle THEN "input" ELSE Result       \* Only an empty pipeline should skip execution.
       /\ UNCHANGED <<input, policy>>                               \* Keep the profile for the whole call.
Next == Load \/ Run                                                 \* Always choose the profile before running.
\* Compare the observed outcome, not the profile record, with each database example.
INV_Profile == phase = "done" =>                                    \* Inspect the call after the admission decision.
    output = CASE input = "empty" -> "input"                        \* No guest is started.
               [] input = "small" -> "json"                         \* A small call succeeds.
               [] input = "costly" -> "fuel error"                  \* Five units exceed the four available.
               [] input = "large" -> "memory error"                 \* Nine units cannot fit.
               [] input = "slow" -> "timeout"                       \* Two callbacks have fired after three periods.
               [] input = "busy" -> "wait"                          \* The permit is still occupied.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
