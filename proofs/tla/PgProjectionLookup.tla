--------------------------- MODULE PgProjectionLookup ---------------------------
\* A client asks for rows or result columns from a named table.
\* If the table is missing, sending the request to the engine first can hide
\* the cause behind an internal error. Resolve the table in the session's
\* schema and keep absence separate from a failed lookup or an empty result.
\* Rust: crates/database/pg-compat/src/handler/execute.rs
\* `translate_sql`, `execute_sql`
\* Rust: crates/database/pg-compat/src/bridge/dml.rs
\* `describe_target`
\* Rust: crates/database/pg-compat/src/handler/protocol.rs
\* `build_field_infos_for_describe`
\* Rust: crates/database/pg-compat/src/handler/mod.rs
\* `session_collections`, `require_collection`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, operation, source, describe, returning, result         \* Keep the write's result shape separate from the protocol step.
vars == <<phase, operation, source, describe, returning, result>>      \* Follow one request through the decision.
write == operation \in {"insert", "update", "delete"}                \* Only a write may have a RETURNING clause.
noData == describe /\ write /\ ~returning                             \* No output columns means no table lookup during Describe.
named == operation # "literal"                                       \* Constants do not consult a provider.
usable == source \in {"empty", "rows"}                               \* Either kind of stored table can be read.
expected == IF ~named \/ usable THEN "ok" ELSE IF source = "missing" THEN "42P01" ELSE "XX000"  \* The status depends on existence, not the number of rows.
look == (named /\ (~noData \/ Fault = "noData")) \/ Fault = "literal" \* Only a request for table data or metadata uses the catalog.
skip == (Fault = "select" /\ operation = "select") \/ (Fault = "distinct" /\ operation = "distinct")  \* These paths could bypass lookup without a predicate.
answer == IF noData /\ ~look THEN "NoData"                           \* Describing a plain write returns no result columns.
          ELSE IF ~look \/ skip \/ (Fault = "describe" /\ describe) THEN "ok" \* Missing a required lookup silently succeeds.
          ELSE IF source = "broken" THEN (IF Fault = "broken" THEN "42P01" ELSE "XX000")  \* Never report absence for an unavailable catalog.
          ELSE IF source = "missing" \/ (source = "empty" /\ Fault = "empty") THEN "42P01" ELSE "ok"  \* Do not mistake an empty result for absence.
sent == named /\ ~describe /\ (answer = "ok" \/ Fault = "late")         \* Checking after dispatch is too late.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ operation \in {"select", "distinct", "insert", "update", "delete", "literal"}  \* Cover both read paths, ordinary writes and a constant.
        /\ source \in {"missing", "broken", "empty", "rows"}         \* An empty table still has a schema.
        /\ describe \in BOOLEAN                                      \* Check execution and description independently.
        /\ returning \in (IF write THEN BOOLEAN ELSE {FALSE})          \* Try every write both with and without result columns.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<operation, source, describe, returning>>       \* Only the outcome changes.
        /\ result' = <<answer, look, sent>>                                \* Record the status, schema access and engine access.
\* The client gets the lookup outcome before any attempt to use that relation.
INV_Binding == phase = "done" =>                         \* Only a finished request has a result.
    IF describe /\ operation \in {"insert","update","delete"} /\ ~returning \* A write with no result descriptor.
    THEN result = <<"NoData", FALSE, FALSE>>                          \* Neither lookup nor dispatch is permitted.
    ELSE result = <<expected, named, named /\ usable /\ ~describe>>   \* SELECT, RETURNING and execution retain their checks.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
