---------------------------- MODULE BlockPriority ----------------------------
EXTENDS Naturals

CONSTANTS Reserved, Mode

\* This model checks a single block priority and the writer's arithmetic, not
\* linked DAG validation or durability. Admission accepts Reserved - 1;
\* emitting a successor for that input would emit Reserved, so it has none.
Domain == 0..Reserved

VARIABLES operation, input, result
vars == <<operation, input, result>>

Init == /\ operation = "idle"
        /\ input = 0
        /\ result = {}

Check(p) ==
    /\ operation = "idle"
    /\ operation' = "check"
    /\ input' = p
    /\ result' = IF p = Reserved /\ Mode # "AcceptReserved" THEN {} ELSE {p}

Increment(p) ==
    /\ operation = "idle"
    /\ operation' = "increment"
    /\ input' = p
    /\ result' = IF p + 1 < Reserved \/ (Mode = "EmitReserved" /\ p + 1 = Reserved)
                  THEN {p + 1} ELSE {}

Next == \E p \in Domain : Check(p) \/ Increment(p)
Spec == Init /\ [][Next]_vars

INV_Check == operation = "check" =>
    result = (IF input < Reserved THEN {input} ELSE {})
INV_Increment == operation = "increment" =>
    result = (IF input + 1 < Reserved THEN {input + 1} ELSE {})
=============================================================================
