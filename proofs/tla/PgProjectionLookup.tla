--------------------------- MODULE PgProjectionLookup ---------------------------
\* A client asks for rows or result columns from a named table.
\* If the table is missing, sending the request to the engine first can hide
\* the cause behind an internal error. Resolve the table in the session's
\* schema and keep absence separate from a failed lookup or an empty result.
\* Rust: crates/database/pg-compat/src/handler/execute.rs
\* `translate_sql`, `execute_sql`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, operation, source, describe, result                          \* Track one request and the observable outcome.
vars == <<phase, operation, source, describe, result>>                           \* Keep every input fixed while deciding.
named == operation # "literal"                                       \* Constants do not consult a provider.
usable == source \in {"empty", "rows"}                               \* Either kind of stored table can be read.
expected == IF ~named \/ usable THEN "ok" ELSE IF source = "missing" THEN "42P01" ELSE "XX000"  \* The status depends on existence, not the number of rows.
look == named \/ Fault = "literal"                                      \* A spurious lookup would also affect constants.
skip == (Fault = "select" /\ operation = "select") \/ (Fault = "distinct" /\ operation = "distinct")  \* These paths could bypass lookup without a predicate.
answer == IF ~look \/ skip \/ (Fault = "describe" /\ describe) THEN "ok"  \* A skipped lookup silently succeeds.
          ELSE IF source = "broken" THEN (IF Fault = "broken" THEN "42P01" ELSE "XX000")  \* Never report absence for an unavailable catalog.
          ELSE IF source = "missing" \/ (source = "empty" /\ Fault = "empty") THEN "42P01" ELSE "ok"  \* Do not mistake an empty result for absence.
sent == named /\ ~describe /\ (answer = "ok" \/ Fault = "late")         \* Checking after dispatch is too late.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ operation \in {"select", "distinct", "insert", "update", "delete", "literal"}  \* Cover both read paths, ordinary writes and a constant.
        /\ source \in {"missing", "broken", "empty", "rows"}         \* An empty table still has a schema.
        /\ describe \in BOOLEAN                                     \* Both execution and result descriptions can report absence.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<operation, source, describe>>                                \* The same request supplies the answer.
        /\ result' = <<answer, look, sent>>                                \* Record the status, schema access and engine access.
\* The client gets the lookup outcome before any attempt to use that relation.
INV_Binding == phase = "done" =>                         \* Only a finished request has a result.
    result = <<expected, named, named /\ usable /\ ~describe>>       \* Only a known table can send a row operation.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
