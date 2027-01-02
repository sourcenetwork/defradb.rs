-------------------------- MODULE DownsampleCount --------------------------
\* A larger window combines two earlier counts. Crossing either signed limit
\* must stop the calculation, never produce a count for a later average.
\* Models DB::aggregate_samples_into_windows in crates/database/db/src/downsample/aggregate.rs.
\* Use signed arithmetic to check the lower limit as well as the upper one.
EXTENDS Integers
\* The red runs omit one side of the check or refuse the last legal value.
CONSTANT Bug
\* Use a small signed field so we can try every pair of stored counts.
Counts == -4..3
\* Hold the inputs and the result after the calculation.
VARIABLES a, b, result
\* Two markers outside the field distinguish not yet run from refused.
Start == 4
\* This second marker records that the check failed.
Refused == 5
\* Pick the two input counts before doing any work.
Init == a \in Counts /\ b \in Counts /\ result = Start
\* Both limits are inclusive. Errors never produce a numeric answer.
Next ==
    \* Neither input is changed by the addition.
    /\ UNCHANGED <<a, b>>
    \* Unless broken, only store a count that fits on both sides.
    /\ result' = IF (a+b >= -4 \/ Bug = "low") /\
                    \* Also test the upper edge, admitting 3 but never 4.
                    (a+b <= (IF Bug = "edge" THEN 2 ELSE 3) \/ Bug = "high")
                 \* A count stored without a check would wrap in this field.
                 THEN ((a+b+12) % 8) - 4 ELSE Refused
\* The only legal numeric answer is the exact count. Non-fitting counts fail.
INV_Count == result = Start \/ result = (IF a+b \in Counts THEN a+b ELSE Refused)
=============================================================================
