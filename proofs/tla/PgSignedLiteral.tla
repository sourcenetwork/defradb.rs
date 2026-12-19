---- MODULE PgSignedLiteral ----
\* The SQL bridge reads one literal from a comparison, IN list, BETWEEN
\* bound or write. It must not lose a minus, print a plus on a GraphQL
\* number or cast text value, or silently turn bad text into a number.
\* A predicate uses the same column hint as a write, including for quoted text.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs typed_graphql_value.
\* Each operand goes through the same walk.
\* Before that walk, crates/database/pg-compat/src/bridge/params.rs
\* parameter_literal joins a bare number to the SQL before its placeholder.
\* Two adjacent minus signs would hide the rest of the line as a comment.
EXTENDS Naturals, Sequences, FiniteSets  \* Count signs and walk the wrappers in order.
CONSTANT Mode  \* Green follows the bridge; other settings plant one bug each.
VARIABLES literal, kind, quoted, wrappers, rest, plus, negative, signed  \* Input and progress.
MinMagnitude == "9223372036854775808"  \* In an inline integer predicate only its negative fits.
Numbers == {"22", "3.50", MinMagnitude}  \* Keep the original digits of bare tokens, including trailing zeros.
Kinds == {"Int", "Float", "Text", "Bool", "Other"}  \* Other includes predicates without a hint.
Ops == {"+", "-", "cast"}  \* Wrappers from outside to inside.
TextField == kind = "Text"  \* A text column quotes even a bare number.
NumericField == kind \in {"Int", "Float"}  \* These two hints require a successful parse.

\* Supply the Rust parsers' answers as inputs, not a second implementation of their grammars.
\* Each row holds the SQL text, integer result, float result and recognized boolean spelling.
Parsed(s, d) == <<"Valid", s, d>>  \* Keep the parsed sign apart from the printed magnitude.
Bad == <<"Invalid", "", "">>  \* The parser found no number.
Samples == {  \* Include both successful and failed readings of the same text.
    <<"007", Parsed("", "7"), Parsed("", "7.0"), "">>,  \* Numeric columns discard leading zeros.
    <<"3.50", Bad, Parsed("", "3.5"), "">>,  \* Only the float parser accepts a fraction.
    <<"+42", Parsed("", "42"), Parsed("", "42.0"), "">>,  \* The plus belongs to the text, not a wrapper.
    <<"-42", Parsed("-", "42"), Parsed("-", "42.0"), "">>,  \* A wrapper can reverse the embedded minus.
    <<"-9223372036854775808", <<"Minimum", "-", "9223372036854775808">>,  \* The smallest integer fits.
        Parsed("-", "9.223372036854776e18"), "">>,  \* A float can also represent its opposite.
    <<"9223372036854775808", Bad, Parsed("", "9.223372036854776e18"), "">>,  \* This integer is too large.
    <<"NaN", Bad, <<"Nonfinite", "", "NaN">>, "">>,  \* A float can parse but still be illegal in JSON.
    <<"Alice", Bad, Bad, "">>,  \* Neither parser can read a name.
    <<"TRUE", Bad, Bad, "true">>, <<"false", Bad, Bad, "false">>}  \* Boolean hints ignore case.
Reading == CHOOSE row \in Samples : row[1] = literal  \* Look up the answers for this quoted input.
IntResult == Reading[2]  \* Only the integer hint uses the integer parser.
FloatResult == Reading[3]  \* Both float widths use the same parser.
BoolResult == Reading[4]  \* Empty means the text is not a boolean.

\* Choose the SQL input and its destination before reading any wrappers.
Init == /\ quoted \in BOOLEAN  \* A sign inside quotes is part of the input text.
        /\ literal \in (IF quoted THEN {row[1] : row \in Samples}  \* Try all quoted examples.
                        ELSE Numbers \cup {"true", "null"})  \* Bare booleans and null are not numbers.
        /\ kind \in Kinds  \* The destination decides quoted-text coercion.
        /\ wrappers \in (UNION {[1..n -> Ops] : n \in 0..3})  \* Also try mixed and repeated signs.
        /\ rest = wrappers  \* Nothing has been read yet.
        /\ plus = FALSE /\ negative = FALSE /\ signed = FALSE  \* Start with an unsigned value.

\* Remove one wrapper and remember what it means for the eventual literal.
Next == IF rest = <<>> THEN UNCHANGED <<literal, kind, quoted, wrappers, rest, plus, negative, signed>>  \* Done.
        ELSE LET op == Head(rest)  \* Inspect the outermost remaining wrapper.
             IN /\ rest' = IF op = "cast" /\ Mode = "Cast" THEN <<>> ELSE Tail(rest)  \* Look through casts.
                /\ plus' = (plus \/ (op = "+" /\ Mode # "NoPlus"))  \* Remember every explicit unary plus.
                /\ negative' = IF (op = "-" /\ Mode # "Minus") \/ (op = "+" /\ Mode = "PlusNegate") THEN ~negative ELSE negative  \* Flip once per minus.
                /\ signed' = (signed \/ (plus' /\ Mode # "PlusType")  \* A remembered plus requires numeric input.
                                     \/ (op = "-" /\ Mode # "MinusType"))  \* Even if the signs cancel.
                /\ UNCHANGED <<literal, kind, quoted, wrappers>>  \* Keep the SQL input for comparison.

\* The result records quoting, sign and digits separately; an empty result is an error.
SignValue == IF negative /\ plus /\ Mode = "PlusFirst" THEN "+"  \* Mutant: a plus hides a minus.
                  ELSE IF negative THEN "-" ELSE IF plus /\ ((TextField /\ Mode = "Text") \/ Mode = "Plus") THEN "+" ELSE ""  \* Mutants keep a plus.
\* Parse before applying the outer sign, even when the SQL has no unary operator.
Coerce == LET number == IF kind = "Int" /\ Mode # "Parser" THEN IntResult ELSE FloatResult  \* Use the column's parser.
              flip == negative /\ Mode # "Negate"  \* An odd number of minuses reverses the parsed sign.
              minus == (number[2] = "-")  \* The quoted value may already be negative.
          IN IF number[1] = "Invalid" THEN  \* Reject bad text instead of passing it through.
                IF Mode = "Parse" THEN <<FALSE, "", literal>> ELSE <<>>  \* The control trusts raw input.
             ELSE IF number[1] = "Nonfinite" /\ Mode # "Finite" THEN <<>>  \* JSON requires a finite float.
             ELSE IF number[1] = "Minimum" /\ flip /\ Mode # "Overflow" THEN <<>>  \* Its opposite cannot fit.
             ELSE IF Mode = "Raw" THEN <<FALSE, SignValue, literal>>  \* The control skips printing the parsed value.
             ELSE <<FALSE, IF flip # minus THEN "-" ELSE "", number[3]>>  \* Print the new sign and canonical digits.

\* Outside numeric columns, a unary sign cannot turn a string into a number.
QuotedValue == IF NumericField /\ Mode # "Hint" THEN Coerce  \* Numeric hints apply equally to writes and filters.
               ELSE IF signed /\ Mode # "QuotedType" THEN <<>>  \* Refuse even signed boolean strings.
               ELSE IF kind = "Bool" /\ (BoolResult # "" \/ Mode = "BoolFallback")  \* Recognize only true and false.
                       /\ Mode # "Bool" THEN <<BoolResult>>  \* Emit a boolean instead of a string.
               ELSE <<Mode # "QuotedText", "", literal>>  \* Keep every character inside the quotes.

\* Translate the SQL token only after the last wrapper has been read.
Render == IF quoted THEN QuotedValue  \* Use the hint rather than the shape of the string.
          ELSE IF literal \notin Numbers THEN  \* Bare booleans and null accept no signs.
            IF signed /\ Mode # "Type" THEN <<>> ELSE <<literal>>  \* Only unsigned non-numbers pass.
          ELSE IF TextField /\ Mode = "TextQuote" THEN <<FALSE, SignValue, literal>>  \* The control forgets the quotes.
          ELSE <<TextField, SignValue, literal>>  \* Never parse and reprint unquoted digits.

\* Only inline SELECT and UPDATE filters check the rendered integer's range.
\* Writes use Render directly; DELETE binds JSON instead of an inline filter.
PredicateValue == IF Mode # "SkipRange" /\ kind = "Int" /\ Render = <<FALSE, "", MinMagnitude>>
                  THEN <<>> ELSE Render  \* The positive magnitude is one past the maximum.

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
Odd == Cardinality(Positions("-")) % 2 = 1  \* Count all minuses even if the walk missed one.
HasSign == Positions("+") \cup Positions("-") # {}  \* Two cancelling signs still require a number.

\* Accept exactly the legal inputs, including unsigned strings only when their required parse succeeds.
INV_Type == (rest = <<>>) =>  \* Judge only finished operands.
    ((Render # <<>>) =  \* Reject neither too much nor too little.
        (IF ~quoted THEN literal \in Numbers \/ ~HasSign  \* Rendering alone does not narrow bare integers.
         ELSE IF kind = "Int" THEN IntResult[1] = "Valid" \/ (IntResult[1] = "Minimum" /\ ~Odd)  \* Check range.
         ELSE IF kind = "Float" THEN FloatResult[1] = "Valid"  \* Exclude parse errors and nonfinite results.
         ELSE ~HasSign))  \* A sign on any other quoted value is illegal.

\* Compare the predicate wrapper with the sign parity of the original SQL.
INV_Predicate == (rest = <<>>) =>
    (PredicateValue = IF ~quoted /\ kind = "Int" /\ literal = MinMagnitude /\ ~Odd
                      THEN <<>> ELSE Render)  \* All other accepted values survive unchanged.

\* Preserve bare digits and quoted text, but print the parsed number for a numeric hint.
INV_Value == (rest = <<>> /\ Render # <<>>) =>  \* Inspect every accepted operand.
    IF ~quoted THEN  \* Accepted bare tokens keep their digits.
        IF literal \in Numbers THEN Render = <<kind = "Text", IF Odd THEN "-" ELSE "", literal>>  \* Only minus survives.
        ELSE Render = <<literal>>  \* Keep null and booleans unchanged.
    ELSE IF kind \in {"Int", "Float"} THEN  \* Check the printed value against the supplied parser result.
        LET parsed == IF kind = "Float" THEN Reading[3] ELSE Reading[2]  \* Select by the original column hint.
            opposite == IF parsed[2] = "-" THEN "" ELSE "-"  \* Negating a negative makes it positive.
        IN Render = <<FALSE, IF Odd THEN opposite ELSE parsed[2], parsed[3]>>  \* Never emit the original spelling instead.
    ELSE IF kind = "Bool" /\ Reading[4] # "" THEN Render = <<Reading[4]>>  \* Recognized booleans lose quotes.
    ELSE Render = <<TRUE, "", literal>>  \* Even '+42' and '3.50' keep their spelling as text.
====
