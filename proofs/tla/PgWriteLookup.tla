--------------------------- MODULE PgWriteLookup ---------------------------
\* A SQL client writes a numeric code to a text column.
\* An unavailable schema must not turn the requested text into an untyped number.
\* Distinguish lookup failure from absence before dispatch, and keep table-free queries independent.
\* Rust: crates/database/pg-compat/src/handler/execute.rs
\* `translate_sql`, `field_types_for`
\* Rust: crates/database/pg-compat/src/handler/mod.rs
\* `require_collection`, `session_collections`
\* Rust: crates/database/pg-compat/src/handler/query_set_ops.rs
\* `translate_set_arm`, `handle_set_operation`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, request, lookup, result                          \* Track one request and the observable outcome.
vars == <<phase, request, lookup, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ request \in {"insert", "update", "delete", "filter", "set", "constant"}   \* Include both translation paths and a table-free control.
        /\ lookup \in {"text", "absent", "failed"}                          \* The result is not an optional type hint.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<request, lookup>>                                \* The same request supplies the answer.
        /\ result' = IF request = "constant" /\ Fault # "lookup" THEN <<"one", FALSE>>    \* A synthetic query has no collection.
                     ELSE IF lookup = "text" THEN <<IF Fault = "bare" THEN "number" ELSE "quoted", TRUE>>  \* The schema determines the type.
                     ELSE IF Fault = request THEN <<"number", TRUE>>             \* A lost error would dispatch an untyped request.
                     ELSE <<IF lookup = "absent" \/ Fault = "mask" THEN "42P01" ELSE "XX000", Fault = "late">>  \* Refuse before dispatch.
\* Check both the SQL result and whether the request reached the executor.
INV_Lookup == phase = "done" =>                         \* Only a finished request has a result.
    result = CASE request = "constant" -> <<"one", FALSE>>                               \* Constants need no field hints.
           [] lookup = "text" -> <<"quoted", TRUE>>                            \* Preserve the typed value.
           [] lookup = "absent" -> <<"42P01", FALSE>>                          \* An absent table is not a read failure.
           [] OTHER -> <<"XX000", FALSE>>                                      \* No write can escape a provider failure.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
