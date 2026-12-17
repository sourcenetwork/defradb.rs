---- MODULE PgSignedLiteral ----
\* The SQL bridge reads one literal from a comparison, IN list, BETWEEN
\* bound or write. It must not lose a minus, print a plus on a GraphQL
\* number, or silently turn a signed non-number into a valid operand.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs expr_to_graphql_value
\* and typed_graphql_value. Each operand goes through the same walk.
EXTENDS Naturals, Sequences, FiniteSets  \* Count signs and walk the wrappers in order.
CONSTANT Mode  \* Green follows the bridge; other settings plant one bug each.
VARIABLES literal, textField, wrappers, rest, plus, negative, signed  \* Input and progress.
Numbers == {"22", "3.50"}  \* Keep the original digits, including trailing zeros.
Ops == {"+", "-", "cast"}  \* Wrappers from outside to inside.
Init == /\ literal \in Numbers \cup {"Alice", "true", "null"}  \* Include each non-number kind.
        /\ textField \in BOOLEAN  \* Only a typed text write quotes a number; predicates do not.
        /\ wrappers \in (UNION {[1..n -> Ops] : n \in 0..3})  \* Also try mixed and repeated signs.
        /\ rest = wrappers  \* Nothing has been read yet.
        /\ plus = FALSE /\ negative = FALSE /\ signed = FALSE  \* Start with an unsigned value.

\* Remove one wrapper and remember what it means for the eventual literal.
Next == IF rest = <<>> THEN UNCHANGED <<literal, textField, wrappers, rest, plus, negative, signed>>  \* Done.
        ELSE LET op == Head(rest)  \* Inspect the outermost remaining wrapper.
             IN /\ rest' = IF op = "cast" /\ Mode = "Cast" THEN <<>> ELSE Tail(rest)  \* Look through casts.
                /\ plus' = (plus \/ (op = "+" /\ Mode # "NoPlus"))  \* Text writes remember an explicit plus.
                /\ negative' = IF op = "-" /\ Mode # "Minus" THEN ~negative ELSE negative  \* Flip once per minus.
                /\ signed' = (signed \/ (op = "+" /\ Mode # "PlusType")  \* Either sign requires a number.
                                     \/ (op = "-" /\ Mode # "MinusType"))  \* Even if the signs cancel.
                /\ UNCHANGED <<literal, textField, wrappers>>  \* Keep the SQL input for comparison.

\* The result records quoting, sign and digits separately; an empty result is an error.
Render == IF literal \notin Numbers THEN  \* No number to format.
            IF signed /\ Mode # "Type" THEN <<>> ELSE <<literal>>  \* Only unsigned non-numbers pass.
          ELSE LET showPlus == plus /\ ((textField /\ Mode # "Text") \/ Mode = "Plus")  \* Never on a number.
                   sign == IF showPlus /\ Mode = "PlusFirst" THEN "+"  \* Mutant: a plus hides a minus.
                           ELSE IF negative THEN "-" ELSE IF showPlus THEN "+" ELSE ""  \* Minus takes precedence.
               IN <<textField, sign, literal>>  \* Never parse and reprint the digits.

\* Count from the original SQL, independently of the bridge's walk.
Positions(op) == {i \in DOMAIN wrappers : wrappers[i] = op}  \* Ignore intervening casts.
\* A non-number is refused exactly when a unary sign is present.
INV_Type == (rest = <<>> /\ literal \notin Numbers) =>  \* Check at the end of translation.
            (Render = IF Positions("+") \cup Positions("-") = {} THEN <<literal>> ELSE <<>>)  \* Check both directions.
\* Preserve the digits and mathematical sign. Keep an explicit plus only on a text write.
INV_Value == (rest = <<>> /\ literal \in Numbers) =>  \* Compare the finished operand to the input.
             LET odd == Cardinality(Positions("-")) % 2 = 1  \* An odd count means negative.
                 wanted == IF odd THEN "-" ELSE IF textField /\ Positions("+") # {} THEN "+" ELSE ""  \* Positive otherwise.
             IN Render = <<textField, wanted, literal>>  \* Same value at every predicate position.
====
