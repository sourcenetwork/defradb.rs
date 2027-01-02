--------------------------- MODULE PgCreateTableSource ---------------------------
\* A PostgreSQL client asks to make a table from a query.
\* The bridge cannot populate it, so it must not create an empty replacement.
\* An ordinary typed definition without a query still creates an empty table.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs
\* `translate_create_table`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, source, typed, result                          \* Track one request and the observable outcome.
vars == <<phase, source, typed, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ source \in BOOLEAN /\ typed \in BOOLEAN                 \* The SQL may carry a query, explicit types, both or neither.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<source, typed>>                                \* The same request supplies the answer.
        /\ result' = CASE source /\ typed /\ Fault = "discard" -> "created"    \* Losing the source would create a misleading empty table.
                           [] source /\ ~typed /\ Fault = "columns" -> "missing"    \* Checking columns first masks the real problem.
                           [] source -> "unsupported"                     \* Do not render a schema or run the source.
                           [] typed /\ Fault # "plain" -> "created"          \* Plain columns describe an empty table.
                           [] OTHER -> "missing"                            \* An empty definition cannot create one.
\* Only plain tables with columns may reach schema creation; both query forms have the same error.
INV_Source == phase = "done" =>                         \* Only a finished request has a result.
    result = IF source THEN "unsupported" ELSE IF typed THEN "created" ELSE "missing"  \* Compare the observable response to the request.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
