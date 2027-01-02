--------------------------- MODULE ComputedPage ---------------------------
\* Two ordered, admitted candidates. The first fails the computed predicate
\* or has a null score. The second matches and has a score. Check both page
\* boundaries and the execute explain planner's scope.
EXTENDS Naturals, Sequences
CONSTANTS FilterBeforePage, SkipNullBeforePage, ExplainScope
VARIABLES path, offset, answer
vars == <<path, offset, answer>>
Init == /\ path \in {"index", "average", "explain"}
        /\ offset \in 0..1 /\ answer = "pending"
Page(rows) == IF offset < Len(rows) THEN rows[offset + 1] ELSE "empty"
Candidates == <<"first", "second">>
Accepted == <<"second">>
Next == /\ answer = "pending"
        /\ UNCHANGED <<path, offset>>
        /\ answer' = CASE path = "explain" -> IF ExplainScope THEN "second" ELSE "empty"
                       [] path = "index" /\ FilterBeforePage -> Page(Accepted)
                       [] path = "average" /\ SkipNullBeforePage -> Page(Accepted)
                       [] OTHER -> IF Page(Candidates) = "second" THEN "second" ELSE "empty"
Spec == Init /\ [][Next]_vars
INV_Index == path = "index" /\ answer # "pending" => answer = Page(Accepted)
INV_Average == path = "average" /\ answer # "pending" => answer = Page(Accepted)
INV_Explain == path = "explain" /\ answer # "pending" => answer = "second"
=============================================================================
