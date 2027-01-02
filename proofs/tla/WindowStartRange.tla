---- MODULE WindowStartRange ----
\* The write gate and a later backfill read the same signed clock. The first
\* mark of an interval can be missing even when the sample is on the clock.
\* Neither caller may move a sample to a different interval to make it fit.
\* Rust: crates/database/db/src/downsample/parse.rs
\* `bucket_start_nanos`
\* Rust: crates/database/db/src/downsample/validate.rs
\* `validate_downsample_write`
\* Rust: crates/database/db/src/downsample/aggregate.rs
\* `aggregate_samples_into_windows`
EXTENDS Integers \* Use a signed clock so samples can precede zero.
Clock == -4..3 \* Keep endpoints, negative fractions, exact multiples and zero on a small clock.
CONSTANT Fault \* Each negative configuration breaks one decision on the path to the caller.
VARIABLES caller, stamp, width, answer, phase \* Keep the caller, sample, interval, decision and the step reached by the request.
vars == <<caller, stamp, width, answer, phase>> \* All five values describe one complete check.
Init == /\ caller \in {"write", "backfill"} \* Start at either entry point, before producing any result.
        /\ stamp \in Clock \* Exercise every signed timestamp, including the earliest one.
        /\ width \in 1..3 \* The interval parser supplies a positive duration.
        /\ answer = <<>> /\ phase = "check" \* No start has been delivered. A successful decision holds one reading.
Floor == (stamp \div width) * width \* A floor quotient puts a negative fraction in the preceding interval.
Truncated == IF stamp < 0 THEN -(((-stamp) \div width) * width) ELSE Floor \* Dropping the negative fraction rounds toward zero instead.
Check == /\ phase = "check" \* Deliver the checked value or an explicit refusal to the requesting caller.
         /\ answer' = CASE Fault = "Truncate" -> <<Truncated>> \* Faults model rounding, rejecting a valid endpoint, or trusting wraparound.
                        [] Fault = "Endpoint" /\ Floor = -4 -> <<>> \* The earliest exact boundary is legal too.
                        [] Floor \notin Clock /\ Fault = caller -> <<Floor + 8>> \* A missing check at either caller would let a wrapped time escape.
                        [] OTHER -> IF Floor \in Clock THEN <<Floor>> ELSE <<>> \* A checked multiplication returns no boundary outside the range.
         /\ phase' = "done" \* Only a completed check can be observed by the caller.
         /\ UNCHANGED <<caller, stamp, width>> \* Rounding cannot change the original input or switch callers.
Next == Check \* A request has just one decision and then stops.
Covers(s) == s % width = 0 /\ s <= stamp /\ stamp < s + width \* A valid answer must be an aligned in-range mark whose interval contains the stamp.
\* A source write or backfill must never wrap a timestamp into a different window.
INV_Start == phase = "done" => \* The caller sees the unique containing window, or refusal only if no mark works.
    IF answer = <<>> THEN ~ (\E s \in Clock : Covers(s)) \* Search the clock independently of the division used by the implementation.
    ELSE answer[1] \in Clock /\ Covers(answer[1]) \* A wrapped, truncated, or out-of-range mark cannot stand for a valid one.
Spec == Init /\ [][Next]_vars \* The completed request can remain at rest forever.
====
