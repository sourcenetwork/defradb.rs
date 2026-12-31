--------------------------- MODULE PgColumnLookup ---------------------------
\* A migration client asks the database for the available columns.
\* A missing collection can be skipped, but a failed read must abort the answer.
\* Never let a partial schema look like a successful discovery.
\* Rust: crates/database/pg-compat/src/handler/catalog.rs
\* `handle_catalog_plan`, `info_schema_column_rows`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, a, b, result                          \* Track one request and the observable outcome.
vars == <<phase, a, b, result>>                           \* Keep every input fixed while deciding.
failed == (a = "error" /\ Fault # "early") \/ (b = "error" /\ Fault # "late")   \* Check each result even after earlier success.
          \/ (Fault = "strict" /\ (a = "gone" \/ b = "gone"))                  \* Disappearance is not a provider error.
visible == (IF a = "found" THEN {1} ELSE {}) \cup (IF b = "found" /\ Fault # "drop" THEN {2} ELSE {})   \* Preserve each scalar column.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ a \in {"found", "gone", "error"}                              \* First listed collection.
        /\ b \in {"found", "gone", "error"}                              \* Second listed collection.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<a, b>>                                \* The same request supplies the answer.
        /\ result' = IF failed THEN <<"XX000", IF Fault = "partial" THEN visible ELSE {}>>   \* Never expose a successful prefix on failure.
                     ELSE <<"ok", visible>>                                  \* Publish only present columns.
\* A successful catalog has every available column, and an error has none.
INV_Columns == phase = "done" =>                         \* Only a finished request has a result.
    result = IF a = "error" \/ b = "error" THEN <<"XX000", {}>> ELSE <<"ok", {i \in {1, 2} : <<a, b>>[i] = "found"}>>   \* Enumeration order cannot mask a failure.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
