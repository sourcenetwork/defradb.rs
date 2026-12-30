--------------------------- MODULE HttpGetVariables ---------------------------
\* A GraphQL reader can send no variables, an empty parameter, or JSON.
\* An empty parameter must never fail, valid bindings must never vanish, and malformed input must never run.
\* Rust: crates/surfaces/http/src/handlers/graphql/query.rs graphql_get
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, input, result                          \* Track one request and the observable outcome.
vars == <<phase, input, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ input \in {"missing", "empty", "object", "space", "broken"}  \* Exercise all five wire forms.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<input>>                                \* The same request supplies the answer.
        /\ result' = CASE input = "empty" /\ Fault = "decode" -> "error"  \* Send the empty string to the decoder.
                   [] input = "object" /\ Fault = "erase" -> "defaults"  \* Lose supplied bindings.
                   [] input = "space" /\ Fault = "trim" -> "defaults"    \* Mistake whitespace for omission.
                   [] input \in {"missing", "empty"} -> "defaults"        \* Run once with no bindings.
                   [] input = "object" -> "bound"                        \* Run with the supplied object.
                   [] OTHER -> "error"                                   \* Report a parse error without a call.
\* The reader must see the result for exactly the bindings sent.
INV_Bindings == phase = "done" =>                         \* Only a finished request has a result.
    result = IF input \in {"space", "broken"} THEN "error"               \* Nonempty invalid JSON cannot run.
             ELSE IF input = "object" THEN "bound" ELSE "defaults"      \* Only a real object supplies bindings.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
