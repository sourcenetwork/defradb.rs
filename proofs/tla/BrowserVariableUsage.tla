------------------------ MODULE BrowserVariableUsage ------------------------
\* A declaration belongs to one operation. Its argument and directive references
\* count even when execution skips them or selects a different operation.
\* Rust: crates/engine/query/src/runner/introspection_disabled/variable_usage.rs check.
\* Each switch removes a different part of static variable checking.
CONSTANTS CheckOtherOperations, CountSkipped, FollowSpreads, IsolateOperations
\* Two operations each declare x; operation one is selected.
VARIABLES direct, skipped, fragment, source, undeclared, duplicate, phase
\* These guards check every reference and all declaration names.
CheckDeclared == TRUE
CheckUnique == TRUE
\* A red configuration replaces one guard with this disabled setting.
Off == FALSE
\* Track the complete validation state across the selection boundary.
vars == <<direct, skipped, fragment, source, undeclared, duplicate, phase>>
\* Report whether operation i has a direct or reachable reference of its own.
Used(i) == direct[i] \/ skipped[i] \/ (fragment /\ source[i])
\* The two operations can have independent references and share a fragment.
Init == /\ direct \in [{1, 2} -> BOOLEAN]
        /\ skipped \in [{1, 2} -> BOOLEAN]
        /\ fragment \in BOOLEAN \* A fragment may refer to x.
        /\ source \in [{1, 2} -> BOOLEAN] \* A spread may reach that fragment.
        /\ undeclared \in [{1, 2} -> BOOLEAN] \* A reference may lack a declaration.
        /\ duplicate \in [{1, 2} -> BOOLEAN] \* A name may be declared twice.
        /\ phase = "checking" \* Neither operation has run.
\* Summarize what the validator counts for each operation.
Counted(i) == direct[i] \/ (CountSkipped /\ skipped[i])
              \/ (FollowSpreads /\ fragment /\ source[i])
\* A faulty shared set can mistake the other operation's reference for this one's.
Accepts(i) == /\ Counted(i) \/ (~IsolateOperations /\ \E j \in {1, 2} : Counted(j))
              /\ (CheckDeclared => ~undeclared[i])
              /\ (CheckUnique => ~duplicate[i])
\* Select an operation only after checking all required declarations.
Check == /\ phase = "checking"
         /\ phase' = IF Accepts(1) /\ (~CheckOtherOperations \/ Accepts(2))
                     THEN "selecting" ELSE "rejected"
         /\ UNCHANGED <<direct, skipped, fragment, source, undeclared, duplicate>>
\* The validator may pause without changing the request.
Spec == Init /\ [][Check]_vars
\* Selection cannot hide an unused declaration.
INV_AllUsed == phase = "selecting" => (Used(1) /\ Used(2))
\* Counting fragment and skipped references must not falsely reject a request.
INV_NoFalseRefusal == phase = "rejected" =>
    ~(\A i \in {1, 2} : Used(i) /\ ~undeclared[i] /\ ~duplicate[i])
\* No operation reaches selection with an undeclared reference.
INV_Declared == phase = "selecting" => \A i \in {1, 2} : ~undeclared[i]
\* No operation reaches default collection with duplicate declarations.
INV_Unique == phase = "selecting" => \A i \in {1, 2} : ~duplicate[i]
=============================================================================
