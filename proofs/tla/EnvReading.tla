---------------------------- MODULE EnvReading ------------------------------
\* Rust: crates/foundation/workers/src/clock.rs, EnvClock::new and now_micros.
\* The environment can disappear and resume below, at, or above a retained tick.
EXTENDS Naturals, Sequences                                    \* Track observations in order.
CONSTANT Fault                                                  \* Select a broken adapter.
VARIABLES phase, samples, last, high, fired                      \* Implementation and independent oracle.
vars == <<phase, samples, last, high, fired>>                     \* Complete state.
Init == /\ phase = "read" /\ high = 3                           \* The constructor observed tick three.
        /\ last = IF Fault = "initial" THEN 0 ELSE high         \* Retain the initial sample.
        /\ samples \in {<<0,5,0,2,5,8>>, <<5,0,8>>, <<4,6,0>>}  \* Zero here represents no reading.
        /\ fired = FALSE                                        \* Timer is due at six.
Next == /\ phase = "read"                                      \* Read the next environment sample.
        /\ LET tick == Head(samples) IN                          \* Sample the environment once.
             /\ high' = IF tick > high THEN tick ELSE high       \* Mathematical maximum of the history.
             /\ last' = CASE tick = 0 -> IF Fault = "zero" THEN 0 ELSE last \* Loss retains the last tick.
                          [] Fault = "rewind" -> tick            \* Trust a backward sample.
                          [] Fault = "freeze" -> last            \* Never recover.
                          [] tick > last -> tick                  \* Accept forward progress.
                          [] OTHER -> last                       \* Ignore stale samples.
        /\ fired' = (last' >= (IF Fault = "early" THEN 5 ELSE 6)) \* Poll the timer.
        /\ samples' = Tail(samples)                              \* Consume exactly one observation.
        /\ phase' = IF samples' = <<>> THEN "done" ELSE "read"   \* End at the last tick.
\* The clock exposes the highest observed tick and the timer cannot fire early or regress.
INV_High == last = high /\ fired = (high >= 6)                   \* Check every intermediate state.
Spec == Init /\ [][Next]_vars                                    \* Permit inactivity between reads.
=============================================================================
