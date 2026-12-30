--------------------------- MODULE PeriodicYield ------------------------------
\* Rust: crates/foundation/workers/src/worker/timers.rs, every and sleep.
\* Count callbacks that begin in one poll. A second callback deliberately
\* suspends so that a missing yield has a finite counterexample.
EXTENDS Naturals                                           \* Clock arithmetic.
CONSTANT Fault                                             \* Select one omission.
VARIABLES period, phase, runs, turn                          \* Nanoseconds, control and first-poll result.
vars == <<period, phase, runs, turn>>                       \* All state changes are explicit.
Init == /\ period \in {0, 1, 999, 1000, 5000000}           \* Both sides of one clock tick.
        /\ phase = "sleep" /\ runs = 0 /\ turn = "none"   \* Start on the worker.
Due == period \div 1000 = 0                                \* Whole microseconds on the clock.
Wait == /\ phase = "sleep" /\ UNCHANGED period             \* Try the initial sleep.
        /\ IF Due THEN /\ runs' = 1 /\ phase' = "job"      \* First job can complete immediately.
                       /\ turn' = "none"                   \* No intervening poll yet.
                  ELSE /\ runs' = 0 /\ phase' = "done"     \* Ordinary timers wait.
                       /\ turn' = IF Fault = "extra" THEN "yield" ELSE "timer" \* No added delay.
Yield == CASE Fault = "skip" -> FALSE                      \* Old busy loop.
           [] Fault = "literal" -> period = 0              \* Miss sub-microsecond periods.
           [] OTHER -> Due                                 \* Use the worker clock's resolution.
Finish == /\ phase = "job" /\ UNCHANGED period            \* The first callback returned.
          /\ phase' = "done" /\ runs' = IF Yield THEN runs ELSE runs + 1 \* Count entries before returning.
          /\ turn' = IF Yield THEN "yield" ELSE "second"  \* A second job suspends the faulty loop.
Next == Wait \/ Finish                                      \* The first poll has a bounded trace.
\* A sub-tick period yields after one job, not two; normal periods wait for the timer.
INV_Turn == phase = "done" => IF period < 1000 THEN runs = 1 /\ turn = "yield" ELSE runs = 0 /\ turn = "timer" \* Check both paths.
Spec == Init /\ [][Next]_vars                               \* No more work after the poll.
=============================================================================
