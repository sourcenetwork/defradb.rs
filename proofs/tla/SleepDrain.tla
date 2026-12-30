--------------------------- MODULE SleepDrain ---------------------------
\* A native runtime owner may start draining while a task sleeps.
\* The sleeper must never wake from a mere scope close or stay asleep through
\* root shutdown. Its wake must never shorten the drain deadline or hide unrelated work.
\* Rust: crates/foundation/edge/src/handle.rs Edge::sleep, drain_gate
EXTENDS Naturals                                                       \* Count work still held at the deadline.
CONSTANT Fault                                                         \* Spoil only one wake or accounting rule.
VARIABLES phase, other, awake, expired, remaining                       \* A sleeper and an optional unrelated task.
vars == <<phase,other,awake,expired,remaining>>                         \* The sleep deadline lies beyond the drain budget.
Init == /\ phase = "running" /\ other \in {0,1} /\ awake = FALSE        \* A sleep was polled and registered.
        /\ expired = FALSE /\ remaining = 0                            \* Shutdown has not started.
Scope == /\ phase = "running" /\ phase' = "scope"                      \* A child can close while its runtime runs.
         /\ awake' = (Fault = "scope")                                \* A scope close alone cannot expire this sleep.
         /\ UNCHANGED <<other,expired,remaining>>                        \* No root deadline has fired.
Drain == /\ phase = "scope" /\ phase' = "drain"                        \* The native owner closes its root gate.
         /\ awake' = (Fault # "miss") /\ expired' = (Fault = "early")   \* Only ordinary sleeps wake now.
         /\ UNCHANGED <<other,remaining>>                               \* Other tasks have the full drain interval.
Stop == /\ phase = "drain" /\ phase' = "done"                         \* Complete immediately if idle, otherwise wait for the deadline.
        /\ expired' = (other > 0) /\ remaining' = IF Fault = "hide" THEN 0 ELSE other \* Count only outstanding work.
        /\ UNCHANGED <<awake,other>>                                   \* The awakened sleeper has finished.
Next == Scope \/ Drain \/ Stop                                         \* These closings serve distinct purposes.
\* A sleep completes at root close, but pending tasks keep the real timer and count.
INV_Sleep == /\ awake = (phase \in {"drain","done"})                 \* No early wake or missed root event.
             /\ expired = (phase = "done" /\ other > 0)               \* A wake is not a deadline.
             /\ (phase = "done" => remaining = other)                  \* Do not hide pending work.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
