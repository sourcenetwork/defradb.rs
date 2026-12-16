---------------- MODULE PgAverage ----------------
\* A query reads finite inputs; a representable mean must not fail on its sum.
\* Integer inputs use a wider exact sum; floating inputs use a bounded mean.
\* Rust: crates/database/pg-compat/src/handler/having/average.rs Average::add, Average::value.
EXTENDS Integers, Sequences
\* Each negative control reinstates one unsafe intermediate-range check.
CONSTANT Bug
\* A case is chosen at start, then its rows are consumed in order.
VARIABLES input, floating, next, total, failed
\* Every modeled state component participates in stuttering.
vars == <<input, floating, next, total, failed>>
\* Seven and minus eight stand for signed integer bounds; twelve for a float bound.
Init == /\ \E case \in {<<<<7, 7>>, FALSE>>, <<<<-8, -8>>, FALSE>>,
                        <<<<7, 7, -8, -8>>, FALSE>>,
                        <<<<12, 12>>, TRUE>>, <<<<12, -12>>, TRUE>>} :
                 input = case[1] /\ floating = case[2]
        /\ next = 1 /\ total = 0 /\ failed = FALSE
\* Logical exact total represents the rational weighted mean, not a raw float sum.
Read == /\ next <= Len(input)
        /\ total' = total + input[next]
        /\ failed' = (failed \/ (Bug = "integer" /\ ~floating /\
                                   (total' > 7 \/ total' < -8))
                            \/ (Bug = "float" /\ floating /\
                                   (total' > 12 \/ total' < -12))
                            \/ (Bug = "difference" /\ floating /\ next > 1 /\
                                   (input[next] - input[1] > 12 \/ input[next] - input[1] < -12)))
        /\ next' = next + 1
        /\ UNCHANGED <<input, floating>>
\* There is one actor: the query consuming its next input.
Next == Read
\* No representable mean is refused because of a narrow sum or difference.
RepresentableMean == ~failed
\* Exact integer cancellation preserves the mixed-endpoint numerator.
Cancellation == next > Len(input) /\ input = <<7, 7, -8, -8>> => total = -2
\* Every finite input is eventually consumed.
Spec == Init /\ [][Next]_vars /\ WF_vars(Read)
==========================================================
