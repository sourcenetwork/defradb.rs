----------------------------- MODULE SleepTicks -----------------------------
\* A worker arms a sleep and checks its clock. It must never fire before the
\* first covering tick, except at the end of the clock, or wait past that tick.
\* Rust: crates/foundation/workers/src/worker/timers.rs sleep, Sleep::poll
\* Rust: crates/foundation/workers/src/worker/mod.rs deadline_ticks
\* Rust: crates/foundation/workers/src/pool/deadline.rs delay_on
EXTENDS Naturals                                               \* Count nanoseconds and whole ticks.
CONSTANT Fault                                                 \* Select a rounding or overflow error.
VARIABLES phase, start, ns, now, due                            \* One sleep and its clock.
vars == <<phase,start,ns,now,due>>                             \* Entire state.
Limit == 5                                                     \* A small clock includes the saturation boundary.
Init == /\ phase = "arm" /\ start \in {1,4,5}                   \* Ordinary, near-limit and last-tick starts.
        /\ ns \in {0,1,999,1000,1500,2000,9000}                 \* Exact, fractional and oversized intervals.
        /\ now = start /\ due = 0                              \* No deadline yet.
Arm == /\ phase = "arm" /\ phase' = "poll"                     \* Convert to a clock deadline.
       /\ LET ticks == (ns + (CASE Fault = "floor" -> 0 [] Fault = "extra" -> 1000 [] OTHER -> 999)) \div 1000 IN \* Round once.
          LET endTick == start + ticks IN                       \* Add the requested number of ticks.
          due' = IF endTick <= Limit THEN endTick ELSE IF Fault = "wrap" THEN endTick % (Limit + 1) ELSE Limit \* Saturate instead of wrapping.
       /\ UNCHANGED <<start,ns,now>>                            \* Arming takes no ticks.
Poll == /\ phase = "poll"                                      \* Observe readiness at each tick.
        /\ IF now >= due THEN /\ phase' = "done" /\ now' = now ELSE /\ phase' = "poll" /\ now' = now+1 \* Advance only while pending.
        /\ UNCHANGED <<start,ns,due>>                           \* Keep the original deadline.
Next == Arm \/ Poll                                            \* Stop at the first ready poll.
\* A worker must never report readiness before a covering tick or skip the first one.
INV_Ticks == phase = "done" =>                                \* Check elapsed time without using ceiling division.
    /\ now <= Limit /\ (now = Limit \/ (now-start)*1000 >= ns)  \* Cover the wait up to the last reading.
    /\ (now = start \/ (now-start-1)*1000 < ns)                 \* No earlier tick could have completed it.
Spec == Init /\ [][Next]_vars                                  \* Allow paused clocks.
=============================================================================
