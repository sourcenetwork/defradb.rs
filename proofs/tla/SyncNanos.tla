------------------------------- MODULE SyncNanos -------------------------------
\* Rust: defra-core/src/duration.rs and ffi/src/api/mod.rs. Model two components
\* in tenths of a nanosecond with a scaled signed range of -8 through 7.
EXTENDS Naturals                                        \* Work on magnitudes until the final sign check.
CONSTANT Fault                                          \* One incorrect arithmetic choice.
VARIABLES a, b, negative, total, accepted, phase           \* Input, accumulated nanoseconds, result.
vars == <<a, b, negative, total, accepted, phase>>         \* All state variables.
Init == /\ a \in {0, 6, 10, 70, 80, 90} /\ b \in {0, 6, 10, 20} \* Include split endpoints and two remainders.
        /\ negative \in BOOLEAN /\ total = 0 /\ accepted = FALSE \* No component yet.
        /\ phase = "sum"                                \* Parse each unit separately.
Exact == (a \div 10) + (b \div 10)                       \* Discard sub-nanosecond remainders locally.
Limit == IF negative THEN 8 ELSE 7                       \* The minimum has one more unit of magnitude.
Sum == /\ phase = "sum"                                 \* Accumulate whole nanoseconds.
       /\ total' = IF Fault = "carry" THEN (a + b) \div 10 ELSE Exact \* Never round the total.
       /\ phase' = "bound" /\ UNCHANGED accepted         \* Apply sign once.
Check == /\ phase = "bound"                             \* Check all components, not just the first.
         /\ accepted' = CASE Fault = "max" -> total <= 8 \* Allow positive overflow.
                          [] Fault = "min" -> total <= 7 \* Refuse the true signed minimum.
                          [] Fault = "first" -> (a \div 10) <= Limit \* Ignore sum overflow.
                          [] OTHER -> total <= Limit     \* Correct asymmetric bound.
         /\ phase' = "done" /\ UNCHANGED total           \* No rounding or saturation here.
Next == (Sum \/ Check) /\ UNCHANGED <<a, b, negative>>    \* Input remains fixed.
INV_Nanos == phase = "done" => total = Exact /\ accepted = (Exact <= Limit) \* Exact and in range.
Spec == Init /\ [][Next]_vars                            \* Stuttering cannot accumulate more fractions.
=============================================================================
