------------------------- MODULE PgLiteralCast -------------------------
\* A client sends two rows. The first is valid. The bridge must check
\* the second before sending either row to storage. It must not reject
\* a safe request just because Describe does not yet have a value.
EXTENDS Naturals  \* Use whole numbers to measure each input.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs preserves_literal, typed_literal, fits_double
\* Rust: crates/database/pg-compat/src/bridge/join.rs describe_query, pre_visit_expr
\* Use a signed toy width [-4,3] and a batch with a valid first item.
\* Only the second operand can prevent execution of the entire statement.
CONSTANT Mode  \* Each red configuration changes one decision.
VARIABLES operand, negative, outerMinus, result, written  \* The second value, its signs, the decision and the row count.
vars == <<operand, negative, outerMinus, result, written>>  \* Keep a snapshot of each step.
\* The signed cases are in tenths; 19 represents 1.9. For a double,
\* count significant bits after stripping low zeros. Two characters
\* can occupy five UTF-8 bytes and still fit VARCHAR(2).
Inputs == [kind : {"Integer"}, size : {0, 19, 30, 40, 50}]  \* Zero, a fraction, both edges and one beyond.
          \cup [kind : {"Double"}, size : {1, 53, 54}]  \* A small integer, a full significand and one bit too many.
          \cup [kind : {"Varchar"}, size : {2, 3}]  \* Fits two characters or needs truncation.
Init == /\ operand \in Inputs  \* Try every kind of second value.
        /\ negative \in BOOLEAN                 \* Final rendered sign.
        /\ outerMinus \in BOOLEAN               \* Negation outside the cast.
        /\ result = "pending" /\ written = 0   \* Nothing has reached storage.
\* Can we use the original value without performing a conversion?
Fits == CASE operand.kind = "Double" ->  \* Count the bits the number really needs.
                 Mode # "BanDouble" /\ (operand.size <= 53 \/ Mode = "Round")  \* Exactly 53 still fits.
          [] operand.kind = "Varchar" ->  \* Measure the string in characters.
                 (IF Mode = "Bytes" THEN 5 ELSE operand.size) <= 2 \/ Mode = "Truncate"  \* Two is the limit.
          [] OTHER -> IF operand.size % 10 # 0 THEN Mode = "Erase"  \* A fraction needs conversion.
                      ELSE operand.size <= 30 + (IF negative /\ (~outerMinus \/ Mode = "Sign") THEN 10 ELSE 0)  \* Only -4 fits, not +4.

\* The client can ask for result columns before binding its parameter.
Describe == /\ result = "pending"  \* Start with no value supplied.
            /\ result' = IF Mode = "NumericPlaceholder" /\ operand.kind = "Varchar"  \* Only a bug guesses a number for text.
                         THEN "refused" ELSE "described"  \* Normally the client can bind next.
            /\ UNCHANGED <<operand, negative, outerMinus, written>>  \* No rows sent.
Bind == /\ result = "described"                 \* Bind both values before writing.
        /\ result' = IF Fits THEN "bound" ELSE "refused"  \* Check the actual second value.
        /\ written' = IF Fits THEN 2 ELSE IF Mode = "Prefix" THEN 1 ELSE 0  \* Only the Prefix bug leaks the first row.
        /\ UNCHANGED <<operand, negative, outerMinus>>  \* Never edit the input.
Next == Describe \/ Bind  \* Ask about the shape, then supply the values.

\* List the answers independently rather than calling Fits again.
Admitted == CASE operand.kind = "Double" -> operand.size \in {1, 53}  \* Both exact widths.
              [] operand.kind = "Varchar" -> operand.size = 2  \* Only the short string.
              [] OTHER -> operand.size \in {0, 30} \/ (operand.size = 40 /\ negative /\ ~outerMinus)  \* Zero, either three, or negative four.
\* Every valid pair reaches storage together. A refused pair leaves no trace.
INV_Bind == IF result \in {"pending", "described"} THEN written = 0  \* No writes before binding.
            ELSE IF Admitted THEN result = "bound" /\ written = 2  \* Neither row is missing.
            ELSE result = "refused" /\ written = 0  \* Even the valid first row stays back.
Spec == Init /\ [][Next]_vars  \* Follow every two-step request.
=======================================================================
