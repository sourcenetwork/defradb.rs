--------------------------- MODULE PgTimestampPrecision ---------------------------
\* A client asks the database to round a timestamp to a specified precision.
\* The storage type does not enforce that promise, including for zero digits.
\* The client must not see a new table on refusal or lose unqualified timestamps.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs
\* `translate_create_table`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, zone, digits, later, result                          \* Track one request and the observable outcome.
vars == <<phase, zone, digits, later, result>>                           \* Keep every input fixed while deciding.
refused == IF digits = "absent" THEN Fault = "plaincolumn"                 \* No precision request needs no special handling.
           ELSE Fault # zone /\ ~(Fault = "zero" /\ digits = "zero")       \* Zero cannot be mistaken for absence.
                /\ ~(Fault = "first" /\ later)                            \* Check every column, not just the first one.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ zone \in {"plain", "with", "without", "alias"}                    \* The parser recognizes four zone spellings.
        /\ digits \in {"absent", "zero", "three", "six"}                  \* Explicit zero differs from no modifier.
        /\ later \in BOOLEAN                                            \* A preceding column may already be valid.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<zone, digits, later>>                                \* The same request supplies the answer.
        /\ result' = IF refused THEN <<"42601", Fault = "leak">>                \* Reject without publishing a prefix.
                     ELSE <<"created", TRUE>>                             \* Only unqualified columns are representable.
\* Report the refusal and leave the table name free, or create an unqualified table.
INV_Timestamp == phase = "done" =>                         \* Only a finished request has a result.
    result = IF digits = "absent" THEN <<"created", TRUE>> ELSE <<"42601", FALSE>>  \* Spelling and position cannot change the decision.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
