--------------------------- MODULE HavingNull ---------------------------
\* A SQL reader filters groups with numeric HAVING comparisons, AND and OR.
\* A null result is unknown, not zero. Only true predicates keep the group.
\* A missing or malformed aggregate result must fail the query, not turn into a number.
\* Rust: crates/database/pg-compat/src/handler/query_aggregate.rs
\* `encode_grouped_response`, `evaluate_having`, `evaluate_single_having`
CONSTANT Fault                                                       \* Each red case changes one rule at the response boundary.
VARIABLES phase, input, op, truth, row                              \* Record the backend cell, filter, comparison and returned cell.
vars == <<phase, input, op, truth, row>>                            \* Keep the entire grouped response in one state.
Init == /\ phase = "read" /\ truth = "pending" /\ row = "pending"  \* No comparison has been performed yet.
        /\ input \in {"null", "zero", "two", "absent", "text"}      \* Distinguish a real null from a missing or invalid result.
        /\ op \in {"alone", "andTrue", "orTrue", "andFalse", "orFalse"} \* Exercise both choices of a companion predicate.
Read == /\ phase = "read" /\ phase' = "filter"                      \* Evaluate whether the minimum is below one.
        /\ truth' = CASE input = "absent" /\ Fault = "absent" -> "unknown" \* A missing response member is a backend error.
                      [] input = "text" /\ Fault = "text" -> "yes"   \* A malformed value cannot substitute for zero.
                      [] input \in {"absent", "text"} -> "error"      \* An invalid result fails the entire query.
                      [] input = "null" /\ Fault # "zero" -> "unknown" \* SQL null satisfies no numeric comparison.
                      [] input = "two" -> "no"                       \* Two is not less than one.
                      [] OTHER -> "yes"                              \* Zero is below the threshold.
        /\ UNCHANGED <<input, op, row>>                              \* The filter still needs the original cell.
Filter == /\ phase = "filter" /\ phase' = "done"                    \* Deliver the selected group or a query error.
          /\ row' = CASE truth = "error" -> "error"                  \* Do not hide malformed input behind a true branch.
                       [] op = "andFalse" -> "skip"                 \* No group can satisfy a false conjunct.
                       [] truth = "unknown" /\ op = "andTrue" /\ Fault = "and" -> input \* A true sibling cannot make an unknown conjunction true.
                       [] op = "orTrue" /\ truth = "unknown" /\ Fault = "or" -> "skip" \* A true alternative is sufficient.
                       [] op = "orTrue" /\ input = "null" /\ Fault = "cell" -> "zero" \* A qualifying group must keep the null field.
                       [] op = "orTrue" \/ truth = "yes" -> input     \* Return the original cell in every qualifying group.
                       [] OTHER -> "skip"                            \* Neither false nor unknown selects a row.
          /\ UNCHANGED <<input, op, truth>>                          \* Delivery does not edit the stored value.
Next == Read \/ Filter                                                \* Interpret the response before selecting a row.
\* The result must match SQL truth selection and never report a fabricated number.
INV_Truth == phase = "done" => row = CASE input \in {"absent", "text"} -> "error" \* Report missing and malformed responses.
                                       [] op = "orTrue" -> input      \* A true alternative keeps the original value.
                                       [] input = "zero" /\ op # "andFalse" -> "zero" \* Only zero satisfies the numeric comparison.
                                       [] OTHER -> "skip"             \* All other valid groups are filtered out.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
