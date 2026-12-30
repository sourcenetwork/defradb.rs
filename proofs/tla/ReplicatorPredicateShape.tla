--------------------------- MODULE ReplicatorPredicateShape ---------------------------
\* A management client lists replication predicates and reconstructs them from the wire response.
\* A listing must never drop a sibling operator or field, regardless of insertion order.
\* It must never abandon the legacy shape when a single equality is the entire predicate.
\* Rust: crates/surfaces/p2p-adapter/src/lib.rs p2p_filter_to_http
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, predicate, reversed, result                          \* Track one request and the observable outcome.
vars == <<phase, predicate, reversed, result>>                           \* Keep every input fixed while deciding.
Legacy == \/ (predicate = {"eq"} /\ Fault # "compat")             \* A scalar equality keeps the legacy representation.
          \/ (predicate = {"eq", "gt"} /\ Fault = "sibling")      \* Never lose a second operator.
          \/ (predicate = {"eq", "field"} /\ Fault = "field")     \* Never drop a condition on another field.
          \/ (predicate = {"eq", "gt"} /\ reversed /\ Fault = "order") \* Reversed input order cannot change the answer.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ predicate \in {{"eq"}, {"gt"}, {"eq", "gt"}, {"eq", "field"}, {"eq", "gt", "field"}} \* Choose a whole predicate.
        /\ reversed \in BOOLEAN                                  \* Either operator may arrive first.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<predicate, reversed>>                                \* The same request supplies the answer.
        /\ result' = IF Legacy THEN <<"legacy", {"eq"}>>            \* Only equality survives the short representation.
                     ELSE <<"rich", predicate>>                   \* Full conditions keep all fields and operators.
\* The correct representation must retain every part of the predicate.
INV_Listing == phase = "done" =>                         \* Only a finished request has a result.
    result = <<IF predicate = {"eq"} THEN "legacy" ELSE "rich", predicate>> \* Compare both shape and reconstructed conditions.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
