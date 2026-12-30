--------------------------- MODULE HttpCorsTransaction ---------------------------
\* A browser asks the HTTP node which headers it can send with a GraphQL POST.
\* The node must never omit the transaction, content type or authorization headers for a configured site.
\* It must never reflect an unrelated header, drop POST or grant an unconfigured site.
\* Rust: crates/surfaces/http/src/server.rs build_cors_layer
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, site, extra, result                          \* Track one request and the observable outcome.
vars == <<phase, site, extra, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ site \in BOOLEAN                                      \* The requesting site may be configured or not.
        /\ extra \in BOOLEAN                                     \* A browser may request an unrelated header too.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<site, extra>>                                \* The same request supplies the answer.
        /\ result' = <<site \/ Fault = "origin",                    \* A matching site grant must follow the configured origin.
                        Fault # "method",                         \* POST stays advertised.
                        {"content-type", "authorization"}          \* Both original names remain present.
                        \cup (IF Fault = "omit" THEN {} ELSE {"x-defradb-tx"}) \* The transaction header joins them.
                        \cup (IF extra /\ Fault = "echo" THEN {"other"} ELSE {})>> \* Unrelated names stay outside.
\* The returned origin, POST support and advertised header names respect the fixed policy.
INV_AdvertisedHeaders == phase = "done" =>                         \* Only a finished request has a result.
    result = <<site, TRUE, {"content-type", "authorization", "x-defradb-tx"}>> \* A fixed list cannot create an origin grant.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
