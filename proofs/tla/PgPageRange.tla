--------------------------- MODULE PgPageRange ---------------------------
\* A PostgreSQL client requests a page of one table or a join.
\* An oversized offset must not restart the page or reach another parser.
\* Only an omitted or null bound may leave that side of the page open.
\* Rust: crates/database/pg-compat/src/bridge/mod.rs
\* `page_number`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, joined, skip, bound, result                          \* Track one request and the observable outcome.
vars == <<phase, joined, skip, bound, result>>                           \* Keep every input fixed while deciding.
tooBig == bound \in {"high", "huge"}                                \* One past bigint and one past a machine word both overflow.
expected == IF tooBig THEN "22003" ELSE IF bound = "cast" THEN "42601" ELSE "ok"  \* Keep explicit cast failures distinct.
miss == (Fault = "join" /\ joined) \/ (Fault = "offset" /\ skip)     \* Neither query shape nor clause can bypass the check.
        \/ (Fault = "word" /\ bound = "huge")                      \* The text may exceed machine size.
code == IF tooBig /\ miss THEN "ok"                                \* A lost error falsely admits the query.
        ELSE IF Fault = "syntax" /\ tooBig THEN "42601"             \* A numeric range error is not a parse error.
        ELSE IF Fault = "max" /\ bound = "max" THEN "22003"          \* The largest signed value still fits.
        ELSE IF Fault = "cast" /\ bound = "cast" THEN "22003"       \* Existing cast checks must not change.
        ELSE expected                                                \* The original clause determines the result.
run == code = "ok" \/ (Fault = "late" /\ tooBig)                    \* Dispatch only after checking the bound.
size == IF ~run THEN "none" ELSE IF Fault = "zero" /\ bound = "zero" THEN "null" ELSE bound  \* A zero count cannot become unbounded.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ joined \in BOOLEAN                                        \* Test a plain query and a join.
        /\ skip \in BOOLEAN                                          \* Test OFFSET as well as LIMIT.
        /\ bound \in {"null", "zero", "one", "max", "high", "huge", "cast"}  \* Sample both sides of the signed boundary.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<joined, skip, bound>>                                \* The same request supplies the answer.
        /\ result' = <<code, run, size>>                                     \* Observe diagnostics, dispatch and the forwarded operand.
\* Both query shapes must stop on numeric overflow and preserve every valid bound.
INV_Range == phase = "done" =>                         \* Only a finished request has a result.
    result = <<expected, expected = "ok", IF expected = "ok" THEN bound ELSE "none">>  \* A rejected request cannot start a query.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
