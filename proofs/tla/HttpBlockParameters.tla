--------------------------- MODULE HttpBlockParameters ---------------------------
\* A caller asks the HTTP node to dispatch a block request with two required query fields.
\* Missing fields must never reach the client or produce plain text instead of a JSON bad request.
\* When both are present the optional type must never become a third required field.
\* Rust: crates/surfaces/http/src/handlers/block.rs verify_signature, VerifySignatureParams
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, cid, key, typed, result                          \* Track one request and the observable outcome.
vars == <<phase, cid, key, typed, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ cid \in BOOLEAN                                       \* The identifier may be absent.
        /\ key \in BOOLEAN                                       \* The second required field may be absent.
        /\ typed \in BOOLEAN                                     \* The optional field may be absent.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<cid, key, typed>>                                \* The same request supplies the answer.
        /\ result' = IF cid /\ key /\ (typed \/ Fault # "type")     \* Decide whether to call the client.
                     THEN <<200, FALSE, 1>>                       \* Dispatch once for complete input.
                     ELSE <<400, Fault # "text",                  \* Report a JSON error on incomplete input.
                           IF Fault = "call" THEN 1 ELSE 0>>       \* A refusal never calls the service.
\* The two fields alone decide status, error shape and dispatch count.
INV_RequiredParameters == phase = "done" =>                         \* Only a finished request has a result.
    result = IF cid /\ key THEN <<200, FALSE, 1>> ELSE <<400, TRUE, 0>> \* Only the required pair controls admission.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
