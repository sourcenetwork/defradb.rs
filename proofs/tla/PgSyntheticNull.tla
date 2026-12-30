--------------------------- MODULE PgSyntheticNull ---------------------------
\* A PostgreSQL caller selects constants without a table and decodes the row by column position.
\* The adapter must never turn a null, including a cast null, into present empty text or vice versa.
\* It must never lose nonempty text or exchange the two selected columns.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs eval_const_expr, translate_synthetic_query
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, literal, reverse, result                          \* Track one request and the observable outcome.
vars == <<phase, literal, reverse, result>>                           \* Keep every input fixed while deciding.
Missing == literal \in {"null", "castNull"}                        \* Casting null cannot manufacture a value.
Text == IF literal = "text" THEN "abc" ELSE ""                   \* Only one input has a nonempty payload.
Expected == <<"value", ~Missing, Text>>                          \* Use a presence bit independent of the payload.
Other == <<"control", TRUE, "">>                                 \* The neighboring empty cell is always present.
Actual == <<"value", CASE Fault = "null" -> TRUE                 \* A broken conversion turns all nulls into empty strings.
                        [] Fault = "cast" -> literal # "null"     \* A broken cast turns just that null into empty text.
                        [] Fault = "empty" -> Text # ""           \* A wrong length test mistakes empty text for absence.
                        [] OTHER -> ~Missing,                     \* Presence normally follows the literal.
            IF Fault = "text" THEN "" ELSE Text>>                 \* A present nonempty payload must also survive.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ literal \in {"null", "castNull", "empty", "text"}     \* Select a null, a cast null or a present string.
        /\ reverse \in BOOLEAN                                   \* Either selected column can come first.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<literal, reverse>>                                \* The same request supplies the answer.
        /\ result' = IF reverse = (Fault = "swap") THEN <<Actual, Other>> ELSE <<Other, Actual>> \* Send the chosen columns in projection order.
\* The receiver sees exactly the requested named cells.
INV_CellValue == phase = "done" =>                         \* Only a finished request has a result.
    result = IF reverse THEN <<Other, Expected>> ELSE <<Expected, Other>> \* Preserve labels, position, presence and payload.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
