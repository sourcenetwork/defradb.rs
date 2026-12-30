--------------------------- MODULE HttpJsonSpace ---------------------------
\* A client can separate a JSON subtype and its parameters with spaces or tabs.
\* Separator space must never block JSON, change quoted values or make a different or broken type valid.
\* Rust: crates/surfaces/http/src/router/routes.rs normalize_json_content_type, create_router_with_state_and_body_limits
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, media, pad, quoted, result                          \* Track one request and the observable outcome.
vars == <<phase, media, pad, quoted, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ media \in {"json", "broken", "plain"}                    \* A different type and an internal gap are invalid.
        /\ pad \in {"none", "space", "tab"}                        \* Only the gap before the first separator varies.
        /\ quoted \in BOOLEAN                                     \* A quoted value may itself contain a separator.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<media, pad, quoted>>                                \* The same request supplies the answer.
        /\ result' = IF media = "broken" /\ Fault = "repair" THEN "read"  \* Erase an interior gap.
                     ELSE IF media # "json" THEN "415"                   \* Preserve rejected types.
                     ELSE IF pad # "none" /\ Fault = "strict" THEN "415"  \* Refuse allowed whitespace.
                     ELSE IF quoted /\ Fault = "rewrite" THEN "changed"  \* Trim inside a quoted parameter.
                     ELSE "read"                                        \* Read once with the original parameters.
\* The same JSON read runs with identical parameters; broken and unrelated types cannot run.
INV_Media == phase = "done" =>                         \* Only a finished request has a result.
    result = IF media = "json" THEN "read" ELSE "415"                   \* Layout and quoting cannot alter the outcome.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
