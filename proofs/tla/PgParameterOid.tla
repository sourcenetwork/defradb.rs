--------------------------- MODULE PgParameterOid ---------------------------
\* A PostgreSQL driver declares parameter type identifiers while preparing a new statement.
\* Parse must never accept an unknown nonzero identifier, even after a known one, or store a refused statement.
\* It must never reject zero or a recognized identifier, or lose an earlier statement after Sync.
\* Rust: crates/database/pg-compat/src/wire/process.rs dispatch
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, first, second, result                          \* Track one request and the observable outcome.
vars == <<phase, first, second, result>>                           \* Keep every input fixed while deciding.
Valid == first # 99999 /\ second # 99999                        \* A single unknown identifier invalidates the request.
Allowed(x) == CASE x = 0 -> Fault # "zero"                       \* Zero requests inference.
                [] x = 23 -> Fault # "known"                      \* A known type remains supported.
                [] OTHER -> Fault = "unknown"                    \* A failed lookup cannot become an inference request.
Admit == Allowed(first) /\ (Allowed(second) \/ Fault = "skip")   \* Inspect every supplied type.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ first \in {0, 23, 99999}                             \* Zero, an integer type or an unknown identifier.
        /\ second \in {0, 23, 99999}                            \* Check the full list, not only its first entry.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<first, second>>                                \* The same request supplies the answer.
        /\ result' = <<IF Admit THEN "complete" ELSE "42704",          \* Observable Parse response.
                      Admit \/ Fault = "store", Fault # "lose">>  \* Can the new and previous names be used after Sync?
\* Only recognized or unspecified declarations may reach the statement store.
INV_DeclaredType == phase = "done" =>                         \* Only a finished request has a result.
    result = <<IF Valid THEN "complete" ELSE "42704", Valid, TRUE>> \* Publish only valid input and preserve the previous statement.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
