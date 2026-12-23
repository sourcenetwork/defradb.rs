---------------- MODULE PgHavingExecution ----------------
\* Two groups arrive one row at a time; only complete groups may pass HAVING.
\* The count column, distinct count and filtered count have different identities.
\* A duplicate output label must never select the other expression's value.
\* Rust: crates/database/pg-compat/src/handler/having/aggregate.rs accumulate.
\* Rust: crates/database/pg-compat/src/handler/having/plan.rs finish.
\* Joined paths feed these same accumulators through crates/database/pg-compat/src/handler/query_join/having.rs.
EXTENDS Naturals, Sequences
\* Every negative control removes just one execution contract.
CONSTANT Bug
\* Track input progress, the accumulated counts and the final output.
VARIABLES next, counts, output, finished, identity, nonnull, distinct, filtered
\* List every state component for stuttering steps.
vars == <<next, counts, output, finished, identity, nonnull, distinct, filtered>>
\* Group A has two rows; B has one. LIMIT one belongs after HAVING count > one.
Input == <<1, 1, 2>>
\* Start before the first row, with no groups or projected values yet.
Init == /\ next = 1 /\ counts = <<0, 0>> /\ output = <<>> /\ finished = FALSE
        /\ identity = 1 /\ nonnull = 2 /\ distinct = 1 /\ filtered = 0
\* A page adds its row to the owning group without consuming output LIMIT.
Read == /\ ~finished /\ next <= Len(Input)
        /\ counts' = [counts EXCEPT ![Input[next]] = @ + 1]
        /\ next' = next + 1
        /\ UNCHANGED <<output, finished, identity, nonnull, distinct, filtered>>
\* Finish only after all rows; every identity keeps its own null/distinct/filter semantics.
Finish == /\ ~finished /\ (next > Len(Input) \/ (Bug = "window" /\ next = 2))
          /\ output' = IF counts[1] > 1 THEN <<1>> ELSE <<>>
          /\ finished' = TRUE /\ identity' = IF Bug = "alias" THEN 3 ELSE 1
          /\ nonnull' = IF Bug = "null" THEN 3 ELSE 2
          /\ distinct' = IF Bug = "distinct" THEN 2 ELSE 1
          /\ filtered' = IF Bug = "filter" THEN 3 ELSE 0
          /\ UNCHANGED <<next, counts>>
\* The actors either read another row or finish the query.
Next == Read \/ Finish
\* Parentheses do not truncate the ordered groups before an outer offset.
Candidates == IF Bug = "early-limit" THEN <<1, 2>> ELSE <<1, 2, 3>>
\* Skipping one group must still leave two for LIMIT 2.
CombinedPage == finished => Tail(Candidates) = <<2, 3>>
\* Only a nonempty page may ask the implicit group for a projection.
Project(limit) == limit > 0 \/ Bug = "project-zero"
\* LIMIT 0 cannot cause an expression error in an unrequested row.
EmptyPage == finished => ~Project(0)
\* A cast or wildcard translated as a literal can drop the first matching row.
Source(kind) == IF Bug = kind THEN Tail(Input) ELSE Input
\* Both matching rows must reach the SQL filter before counting.
SqlFilter == finished => \A kind \in {"cast", "pattern"} : SelectSeq(Source(kind), LAMBDA x : x = 1) = <<1, 1>>
\* The outer page skips group A after HAVING, leaving no rows.
OuterPage == IF Bug = "unwrap" THEN output ELSE IF output = <<>> THEN <<>> ELSE Tail(output)
\* Removing parentheses must not remove the client's OFFSET.
OuterWindow == finished => OuterPage = <<>>
\* NULL NOT LIKE a pattern is unknown, not a successful comparison.
NullLike == IF Bug = "negate-null" THEN "true" ELSE "unknown"
\* Unknown cannot admit the group, even when the operator is negated.
NullRejected == finished => NullLike = "unknown"
\* In 'a!%' ESCAPE '!', the percent sign is a literal, not a wildcard.
PercentToken == IF Bug = "drop-escape" THEN "wildcard" ELSE "literal"
\* A quoted percent cannot match the suffix of 'abc'.
QuotedPercent == finished => PercentToken = "literal"
\* Rust: crates/database/pg-compat/src/handler/having/expression.rs Expression::evaluate
\* calls pattern.rs escape_char before matching. Model the two possible errors separately.
LikeResult(hasPattern, hasValue, invalid, dangling) ==
    IF ~hasPattern /\ Bug # "early-escape" THEN "unknown" \* No pattern to prepare.
    ELSE IF ~hasValue /\ Bug = "late-escape" THEN "unknown" \* Bug: hide a bad escape.
    ELSE IF invalid THEN "invalid" \* Preparing the pattern checks escape length.
    ELSE IF ~hasValue /\ Bug # "early-match" THEN "unknown" \* No text to match.
    ELSE IF dangling THEN "dangling" ELSE "matched" \* Matching reads the final character.
\* A bad escape is visible with missing text but not with a missing pattern.
EscapeOrder == finished =>
    /\ LikeResult(FALSE, TRUE, TRUE, FALSE) = "unknown" \* NULL pattern skips preparation.
    /\ LikeResult(TRUE, FALSE, TRUE, FALSE) = "invalid" \* NULL text cannot hide this error.
    /\ LikeResult(TRUE, FALSE, FALSE, TRUE) = "unknown" \* NULL text skips matching.
    /\ LikeResult(TRUE, TRUE, FALSE, TRUE) = "dangling" \* Present text reaches the matcher.
\* Duplicate labels cannot redirect expression lookup to COUNT(*)'s slot.
Identity == finished => identity = 1
\* Nulls, distinctness and FILTER are three separate count decisions.
CountSemantics == finished => nonnull = 2 /\ distinct = 1 /\ filtered = 0
\* The complete group A survives; limiting its input rows instead would lose it.
WindowAfterHaving == finished => output = <<1>>
\* Weak fairness ensures every finite input query eventually finishes.
Spec == Init /\ [][Next]_vars /\ WF_vars(Read) /\ WF_vars(Finish)
==========================================================
