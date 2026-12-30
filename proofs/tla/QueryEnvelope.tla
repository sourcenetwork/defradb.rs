--------------------------- MODULE QueryEnvelope ---------------------------
\* A CLI user receives HTTP success and expects a GraphQL result or the server’s errors.
\* A missing data member must never turn an empty reply into success. Explicit null is data.
\* Errors must not be dropped, even with partial data, and their extensions must remain visible.
\* Rust: crates/entry-points/cli/src/commands/client/http_client/types.rs
\* `present_data`, `try_from`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, data, errors, extra, result                          \* Track one request and the observable outcome.
vars == <<phase, data, errors, extra, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ data \in {"absent", "null", "value"}               \* Explicit null has its own place.
        /\ errors \in {"absent", "empty", "reported"}          \* An empty array is not an error.
        /\ extra \in BOOLEAN                                    \* Extensions alone cannot make a response valid.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<data, errors, extra>>                                \* The same request supplies the answer.
        /\ result' = LET hasData == data # "absent" /\ ~(Fault = "null" /\ data = "null")  \* A broken decoder treats null as missing.
                         hasErrors == errors = "reported" \/ (Fault = "empty" /\ errors = "empty") \* Empty errors do not count.
                         accept == hasData \/ hasErrors \/ Fault = "accept" \/ (Fault = "extensions" /\ extra) \* Require at least one real member.
                     IN IF ~accept \/ (Fault = "only" /\ ~hasData) THEN <<"refuse", "absent", FALSE>> \* A refusal has no fabricated output.
                        ELSE IF hasErrors /\ ~(Fault = "partial" /\ hasData) THEN <<"failed", data, extra /\ Fault # "lose">> \* Errors and their details survive.
                        ELSE <<"success", data, FALSE>>                      \* Only a clean result exits successfully.
\* Every accepted envelope preserves the result or the actual errors, never invented data.
INV_Envelope == phase = "done" =>                         \* Only a finished request has a result.
    result = IF errors = "reported" THEN <<"failed", data, extra>> \* Report errors with all supplied details.
             ELSE IF data # "absent" THEN <<"success", data, FALSE>>   \* An explicit result can be printed.
             ELSE <<"refuse", "absent", FALSE>>                                      \* An empty envelope cannot be printed.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
