--------------------------- MODULE PgGeneratedColumns ---------------------------
\* A client declares an identity or a computed PostgreSQL column.
\* The bridge cannot generate its value, so it must not promise the rule or publish any keys.
\* An ordinary column remains writable.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs
\* `translate_create_table`, `translate_alter_table`, `reject_generated_column`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, rule, alter, key, result                          \* Track one request and the observable outcome.
vars == <<phase, rule, alter, key, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ rule \in {"plain", "always", "default", "computed"}       \* Cover both kinds of identity and stored expressions.
        /\ alter \in BOOLEAN /\ key \in BOOLEAN                       \* The statement can also carry a key before the column.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<rule, alter, key>>                                \* The same request supplies the answer.
        /\ result' = IF (rule = "plain" /\ Fault # "plain") \/ (Fault = rule /\ rule # "plain") \/ (alter /\ Fault = "alter")  \* Ignoring a rule creates a writable field.
                     THEN <<"accepted", TRUE, key>>                 \* A successful definition publishes its table and keys.
                     ELSE <<"refused", alter, key /\ Fault = "key">>   \* A failed alteration must not install an earlier key.
\* Every generation rule must fail before schema publication, while an ordinary integer remains usable.
INV_Generation == phase = "done" =>                         \* Only a finished request has a result.
    result = IF rule = "plain" THEN <<"accepted", TRUE, key>> ELSE <<"refused", alter, FALSE>>  \* No new table or keys on failure.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
