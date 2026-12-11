------------------------ MODULE BrowserVariableUsage ------------------------
\* A declaration belongs to one operation. Its argument and directive references
\* count even when execution skips them or selects a different operation.
\* Rust: crates/engine/query/src/runner/introspection_disabled/variable_usage.rs check.
\* Each switch removes a different part of static variable checking.
CONSTANTS CheckOtherOperations, CountSkipped, FollowSpreads, IsolateOperations
\* Two operations each declare x; operation one is selected.
VARIABLES direct, skipped, fragment, source, phase
\* Report whether operation i has a direct or reachable reference of its own.
Used(i) == direct[i] \/ skipped[i] \/ (fragment /\ source[i])
\* The two operations can have independent references and share a fragment.
Init == /\ direct \in [{1, 2} -> BOOLEAN]
        /\ skipped \in [{1, 2} -> BOOLEAN]
        /\ fragment \in BOOLEAN \* A fragment may refer to x.
        /\ source \in [{1, 2} -> BOOLEAN] \* A spread may reach that fragment.
        /\ phase = "checking" \* Neither operation has run.
\* Summarize what the validator counts for each operation.
Counted(i) == direct[i] \/ (CountSkipped /\ skipped[i])
              \/ (FollowSpreads /\ fragment /\ source[i])
\* A faulty shared set can mistake the other operation's reference for this one's.
Accepts(i) == Counted(i) \/ (~IsolateOperations /\ \E j \in {1, 2} : Counted(j))
\* Select an operation only after checking all required declarations.
Check == /\ phase = "checking"
         /\ phase' = IF Accepts(1) /\ (~CheckOtherOperations \/ Accepts(2))
                     THEN "selecting" ELSE "rejected"
         /\ UNCHANGED <<direct, skipped, fragment, source>>
\* The validator may pause without changing the request.
Spec == Init /\ [][Check]_<<direct, skipped, fragment, source, phase>>
\* Selection cannot hide an unused declaration.
INV_AllUsed == phase = "selecting" => (Used(1) /\ Used(2))
\* Counting fragment and skipped references must not falsely reject a request.
INV_NoFalseRefusal == phase = "rejected" => ~(Used(1) /\ Used(2))
=============================================================================
