--------------------------- MODULE HttpPeerLists ---------------------------
\* An HTTP caller submits a list for one of six peer operations.
\* Malformed syntax or shape must never reach a service or lose the JSON bad request.
\* Valid lists must never be dropped or misrouted. Size and media type errors must never become shape errors.
\* Rust: crates/surfaces/http/src/handlers/p2p/mod.rs PeerList, from_request
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, op, input, result                          \* Track one request and the observable outcome.
vars == <<phase, op, input, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ op \in 1..6                                           \* Six handlers share the input rule.
        /\ input \in {"valid", "syntax", "shape", "large", "media"} \* A request has one extraction outcome.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<op, input>>                                \* The same request supplies the answer.
        /\ result' = CASE input = "valid" -> <<200, FALSE, IF Fault = "drop" THEN 0 ELSE op>> \* Keep the selected operation.
                       [] input = "large" /\ Fault # "limit" -> <<413, FALSE, 0>> \* Preserve size errors.
                       [] input = "media" /\ Fault # "media" -> <<415, FALSE, 0>> \* Preserve media errors.
                       [] OTHER -> <<IF Fault = "shape" /\ input = "shape" THEN 422 ELSE 400, \* Shape errors are bad requests too.
                                    Fault # "text", IF Fault = "call" THEN op ELSE 0>> \* Always refuse as JSON without dispatch.
\* Each extraction outcome determines the status, JSON error and exact dispatch.
INV_PeerAdmission == phase = "done" =>                         \* Only a finished request has a result.
    result = CASE input = "valid" -> <<200, FALSE, op>>              \* The requested service receives the valid list.
              [] input \in {"syntax", "shape"} -> <<400, TRUE, 0>> \* Bad JSON never reaches a service.
              [] OTHER -> <<IF input = "large" THEN 413 ELSE 415, FALSE, 0>> \* Transport errors retain their codes.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
