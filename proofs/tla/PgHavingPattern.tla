------------------------ MODULE PgHavingPattern -------------------------
\* A clerk answers one question: is this text LIKE that pattern?
\* The pattern, the text or both may be missing, and the pattern may name its
\* own escape character. A missing operand means "unknown", never "yes", and a
\* broken escape is an error even when the text is missing. The order of the
\* checks decides which of these the client sees.
\* Rust: crates/database/pg-compat/src/handler/having/expression.rs Expression::evaluate;
\* crates/database/pg-compat/src/handler/having/pattern.rs escape_char, matches.
EXTENDS TLC
\* Every RED configuration names the one check it breaks; GREEN breaks none.
CONSTANT Bug
\* The operands, the operator's NOT, the next check, and the answer.
VARIABLES pattern, escape, value, negated, step, result
\* Everything a step may change or must keep.
vars == <<pattern, escape, value, negated, step, result>>
\* Try every pattern (missing, 'a', 'a!%' and 'a!', all with ESCAPE '!'), an
\* escape of one character or two, every text, and LIKE as well as NOT LIKE.
Init == /\ pattern \in {"null", "plain", "quoted", "dangling"}
        /\ escape \in {"one", "two"}
        /\ value \in {"null", "a", "abc", "a%"}
        /\ negated \in BOOLEAN
        \* No check has run and there is no answer yet.
        /\ step = "pattern" /\ result = "none"
\* The texts each readable pattern describes: a quoted percent is only a percent.
Texts(p) == IF p = "quoted" THEN {"a%"} ELSE {"a"}
\* What the clerk's matcher accepts. The planted bug forgets the escape, so the
\* percent of 'a!%' matches any ending.
Accepted == IF Bug = "drop-escape" /\ pattern = "quoted" THEN {"a", "abc", "a%"} ELSE Texts(pattern)
\* Unknown stays unknown under NOT. The planted bug negates it into "yes".
Unknown == IF Bug = "negate-null" /\ negated THEN "yes" ELSE "unknown"
\* Write the answer down and stop.
Answer(r) == step' = "done" /\ result' = r
\* Go on to the next check without an answer.
Continue(s) == step' = s /\ result' = result
\* First look at the pattern: without one nothing else matters.
\* The planted bug checks the escape of a pattern that is not there.
CheckPattern == /\ step = "pattern"
                /\ IF pattern = "null" /\ Bug # "early-escape" THEN Answer(Unknown) ELSE Continue("escape")
\* Then the escape string: two characters are an error.
\* The planted bug lets missing text hide that error.
CheckEscape == /\ step = "escape"
               /\ IF Bug = "late-escape" /\ value = "null" THEN Answer(Unknown)
                  ELSE IF escape = "two" THEN Answer("invalid escape") ELSE Continue("value")
\* Then the text: without one the pattern is never matched.
\* The planted bug matches anyway and trips over a dangling escape.
CheckValue == /\ step = "value"
              /\ IF pattern = "null" \/ (value = "null" /\ (Bug # "early-match" \/ pattern # "dangling"))
                 THEN Answer(Unknown) ELSE Continue("match")
\* Last, match: an escape with nothing after it is an error, else compare.
Match == /\ step = "match"
         /\ IF pattern = "dangling" THEN Answer("dangling escape")
            ELSE IF (value \in Accepted) # negated THEN Answer("yes") ELSE Answer("no")
\* One check at a time; the operands never change.
Next == /\ CheckPattern \/ CheckEscape \/ CheckValue \/ Match
        /\ UNCHANGED <<pattern, escape, value, negated>>
\* What PostgreSQL answers, written down without any order of checks.
Expected == IF pattern = "null" THEN "unknown"
            ELSE IF escape = "two" THEN "invalid escape"
            ELSE IF value = "null" THEN "unknown"
            ELSE IF pattern = "dangling" THEN "dangling escape"
            ELSE IF (value \in Texts(pattern)) # negated THEN "yes" ELSE "no"
\* The two answers that are errors.
Errors == {"invalid escape", "dangling escape"}
\* A missing operand never keeps a group, with or without NOT.
NullRejected == step = "done" /\ Expected = "unknown" => result # "yes"
\* The client sees an error exactly when PostgreSQL reports one, and the same one.
EscapeOrder == step = "done" /\ (result \in Errors \/ Expected \in Errors) => result = Expected
\* A quoted percent only matches a percent.
QuotedPercent == step = "done" /\ Expected \in {"yes", "no"} => result = Expected
\* Keep checking until there is an answer.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
\* Every question is answered in the end.
Answered == <>(step = "done")
==========================================================================
