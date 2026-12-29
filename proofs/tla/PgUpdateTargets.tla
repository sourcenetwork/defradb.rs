--------------------------- MODULE PgUpdateTargets ---------------------------
EXTENDS Naturals, Sequences
\* Rust: crates/database/pg-compat/src/bridge/dml.rs validate_assignment_targets, describe_target
\* Rust: crates/database/pg-compat/src/bridge/mod.rs translate_statement
\* The names are already parsed: quoting the same name adds no new identity.
CONSTANT Mode
VARIABLES targets, conflict, describe, seen, pos, result, writes
vars == <<targets, conflict, describe, seen, pos, result, writes>>
Names == {"qty", "Qty", "item"}
Init == /\ targets \in [1..2 -> Names] \cup [1..3 -> Names]
        /\ conflict \in BOOLEAN                 \* Two rows for the upsert batch.
        /\ describe \in BOOLEAN                 \* Both entry points check the same list.
        /\ seen = {} /\ pos = 1 /\ result = "checking" /\ writes = 0
Key == IF Mode = "Fold" /\ targets[pos] = "Qty" THEN "qty" ELSE targets[pos]
Batch == IF describe THEN 0 ELSE IF conflict THEN 2 ELSE 1
Skipped == (describe /\ Mode = "SkipDescribe") \/ (~describe /\ Mode = "SkipExecute")
Next == /\ result = "checking"
        /\ UNCHANGED <<targets, conflict, describe>>
        /\ IF pos > Len(targets) \/ Skipped
           THEN /\ result' = "accepted" /\ writes' = Batch
                /\ UNCHANGED <<pos, seen>>
           ELSE IF Key \in seen /\ ~(conflict /\ Mode = "SkipConflict")
                THEN /\ result' = "refused" /\ writes' = IF Mode = "Prefix" /\ conflict /\ ~describe THEN 1 ELSE 0
                     /\ UNCHANGED <<pos, seen>>
                ELSE /\ pos' = pos + 1 /\ seen' = seen \cup {Key}
                     /\ UNCHANGED <<result, writes>>
Unique == \A i,j \in DOMAIN targets : i # j => targets[i] # targets[j]
INV_Batch == IF result = "checking" THEN writes = 0
             ELSE IF Unique THEN result = "accepted" /\ writes = Batch
                  ELSE result = "refused" /\ writes = 0
Spec == Init /\ [][Next]_vars
=============================================================================
