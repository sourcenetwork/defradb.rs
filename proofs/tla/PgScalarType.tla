--------------------------- MODULE PgScalarType ---------------------------
\* A SQL client reads the same aggregate before and after changing its rows.
\* The engine can render a whole float as an integer or return an empty result.
\* Neither the column type nor the way a client decodes it may change with that spelling.
\* Rust: crates/database/pg-compat/src/handler/query_aggregate.rs
\* `handle_aggregate`, `scalar_result_type`, `encode_aggregate_response`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, op, actual, snapshot, shape, result                          \* Track one request and the observable outcome.
vars == <<phase, op, actual, snapshot, shape, result>>                           \* Keep every input fixed while deciding.
declared == IF snapshot /\ Fault = "live" THEN ~actual ELSE actual    \* Bind against the transaction's own input when present.
expected == IF op = "count" THEN 20 ELSE IF op = "average" \/ actual \/ shape = "fraction" THEN 701 ELSE 20  \* Fix the two function types first.
advertised == CASE op = "count" -> IF Fault = "count" /\ declared THEN 701 ELSE 20  \* Do not copy the counted column's type.
                [] op = "average" -> IF Fault = "average" /\ shape = "zero" THEN 20 ELSE 701  \* An empty average stays double precision.
                [] shape = "null" /\ Fault = "null" -> 25         \* An empty extremum cannot lose its numeric type.
                [] shape = "zero" /\ Fault = "empty" -> 20        \* Empty sums still belong to their source type.
                [] shape = "whole" /\ Fault = "whole" -> 20       \* Whole floats need not carry a decimal point.
                [] OTHER -> IF declared \/ shape = "fraction" \/ Fault = "integer" THEN 701 ELSE 20  \* Integer totals keep their own representation.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ op \in {"count", "average", "sum", "extreme"}        \* Cover both fixed and source-dependent output types.
        /\ actual \in BOOLEAN                                     \* The column is either floating point or integer.
        /\ snapshot \in BOOLEAN                                   \* A transaction can see a different schema from the live one.
        /\ shape \in {"zero", "whole", "fraction", "null"}       \* Input rows determine the spelling, not the declaration.
        /\ (op = "extreme" \/ shape # "null")                      \* Only empty extrema can be null.
        /\ (op # "count" \/ shape # "fraction")                    \* A count cannot contain a fractional row.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<op, actual, snapshot, shape>>                                \* The same request supplies the answer.
        /\ result' = <<advertised, IF Fault = "encode" /\ shape = "whole" THEN 20 ELSE advertised>>  \* Encode with the same descriptor used for the header.
\* Neither the header nor the encoder may turn a whole or empty float result into a bigint.
INV_Type == phase = "done" =>                         \* Only a finished request has a result.
    result = <<expected, expected>>                                    \* Both the declared type and value encoder must agree.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
