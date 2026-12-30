--------------------------- MODULE PgCheckConstraints ---------------------------
\* A client asks for a check on a PostgreSQL column or table.
\* If the bridge cannot enforce that check, it must reject the entire statement.
\* An earlier foreign key from the same statement must never become active.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs
\* `translate_create_table`, `translate_alter_table`, `reject_column_check`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, form, alter, earlierKey, result                          \* Track one request and the observable outcome.
vars == <<phase, form, alter, earlierKey, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ form \in {"plain", "column", "table"}                     \* Both forms of check require enforcement.
        /\ alter \in BOOLEAN /\ earlierKey \in BOOLEAN                  \* A foreign key may precede the check.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<form, alter, earlierKey>>                                \* The same request supplies the answer.
        /\ result' = IF form = "plain" \/ Fault = form \/ (alter /\ Fault = "alter")   \* A missed check would let the statement go through.
                     THEN <<"accepted", TRUE, earlierKey>>             \* Commit the complete allowed definition.
                     ELSE <<"refused", alter \/ Fault = "create", earlierKey /\ Fault = "leak">>  \* A failure must leave the old schema alone.
\* A check must reject the whole statement with no hidden effects on later deletes.
INV_Check == phase = "done" =>                         \* Only a finished request has a result.
    result = IF form = "plain" THEN <<"accepted", TRUE, earlierKey>> ELSE <<"refused", alter, FALSE>>  \* A rejected definition creates neither table nor key.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
