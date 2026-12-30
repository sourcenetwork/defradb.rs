--------------------------- MODULE HttpPostObject ---------------------------
\* A GraphQL caller can submit named fields with nested lists or a positional array.
\* An outer array or duplicate query must never execute, and lists inside valid variables must never be refused.
\* Rust: crates/surfaces/http/src/handlers/graphql/query.rs TransactionalQueryRequest, graphql_transactional
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, shape, nested, result                          \* Track one request and the observable outcome.
vars == <<phase, shape, nested, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ shape \in {"array", "named", "duplicate", "missing"}   \* Preserve field multiplicity at the outer level.
        /\ nested \in BOOLEAN                                     \* Lists may occur inside named variables.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<shape, nested>>                                \* The same request supplies the answer.
        /\ result' = IF shape = "array" /\ Fault = "slots" THEN "run"  \* Accept positional fields by declaration order.
                     ELSE IF shape = "duplicate" /\ Fault = "collapse" THEN "run"  \* Lose duplicate keys in a value map.
                     ELSE IF shape # "named" THEN "refuse"                \* Require one named query.
                     ELSE IF nested /\ Fault = "recursive" THEN "refuse"  \* Apply the envelope rule to nested values.
                     ELSE "run"                                          \* Execute one well-formed request.
\* Only a named request can run, with or without nested lists.
INV_Envelope == phase = "done" =>                         \* Only a finished request has a result.
    result = IF shape = "named" THEN "run" ELSE "refuse"                  \* Only the outer object and its named fields matter.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
