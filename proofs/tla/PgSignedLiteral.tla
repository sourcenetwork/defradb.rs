---- MODULE PgSignedLiteral ----
\* The SQL bridge reads one literal from a comparison, IN list, BETWEEN
\* bound or write. It must not lose a minus, print a plus on a GraphQL
\* number or cast text value, or silently turn a signed non-number into a
\* valid operand.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs typed_graphql_value.
\* Each operand goes through the same walk.
\* Before that walk, crates/database/pg-compat/src/bridge/params.rs
\* parameter_literal joins a bare number to the SQL before its placeholder.
\* Two adjacent minus signs would hide the rest of the line as a comment.
EXTENDS Naturals, Sequences, FiniteSets  \* Count signs and walk the wrappers in order.
CONSTANT Mode  \* Green follows the bridge; other settings plant one bug each.
VARIABLES literal, kind, quoted, wrappers, rest, plus, negative, signed  \* Input and progress.
Numbers == {"22", "3.50"}  \* Keep the original digits, including trailing zeros.
Kinds == {"Numeric", "Text", "Other"}  \* A numeric destination coerces quoted numeric text.
Ops == {"+", "-", "cast"}  \* Wrappers from outside to inside.
TextField == kind = "Text"  \* Only a typed text write quotes an unquoted number.
NumericField == kind = "Numeric"  \* Only a numeric destination coerces quoted text.
Init == /\ literal \in Numbers \cup {"Alice", "true", "null"}  \* Include each non-number kind.
        /\ kind \in Kinds  \* The destination decides quoted-text coercion.
        /\ quoted \in BOOLEAN  \* Choose an unquoted numeric token or quoted numeric text.
        /\ wrappers \in (UNION {[1..n -> Ops] : n \in 0..3})  \* Also try mixed and repeated signs.
        /\ rest = wrappers  \* Nothing has been read yet.
        /\ plus = FALSE /\ negative = FALSE /\ signed = FALSE  \* Start with an unsigned value.

\* Remove one wrapper and remember what it means for the eventual literal.
Next == IF rest = <<>> THEN UNCHANGED <<literal, kind, quoted, wrappers, rest, plus, negative, signed>>  \* Done.
        ELSE LET op == Head(rest)  \* Inspect the outermost remaining wrapper.
             IN /\ rest' = IF op = "cast" /\ Mode = "Cast" THEN <<>> ELSE Tail(rest)  \* Look through casts.
                /\ plus' = (plus \/ (op = "+"))  \* Remember an explicit plus for the controls.
                /\ negative' = IF (op = "-" /\ Mode # "Minus") \/ (op = "+" /\ Mode = "PlusNegate") THEN ~negative ELSE negative  \* Flip once per minus.
                /\ signed' = (signed \/ (op = "+" /\ Mode # "PlusType")  \* Either sign requires a number or numeric destination.
                                     \/ (op = "-" /\ Mode # "MinusType"))  \* Even if the signs cancel.
                /\ UNCHANGED <<literal, kind, quoted, wrappers>>  \* Keep the SQL input for comparison.

\* The result records quoting, sign and digits separately; an empty result is an error.
SignValue == IF negative /\ plus /\ Mode = "PlusFirst" THEN "+"  \* Mutant: a plus hides a minus.
                  ELSE IF negative THEN "-" ELSE IF plus /\ ((TextField /\ Mode = "Text") \/ Mode = "Plus") THEN "+" ELSE ""  \* Mutants keep a plus.
\* Signed non-numbers and signed quoted text outside a numeric destination are refused.
Render == IF literal \notin Numbers THEN  \* No number to format.
            IF signed /\ Mode # "Type" THEN <<>> ELSE <<literal>>  \* Only unsigned non-numbers pass.
          ELSE IF quoted /\ signed /\ ~NumericField /\ Mode # "Type" THEN <<>>  \* Quoted text outside a numeric column refuses signs.
          ELSE IF quoted /\ ~NumericField THEN <<literal>>  \* Unsigned quoted text stays text.
          ELSE IF quoted THEN <<FALSE, SignValue, literal>>  \* Coerce first; only minus can remain in a numeric value.
          ELSE <<TextField, SignValue, literal>>  \* Never parse and reprint unquoted digits.

\* Keep the SQL character just before the slot and the first character of the bound number.
Splice(left, first) ==  \* Emit the join between the two otherwise unchanged fragments.
    IF left = "-" /\ first = "-" /\ Mode # "FuseMinus"  \* A negative binding follows a minus.
    THEN <<left, " ", first>> ELSE <<left, first>>  \* Separate only the dangerous pair.

\* The lexer must see two minus tokens, never a comment, and other pairs stay unchanged.
INV_Boundary == (rest = <<>> /\ wrappers # <<>> /\ literal \in Numbers /\ ~quoted) =>  \* Inspect the completed bare operand.
    LET op == wrappers[Len(wrappers)]  \* The innermost wrapper sits next to the parameter.
        left == IF op = "cast" THEN "(" ELSE op  \* A cast opens with a parenthesis.
    IN \A first \in {"-", "5", "."} :  \* The binding can start with a minus, digit or decimal point.
        LET pair == Splice(left, first) IN  \* Inspect the actual output characters.
            /\ SubSeq(pair, 1, 2) # <<"-", "-">>  \* The line cannot end at this boundary.
            /\ SelectSeq(pair, LAMBDA c : c # " ") = <<left, first>>  \* Preserve both tokens.
            /\ (left # "-" \/ first # "-") => pair = <<left, first>>  \* Do not edit any other pair.

\* Count from the original SQL, independently of the bridge's walk.
Positions(op) == {i \in DOMAIN wrappers : wrappers[i] = op}  \* Ignore intervening casts.
\* A signed non-number, or signed quoted text outside a numeric destination, is refused.
INV_Type == (rest = <<>>) =>  \* Check at the end of translation.
            ((Render = <<>>) =  \* Check both directions against the original wrappers, not the walk.
              (Positions("+") \cup Positions("-") # {} /\  \* Any unread wrapper still counts as a sign.
               (literal \notin Numbers \/ (quoted /\ ~NumericField))))  \* Only a numeric destination coerces quoted text.
\* Preserve the digits and mathematical sign. An explicit plus never shows, even in text.
INV_Value == (rest = <<>> /\ Render # <<>> /\ literal \in Numbers) =>  \* Compare the finished numeric operand to the input.
             IF quoted /\ ~NumericField THEN TRUE  \* Unsigned quoted text is left as text.
             ELSE LET odd == Cardinality(Positions("-")) % 2 = 1  \* An odd count means negative.
                      wanted == IF odd THEN "-" ELSE ""  \* Positive otherwise.
                      textOut == IF quoted THEN FALSE ELSE TextField  \* Quoted numeric text coerces to a number.
                  IN Render = <<textOut, wanted, literal>>  \* Same value at every predicate position.
====
