---------------- MODULE PgAverage ----------------
\* A query averages finite numbers. A mean that fits the type must never be
\* refused because a sum on the way to it does not fit, and it must be the
\* exact mean of what was read.
\* Integers add up in a wider exact type. Floats at least one in
\* magnitude are scaled by a fixed power of two. Smaller terms stay separate.
\* Each bucket keeps its own rounding correction. The mean restores the scale.
\* Rust: crates/database/pg-compat/src/handler/having/average.rs Average::add, ScaledSum::add, Average::value.
\* We use whole numbers. Twelve is the float limit. Four stands for one, and two for the
\* fixed scale. Each running total can hold only even numbers, which
\* stands in for a float's limited digits. Rounding in the scaling itself is not modeled.
EXTENDS Integers, Sequences
\* Each negative control removes one step or reinstates one narrow intermediate.
CONSTANT Bug
\* The rows and their kind, the next row, the scaled accumulator, and whether a step overflowed.
VARIABLES input, floating, next, small, residual, total, correction, failed
\* Every modeled state component participates in stuttering.
vars == <<input, floating, next, small, residual, total, correction, failed>>
\* Seven and minus eight stand for the integer type's limits, twelve for the float limit.
Cases == {<<<<7, 7>>, FALSE>>, <<<<-8, -8>>, FALSE>>, <<<<7, 7, -8, -8>>, FALSE>>,
          <<<<12, 12>>, TRUE>>, <<<<-12, -12>>, TRUE>>, <<<<12, -12>>, TRUE>>, <<<<3, 12, 3>>, TRUE>>,
          <<<<3, 6, 12>>, TRUE>>, <<<<6, 3, -12>>, TRUE>>, <<<<0, 0>>, TRUE>>, <<<<12, 1, -12>>, TRUE>>, <<<<12, 2, -12>>, TRUE>>}
\* The fixed divisor is exact for all the large terms in these cases.
Scale == 2
\* Start with no rows read and an empty accumulator.
Init == /\ \E case \in Cases : input = case[1] /\ floating = case[2]
        /\ next = 1 /\ small = 0 /\ residual = 0 /\ total = 0 /\ correction = 0 /\ failed = FALSE
\* The distance from zero.
Abs(x) == IF x < 0 THEN -x ELSE x
\* The nearest even number below stands for the nearest float.
Round(x) == x - (x % 2)
\* Integers are added exactly. The planted bug keeps the sum in the input's own type.
ReadInteger == /\ ~floating /\ next <= Len(input)
               /\ total' = total + input[next]
               /\ failed' = (failed \/ (Bug = "integer" /\ (total' > 7 \/ total' < -8)))
               /\ next' = next + 1
               /\ UNCHANGED <<input, floating, small, residual, correction>>
\* A term below one is kept in its original units.
Small(x) == Abs(x) < 4
\* The part a rounded addition lost. A broken accumulator forgets this part.
Lost(x) == IF Bug = "correction" THEN 0 ELSE x - Round(x)
\* Each term goes into one bucket and only that bucket changes.
ReadFloat ==
    /\ floating /\ next <= Len(input)
    /\ LET x == input[next]
           \* The broken split sends sub-unit terms to the large bucket too.
           tiny == Small(x) /\ Bug # "split"
           \* The broken scaling adds large terms in the input's own range.
           scaled == IF Bug = "float" THEN x ELSE x \div Scale
           sum == total + scaled
           rest == small + x
       IN /\ IF tiny
             THEN /\ small' = Round(rest) /\ residual' = residual + Lost(rest)
                  /\ UNCHANGED <<total, correction>>
             ELSE /\ total' = Round(sum) /\ correction' = correction + Lost(sum)
                  /\ UNCHANGED <<small, residual>>
          \* A raw sum or raw difference can exceed the float limit.
          /\ failed' = (failed \/ (Bug = "float" /\ ~tiny /\ Abs(sum) > 12)
                               \/ (Bug = "difference" /\ next > 1
                                   /\ Abs(input[next] - input[next - 1]) > 12))
    /\ next' = next + 1
    /\ UNCHANGED <<input, floating>>
\* There is one actor: the query consuming its next input.
Next == ReadInteger \/ ReadFloat
\* The exact sum of the first n rows.
RECURSIVE Sum(_)
Sum(n) == IF n = 0 THEN 0 ELSE Sum(n - 1) + input[n]
\* Keep the quotient as a rational pair. When restoring the scale would
\* overflow, clamp the divided bucket to [-12 / Scale, 12 / Scale].
\* Multiplication by the common denominator keeps the comparison exact.
Large == total + correction
Bound == (12 \div Scale) * Len(input)
Limited == IF Large > Bound THEN Bound ELSE IF Large < -Bound THEN -Bound ELSE Large
Restored == IF Abs(Large) <= 12 \div Scale THEN Large * Scale ELSE Limited * Scale
Numerator == IF floating THEN Restored + small + residual ELSE total
\* The planted bug forgets to divide by the number of rows.
Denominator == IF Bug = "divide" THEN 1 ELSE Len(input)
\* No mean is refused because of a narrow sum or difference.
RepresentableMean == ~failed
\* The answer is the exact sum divided by the count, once all rows are read.
ExactMean == next > Len(input) => Numerator * Len(input) = Sum(Len(input)) * Denominator
\* A large input contributes at most six, a small input at most three.
ScaledRange == floating => /\ Abs(total + correction) <= 6 * (next - 1)
                           /\ Abs(small + residual) <= 3 * (next - 1)
\* Every finite input is eventually consumed.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
==========================================================
