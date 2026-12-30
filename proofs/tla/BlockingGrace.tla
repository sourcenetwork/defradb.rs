--------------------------- MODULE BlockingGrace ---------------------------
\* A native runtime owner drains work and then stops. A blocking callback
\* can still be running. The owner must never skip the remaining grace,
\* start a queued callback after stop, wait past the deadline, grant a new
\* window to each runtime, or change the drain report.
\* Rust: crates/foundation/edge/src/platform/native.rs Rt::blocking, BlockingJob::run, own
EXTENDS Naturals                                                         \* Measure stop time in short clock ticks.
CONSTANT Fault                                                           \* Each control breaks one shutdown guarantee.
VARIABLES phase, release, spent, wait, returned, remaining, ran            \* Retain the drain report separately from live work.
vars == <<phase,release,spent,wait,returned,remaining,ran>>                \* Observe completion and the elapsed stop budget.
Grace == 3                                                               \* The caller grants one stop window.
Init == /\ phase = "drain" /\ release \in 0..4 /\ spent \in 0..Grace      \* The callback can finish before, during or after teardown.
        /\ wait = 0 /\ returned = FALSE /\ remaining = 1 /\ ran = FALSE   \* One callback is running at the drain deadline.
Stop == /\ phase = "drain" /\ phase' = "wait"                            \* Close the start gate before stopping the engine.
        /\ ran' = (Fault = "late")                                       \* Queued callbacks cannot begin once stopped.
        /\ UNCHANGED <<release,spent,wait,returned,remaining>>             \* Runtime teardown consumes part of the grace.
Left == IF Fault = "reset" THEN Grace ELSE Grace - spent                  \* Do not grant another full interval.
Need == IF release > spent THEN release - spent ELSE 0                    \* A finished job needs no more time.
Wait == IF Fault = "skip" THEN 0 ELSE IF Fault = "hang" THEN Need        \* Compare the two possible incorrect waits.
        ELSE IF Need < Left THEN Need ELSE Left                           \* Normally stop at completion or expiry.
Answer == /\ phase = "wait" /\ phase' = "done"                           \* Report the snapshot taken before the stop phase.
          /\ wait' = Wait /\ returned' = (release <= spent + Wait)         \* Did the callback actually finish before the answer?
          /\ remaining' = IF Fault = "rewrite" THEN 0 ELSE remaining       \* Later completion must not change the drain result.
          /\ UNCHANGED <<release,spent,ran>>                              \* Stopping does not force synchronous code to return.
Next == Stop \/ Answer                                                     \* First stop the runtime, then wait out any remaining work.
\* A running callback finishes before shutdown answers unless the single stop budget expires first.
INV_Grace == phase = "done" =>                                            \* Check early and late completions together.
  /\ spent + wait <= Grace /\ (returned \/ spent + wait = Grace)           \* No premature return and no second stop interval.
  /\ remaining = 1 /\ ~ran                                                \* Preserve the report and prevent late starts.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
