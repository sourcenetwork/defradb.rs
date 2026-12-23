----------------------- MODULE QueryNumericComparison -----------------------
\* A query compares two numbers as a filter or sort, or two relation MAX aliases
\* which can also be null. Neighbors must never tie just because they share a
\* float spelling. Empty MAX is not zero: it sorts below every numeric MAX
\* but satisfies no numeric range filter. Only a real sort tie may pass the
\* decision to a later ORDER BY clause.
\* Rust (under crates/engine/query/src/): mapper/filter/eval/operators.rs
\* compare and eval_op; plan/orderby.rs compare_non_null and compare_docs_static;
\* runner/query/relation_aggregate.rs order, same_value, matches_alias_condition
\* and the post-aggregate comparator in compute_relation_aggregates.
\* Other numeric comparator callers share the exact branch checked in Lean.
\* This model knows only comparison ranks, not float arithmetic, query planning,
\* MAX accumulation, missing fields, other JSON types, or the sorting algorithm.
EXTENDS Integers

\* One switch per fault: rounded numbers, lost null sort order, coerced null
\* equality, using null sort order for range predicates, or a later clause
\* winning over a non-tied earlier ORDER BY clause.
CONSTANTS ExactNumbers, NullFirst, DistinctNull, RejectNullRange, FirstDifference

\* Two operands, primary sort direction, secondary order, and a comparison step.
VARIABLES lhs, rhs, direction, secondary, checked

\* Use ranks, not huge integers: null, negative, zero, positive, 2^53, 2^53+1.
Null == 0
Zero == 2
Lo == 4
Hi == 5
Numbers == 1..Hi
Values == {Null} \cup Numbers

\* Less, equal, or greater by rank, represented as -1, 0, or 1.
Sign(a, b) == IF a < b THEN -1 ELSE IF a = b THEN 0 ELSE 1

\* On the rounded grid the larger neighbor lands on the smaller one.
Rounded(n) == IF n = Hi THEN Lo ELSE n

\* Number-only callers must compare exact numbers, not rounded ones.
NumberOrder(a, b) ==
    IF ExactNumbers THEN Sign(a, b) ELSE Sign(Rounded(a), Rounded(b))

\* A present null is below any number. The RED fallback puts null last,
\* as a string comparison of "null" against the printed numbers would.
AliasOrder(a, b) ==
    IF a \in Numbers /\ b \in Numbers THEN NumberOrder(a, b)
    ELSE IF NullFirst THEN Sign(a, b)
    ELSE IF a = b THEN 0 ELSE IF a = Null THEN 1 ELSE -1

\* Alias equality uses numeric equality only for two numbers, never null/zero.
AliasEqual(a, b) ==
    IF a \in Numbers /\ b \in Numbers THEN NumberOrder(a, b) = 0
    ELSE IF DistinctNull THEN a = b
    ELSE a = b \/ {a, b} = {Null, Zero}

\* Only ordered operands can match a range predicate. Each of the four
\* predicates accepts a different subset of the comparison outcomes.
RangeOrders == {{-1}, {-1, 0}, {1}, {0, 1}}
AliasRange(a, b, orders) ==
    /\ ~(RejectNullRange /\ a = Null /\ b \in Numbers)
    /\ AliasOrder(a, b) \in orders

\* Strict greater-than and non-strict less-or-equal are opposite decisions.
Greater(o) == o = 1
AtMost(o) == o # 1

\* For two numbers this is also the direct numeric sort's primary order.
\* Negative direction means DESC; the secondary order already has its direction.
Primary == direction * AliasOrder(lhs, rhs)
SortOrder ==
    IF FirstDifference THEN IF Primary = 0 THEN secondary ELSE Primary
    ELSE IF secondary = 0 THEN Primary ELSE secondary

\* Pick any combination of operands, direction and follow-up clause result.
Init ==
    /\ lhs \in Values
    /\ rhs \in Values
    /\ direction \in {-1, 1}
    /\ secondary \in {-1, 0, 1}
    /\ checked = FALSE

\* Evaluate the pair once. Keep the resulting state so checking can stop there.
Next ==
    /\ checked' = TRUE
    /\ UNCHANGED <<lhs, rhs, direction, secondary>>

\* Numeric order, strict filters and alias equality must agree with exact ranks.
ExactNumericComparison ==
    (checked /\ lhs \in Numbers /\ rhs \in Numbers) =>
        /\ NumberOrder(lhs, rhs) = Sign(lhs, rhs)
        /\ Greater(NumberOrder(lhs, rhs)) = (lhs > rhs)
        /\ AtMost(NumberOrder(lhs, rhs)) = (lhs <= rhs)
        /\ AliasEqual(lhs, rhs) = (lhs = rhs)

\* An empty MAX has a strictly smaller primary sort key than any number.
NullMaxOrder ==
    (checked /\ (lhs = Null \/ rhs = Null)) => AliasOrder(lhs, rhs) = Sign(lhs, rhs)

\* No choice of numeric bound admits an empty MAX under a range predicate.
NullMaxRange ==
    (checked /\ lhs = Null /\ rhs \in Numbers) =>
        \A orders \in RangeOrders : ~AliasRange(lhs, rhs, orders)

\* `_eq` (and thus `_neq`) distinguishes an empty MAX from every number, even 0.
NullMaxEquality ==
    (checked /\ (lhs = Null \/ rhs = Null)) => AliasEqual(lhs, rhs) = (lhs = rhs)

\* Sort takes the first non-tied clause, in its own direction.
ClausePrecedence ==
    checked => (IF Primary = 0 THEN SortOrder = secondary ELSE SortOrder = Primary)
=============================================================================
