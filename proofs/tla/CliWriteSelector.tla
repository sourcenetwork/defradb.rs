--------------------------- MODULE CliWriteSelector ---------------------------
\* A CLI user targets a document update or deletion by ID or by a filter.
\* The client must never silently pick a winner or send a request with both selectors in either order.
\* It must never write without a selector or substitute a different target when just one is supplied.
\* Rust: crates/entry-points/cli/src/commands/client/document.rs DocumentUpdateArgs, DocumentDeleteArgs
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, verb, id, filter, idFirst, result                          \* Track one request and the observable outcome.
vars == <<phase, verb, id, filter, idFirst, result>>                           \* Keep every input fixed while deciding.
Expected == IF id THEN IF filter THEN "conflict" ELSE "A"         \* The ID selects document A when alone.
            ELSE IF filter THEN "B" ELSE "missing"                \* The predicate selects document B when alone.
Decision == CASE id /\ filter /\ Fault = verb -> "A"              \* Never prefer an ID on one verb.
              [] id /\ filter /\ ~idFirst /\ Fault = "order" -> "B" \* Option order makes no difference.
              [] ~id /\ ~filter /\ Fault = "empty" -> "B"         \* Do not infer a filter.
              [] id # filter /\ Fault = "swap" -> IF id THEN "B" ELSE "A" \* Do not substitute a different selector.
              [] OTHER -> Expected                               \* Otherwise preserve the caller's choice.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ verb \in {"update", "delete"}                         \* Both verbs write documents.
        /\ id \in BOOLEAN /\ filter \in BOOLEAN                   \* Which selectors are present?
        /\ idFirst \in BOOLEAN                                  \* The user can put either option first.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<verb, id, filter, idFirst>>                                \* The same request supplies the answer.
        /\ result' = <<Decision, IF Decision \in {"A", "B"} \/ Fault = "send" THEN 1 ELSE 0>> \* Observe the target or error and the request count.
\* A conflict or missing selector cannot become a document request.
INV_WriteSelector == phase = "done" =>                         \* Only a finished request has a result.
    result = <<Expected, IF id # filter THEN 1 ELSE 0>>               \* Only a single selector authorizes a request.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
