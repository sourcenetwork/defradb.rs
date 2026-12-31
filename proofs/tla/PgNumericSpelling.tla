--------------------------- MODULE PgNumericSpelling ---------------------------
\* A client uses a padded integer or an unsigned exponent in a SQL predicate.
\* Rendering that operand must not change digits, sign or the text of a string.
\* The document parser needs one integer digit before a decimal point and a valid exponent.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs
\* `write`, `write_number`
EXTENDS Naturals, TLC                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, spelling, quoted, result                          \* Track one request and the observable outcome.
vars == <<phase, spelling, quoted, result>>                           \* Keep every input fixed while deciding.
canonical == ("02" :> "2") @@ ("-02" :> "-2") @@ ("2e0" :> "2e+0") @@ ("1e9" :> "1e+9")  \* Compare sign and exponent examples.
             @@ ("09007199254740993" :> "9007199254740993") @@ (".5" :> "0.5") @@ ("2." :> "2.0")  \* Preserve every significant digit.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ spelling \in {"02", "-02", "2e0", "1e9", "09007199254740993", ".5", "2."}  \* Include exact large integers and missing zeros.
        /\ quoted \in BOOLEAN                                      \* Text columns preserve every character.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<spelling, quoted>>                                \* The same request supplies the answer.
        /\ result' = IF quoted /\ Fault # "text" THEN spelling               \* A string keeps all its original characters.
                     ELSE CASE spelling = "02" -> IF Fault = "pad" THEN "02" ELSE "2"    \* Remove redundant integer zeros.
                            [] spelling = "-02" -> IF Fault = "sign" THEN "2" ELSE "-2"     \* Retain the negative sign.
                            [] spelling = "09007199254740993" -> IF Fault = "round" THEN "9007199254740992" ELSE "9007199254740993"  \* Adjacent integers must remain distinct.
                            [] spelling = ".5" -> IF Fault = "whole" THEN ".5" ELSE "0.5"  \* Supply a whole digit.
                            [] spelling = "2." -> IF Fault = "frac" THEN "2." ELSE "2.0"  \* Supply a fractional digit.
                            [] spelling = "2e0" -> IF Fault = "zero" THEN "2e0" ELSE "2e+0"  \* Make the unsigned exponent explicit.
                            [] OTHER -> IF Fault = "nine" THEN "1e9" ELSE "1e+9"   \* Nine is a legal exponent digit too.
\* Check the rendered spelling against exact expected operands without rounding the integer through a double.
INV_Spelling == phase = "done" =>                         \* Only a finished request has a result.
    result = IF quoted THEN spelling ELSE canonical[spelling]                   \* Numeric operands need a parseable equivalent.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
