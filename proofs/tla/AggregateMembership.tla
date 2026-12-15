---- MODULE AggregateMembership ----
\* A parent has an aggregate. Its flat alias membership filter either matches
\* exact values (including null), excludes them, or reports a malformed array.
\* Rust: relation_aggregate.rs evaluate_alias_condition, compute_relation_aggregates.
EXTENDS Integers, FiniteSets
\* Each switch plants one independently observable bug.
CONSTANTS HonorMembership, ExactNumbers, PropagateError
\* Two adjacent numeric classes must remain distinct; zero denotes null here.
Values == {0, 1, 2}
\* A request holds one value, an operand array or a malformed operand, and negation.
VARIABLES value, members, malformed, negated, answer
\* Every finite request shape is available at initialization.
Init == /\ value \in Values /\ members \in SUBSET Values
        /\ malformed \in BOOLEAN /\ negated \in BOOLEAN /\ answer = "pending"
\* Exact equality must not conflate adjacent large integer values.
Equal(a, b) == IF ExactNumbers THEN a = b ELSE (a = b \/ {a,b} = {1,2})
\* Search the array and complement only for negative membership.
Matched == \E member \in members : Equal(value, member)
\* A malformed operand is an error rather than a successful exclusion.
Result == IF malformed THEN IF PropagateError THEN "error" ELSE "no"
          ELSE IF ~HonorMembership THEN "yes"
          ELSE IF (IF negated THEN ~Matched ELSE Matched) THEN "yes" ELSE "no"
\* One response completes the request; subsequent steps stutter.
Next == /\ answer = "pending" /\ answer' = Result
        /\ UNCHANGED <<value, members, malformed, negated>>
\* TLC checks both the request and its response.
Spec == Init /\ [][Next]_<<value, members, malformed, negated, answer>>
\* Valid membership must use exact equality and correctly handle null and negation.
INV_Membership == (answer # "pending" /\ ~malformed)
                 => answer = (IF (IF negated THEN value \notin members ELSE value \in members)
                              THEN "yes" ELSE "no")
\* Malformed operands must remain errors at the query boundary.
INV_Error == (answer # "pending" /\ malformed) => answer = "error"
====
