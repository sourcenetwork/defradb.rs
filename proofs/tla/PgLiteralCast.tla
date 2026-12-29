------------------------- MODULE PgLiteralCast -------------------------
EXTENDS Naturals
\* Rust: crates/database/pg-compat/src/bridge/expr.rs preserves_literal, typed_literal
\* Use a signed toy width [-4,3] and a batch with a valid first item.
\* Only the second operand can prevent execution of the entire statement.
CONSTANT Mode
VARIABLES operand, negative, outerMinus, result, written
vars == <<operand, negative, outerMinus, result, written>>
\* All magnitudes are in tenths; 19 represents the literal 1.9.
Init == /\ operand \in {0, 19, 30, 40, 50}
        /\ negative \in BOOLEAN                 \* Final rendered sign.
        /\ outerMinus \in BOOLEAN               \* Negation outside the cast.
        /\ result = "pending" /\ written = 0   \* Nothing has reached storage.
Fits == IF operand % 10 # 0 THEN Mode = "Erase"
        ELSE operand <= 30 + (IF negative /\ (~outerMinus \/ Mode = "Sign") THEN 10 ELSE 0)
Next == /\ result = "pending"                    \* Bind both values before writing.
        /\ result' = IF Fits THEN "bound" ELSE "refused"
        /\ written' = IF Fits THEN 2 ELSE IF Mode = "Prefix" THEN 1 ELSE 0
        /\ UNCHANGED <<operand, negative, outerMinus>>
Admitted == operand \in {0, 30} \/ (operand = 40 /\ negative /\ ~outerMinus)
INV_Bind == result = "pending" \/
            IF Admitted THEN result = "bound" /\ written = 2
            ELSE result = "refused" /\ written = 0
Spec == Init /\ [][Next]_vars
=======================================================================
