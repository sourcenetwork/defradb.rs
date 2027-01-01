---- MODULE AggregateMembership ----
\* A parent has an aggregate. Its flat alias membership filter either matches
\* exact values (including null), excludes them, or reports a malformed
\* condition. The filter may also name another alias beside the aggregate, and a
\* malformed condition there is an error too.
\* Rust: relation_aggregate.rs validate_alias_condition, evaluate_alias_condition, compute_relation_aggregates.
EXTENDS Integers, FiniteSets
\* Each switch plants one independently observable bug.
CONSTANTS HonorMembership, ExactNumbers, PropagateError, CheckSiblings
\* Two adjacent numeric classes must remain distinct; zero denotes null here.
Values == {0, 1, 2}
\* A request holds one value, an operand array or a malformed operand, and negation.
\* onSibling says the malformed condition is on the alias beside the aggregate.
VARIABLES value, members, malformed, onSibling, negated, answer
\* Every finite request shape is available at initialization.
\* Minus one means no parent row, distinct from a parent with a null aggregate.
Init == /\ value \in Values \cup {-1} /\ members \in SUBSET Values
        \* A condition can also have a scalar operand, a logical operator, an
        \* operator that does not exist, or not be an object at all.
        /\ malformed \in {"valid", "scalar", "logical", "unknown", "shape"}
        /\ onSibling \in BOOLEAN /\ negated \in BOOLEAN /\ answer = "pending"
\* Exact equality must not conflate adjacent large integer values.
Equal(a, b) == IF ExactNumbers THEN a = b ELSE (a = b \/ {a,b} = {1,2})
\* Search the array and complement only for negative membership.
Matched == \E member \in members : Equal(value, member)
\* A malformed operand is an error rather than a successful exclusion.
\* Without CheckSiblings only the aggregate's own condition is looked at.
Result == IF malformed # "valid" /\ (CheckSiblings \/ ~onSibling) THEN IF PropagateError THEN "error" ELSE "no"
          \* No parent survives an empty input, after validation.
          ELSE IF value = -1 THEN "no"
          ELSE IF ~HonorMembership THEN "yes"
          ELSE IF (IF negated THEN ~Matched ELSE Matched) THEN "yes" ELSE "no"
\* One response completes the request; subsequent steps stutter.
Next == /\ answer = "pending" /\ answer' = Result
        /\ UNCHANGED <<value, members, malformed, onSibling, negated>>
\* TLC checks both the request and its response.
Spec == Init /\ [][Next]_<<value, members, malformed, onSibling, negated, answer>>
\* Valid membership must use exact equality and correctly handle null and negation.
INV_Membership == (answer # "pending" /\ malformed = "valid" /\ value \in Values)
                 => answer = (IF (IF negated THEN value \notin members ELSE value \in members)
                              THEN "yes" ELSE "no")
\* Malformed conditions, on either alias, must remain errors at the query boundary.
INV_Error == (answer # "pending" /\ malformed # "valid") => answer = "error"
====
