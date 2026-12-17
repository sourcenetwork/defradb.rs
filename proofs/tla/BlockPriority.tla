---------------------------- MODULE BlockPriority ----------------------------
EXTENDS Naturals

CONSTANTS Reserved, Mode

\* Check one priority at merge or pushed-head admission and the writer's
\* arithmetic, not linked DAG validation or durability. Admission accepts Reserved - 1;
\* emitting a successor for that input would emit Reserved, so it has none.
Domain == 0..Reserved

VARIABLES operation, input, result, stored
vars == <<operation, input, result, stored>>

Init == /\ operation = "idle"
        /\ input = 0
        /\ result = {}
        /\ stored = FALSE

Admit(p) == IF p = Reserved /\ Mode # "AcceptReserved" THEN {} ELSE {p}

Check(p) ==
    /\ operation = "idle"
    /\ operation' = "check"
    /\ input' = p
    /\ result' = Admit(p)
    /\ UNCHANGED stored

\* process_block_inner: a CID-verified, not-yet-merged head, with capacity
\* and a working store. A nonempty result passes to DAG processing, not an
\* ack. StoreFirst still refuses the head, but only after writing its bytes.
Push(p) ==
    /\ operation = "idle"
    /\ operation' = "push"
    /\ input' = p
    /\ result' = Admit(p)
    /\ stored' = (Mode = "StoreFirst" \/ result' # {})

Increment(p) ==
    /\ operation = "idle"
    /\ operation' = "increment"
    /\ input' = p
    /\ result' = IF p + 1 < Reserved \/ (Mode = "EmitReserved" /\ p + 1 = Reserved)
                  THEN {p + 1} ELSE {}
    /\ UNCHANGED stored

Next == \E p \in Domain : Check(p) \/ Increment(p) \/ Push(p)
Spec == Init /\ [][Next]_vars

INV_Check == operation = "check" =>
    result = (IF input < Reserved THEN {input} ELSE {})
INV_Increment == operation = "increment" =>
    result = (IF input + 1 < Reserved THEN {input + 1} ELSE {})
INV_PushBeforeStorage == operation = "push" =>
    /\ stored = (input < Reserved)
    /\ result = (IF input < Reserved THEN {input} ELSE {})
=============================================================================
