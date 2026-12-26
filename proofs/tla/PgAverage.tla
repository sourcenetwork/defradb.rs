---------------- MODULE PgAverage ----------------
\* A query averages finite numbers. A mean that fits the type must never be
\* refused because a sum on the way to it does not fit, and it must be the
\* exact mean of what was read.
\* Integers add up in a wider exact type. Floats are divided by the largest
\* magnitude seen so far before they are added, a correction collects what each
\* addition rounds away, and the final division puts the magnitude back.
\* Rust: crates/database/pg-compat/src/handler/having/average.rs Average::add, ScaledSum::add, Average::value.
\* We use whole numbers. Twelve is the float limit and also the unit: a scaled
\* one is written as twelve. The running total can hold only even numbers, which
\* stands in for a float's limited digits. Rounding in the scaling itself is not modeled.
EXTENDS Integers, Sequences
\* Each negative control removes one step or reinstates one narrow intermediate.
CONSTANT Bug
\* The rows and their kind, the next row, the scaled accumulator, and whether a step overflowed.
VARIABLES input, floating, next, scale, total, correction, failed
\* Every modeled state component participates in stuttering.
vars == <<input, floating, next, scale, total, correction, failed>>
\* Seven and minus eight stand for the integer type's limits, twelve for the float limit.
Cases == {<<<<7, 7>>, FALSE>>, <<<<-8, -8>>, FALSE>>, <<<<7, 7, -8, -8>>, FALSE>>,
          <<<<12, 12>>, TRUE>>, <<<<12, -12>>, TRUE>>, <<<<3, 12, 3>>, TRUE>>,
          <<<<3, 6, 12>>, TRUE>>, <<<<6, 3, -12>>, TRUE>>, <<<<0, 0>>, TRUE>>}
\* One written as a scaled number.
Unit == 12
\* Start with no rows read and an empty accumulator.
Init == /\ \E case \in Cases : input = case[1] /\ floating = case[2]
        /\ next = 1 /\ scale = 0 /\ total = 0 /\ correction = 0 /\ failed = FALSE
\* The distance from zero.
Abs(x) == IF x < 0 THEN -x ELSE x
\* The larger of two magnitudes.
Larger(x, y) == IF x > y THEN x ELSE y
\* The nearest even number below stands for the nearest float.
Round(x) == x - (x % 2)
\* Integers are added exactly. The planted bug keeps the sum in the input's own type.
ReadInteger == /\ ~floating /\ next <= Len(input)
               /\ total' = total + input[next]
               /\ failed' = (failed \/ (Bug = "integer" /\ (total' > 7 \/ total' < -8)))
               /\ next' = next + 1
               /\ UNCHANGED <<input, floating, scale, correction>>
\* Move the old total to the new scale. The planted bug leaves it where it was.
Rescaled(x, to) == IF Bug = "rescale" \/ to = 0 THEN x ELSE (x * scale) \div to
\* Floats are scaled, added and corrected.
ReadFloat ==
    /\ floating /\ next <= Len(input)
    \* The planted bug never scales, so it adds the raw numbers.
    /\ LET to == IF Bug = "float" THEN Unit ELSE Larger(scale, Abs(input[next]))
           scaled == IF to = 0 THEN 0 ELSE (Unit * input[next]) \div to
           before == IF Bug = "float" THEN total ELSE Rescaled(total, to)
           sum == before + scaled
       IN /\ scale' = to
          /\ total' = Round(sum)
          \* The part Round dropped. The planted bug forgets it.
          /\ correction' = Rescaled(correction, to)
                           + (IF Bug = "correction" THEN 0 ELSE sum - Round(sum))
          \* A raw sum, or a difference of two raw numbers, can pass the float limit.
          /\ failed' = (failed \/ (Bug = "float" /\ Abs(sum) > 12)
                               \/ (Bug = "difference" /\ next > 1
                                   /\ Abs(input[next] - input[next - 1]) > 12))
    /\ next' = next + 1
    /\ UNCHANGED <<input, floating>>
\* There is one actor: the query consuming its next input.
Next == ReadInteger \/ ReadFloat
\* The exact sum of the first n rows.
RECURSIVE Sum(_)
Sum(n) == IF n = 0 THEN 0 ELSE Sum(n - 1) + input[n]
\* The answer as a fraction: Average::value divides by the count, then restores the scale.
Numerator == IF floating THEN (total + correction) * scale ELSE total
\* The planted bug forgets to divide by the number of rows.
Denominator == (IF floating THEN Unit ELSE 1) * (IF Bug = "divide" THEN 1 ELSE Len(input))
\* No mean is refused because of a narrow sum or difference.
RepresentableMean == ~failed
\* The answer is the exact sum divided by the count, once all rows are read.
ExactMean == next > Len(input) => Numerator * Len(input) = Sum(Len(input)) * Denominator
\* A scaled total never leaves the range that n scaled numbers span, so the mean
\* stays within the largest magnitude and clamping it changes nothing.
ScaledRange == floating => Abs(total + correction) <= Unit * (next - 1)
\* Every finite input is eventually consumed.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
==========================================================
