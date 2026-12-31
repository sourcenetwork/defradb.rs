--------------------------- MODULE HttpSseAccept ---------------------------
\* A GraphQL client can list event streams across several Accept fields.
\* A split positive offer must never be lost. Zero quality, lookalikes and plain reads must never start a stream.
\* Rust: crates/surfaces/http/src/handlers/graphql/query.rs wants_sse, graphql_transactional
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, sub, offer, result                          \* Track one request and the observable outcome.
vars == <<phase, sub, offer, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ sub \in BOOLEAN                                        \* Compare subscriptions with ordinary reads.
        /\ offer \in {"single", "combined", "first", "last", "zero", "lookalike", "absent"}  \* Distinguish wire layouts.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<sub, offer>>                                \* The same request supplies the answer.
        /\ result' = IF ~sub /\ Fault # "ordinary" THEN "json"          \* Reads never subscribe.
                     ELSE IF offer = "last" /\ Fault = "first" THEN "406"  \* Ignore subsequent field lines.
                     ELSE IF offer = "zero" /\ Fault = "weight" THEN "stream"  \* Disregard a refusal.
                     ELSE IF offer = "lookalike" /\ Fault = "substring" THEN "stream"  \* Match a substring.
                     ELSE IF offer \in {"single", "combined", "first", "last"} THEN "stream" ELSE "406"  \* Require an offer.
\* A split list has the same meaning as a combined list, and refusals are honored.
INV_Transport == phase = "done" =>                         \* Only a finished request has a result.
    result = IF ~sub THEN "json"                                             \* Plain queries stay finite.
             ELSE IF offer \in {"zero", "lookalike", "absent"} THEN "406" ELSE "stream"  \* Explicit positive ranges alone opt in.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
