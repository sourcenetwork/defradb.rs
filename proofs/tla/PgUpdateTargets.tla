--------------------------- MODULE PgUpdateTargets ---------------------------
\* A client asks the bridge to check a statement (Describe) or run it (Execute).
\* Imagine SET qty = 1, item = 2, qty = 3. Which value should win? Neither.
\* Both doors must refuse the repeated name before the first row can change,
\* even if the client skips Describe and the first insert has no conflict.
EXTENDS Naturals, Sequences  \* Count the names and read them in order.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs validate_assignment_targets, describe_target
\* Rust: crates/database/pg-compat/src/bridge/mod.rs translate_statement
CONSTANT Mode  \* Exact follows the bridge. Each red run changes one rule.
VARIABLES targets, conflict, describe,  \* The names, statement kind and door.
          seen, pos, result, writes     \* Names checked, next position, decision and rows sent.
vars == <<targets, conflict, describe, seen, pos, result, writes>>  \* A snapshot.
Names == {"qty", "Qty", "item"}  \* SQL quotes are already gone. Case still matters.

\* Try adjacent repeats and repeats with another name in between.
Init == /\ targets \in [1..2 -> Names] \cup [1..3 -> Names]  \* All lists of length two or three.
        /\ conflict \in BOOLEAN  \* Plain UPDATE or ON CONFLICT DO UPDATE.
        /\ describe \in BOOLEAN  \* Ask for metadata or go straight to execution.
        /\ seen = {} /\ pos = 1  \* Start at the first name with an empty notebook.
        /\ result = "checking" /\ writes = 0  \* No decision or writes yet.

\* The Fold bug mistakes Qty for qty. Normally we copy the name exactly.
Key == IF Mode = "Fold" /\ targets[pos] = "Qty" THEN "qty" ELSE targets[pos]
\* Describe sends nothing. Model an UPDATE of one row or a two-row upsert.
Batch == IF describe THEN 0 ELSE IF conflict THEN 2 ELSE 1
\* A broken door can let the request through without looking at any name.
Skipped == (describe /\ Mode = "SkipDescribe") \/ (~describe /\ Mode = "SkipExecute")

\* One step checks one name or makes the final decision. A prime means "after this step".
Next == /\ result = "checking"  \* Stop after either decision.
        /\ UNCHANGED <<targets, conflict, describe>>  \* Keep the same request.
        /\ IF pos > Len(targets) \/ Skipped  \* Finished the list, or wrongly skipped it?
           THEN /\ result' = "accepted" /\ writes' = Batch  \* Release the entire batch.
                /\ UNCHANGED <<pos, seen>>  \* No more names to record.
           ELSE IF Key \in seen /\ ~(conflict /\ Mode = "SkipConflict")  \* Found a repeat?
                THEN /\ result' = "refused"  \* The whole SET list is invalid.
                     /\ writes' = IF Mode = "Prefix" /\ conflict /\ ~describe THEN 1 ELSE 0  \* Only the bug leaks row one.
                     /\ UNCHANGED <<pos, seen>>  \* Stop at the offending name.
                ELSE /\ pos' = pos + 1 /\ seen' = seen \cup {Key}  \* Note this name and move on.
                     /\ UNCHANGED <<result, writes>>  \* Still checking. Send nothing.

\* Check the answer independently: compare every pair of different positions,
\* using the client's actual names, never the scanner's Key or notebook.
Unique == \A i,j \in DOMAIN targets : i # j => targets[i] # targets[j]
\* TLC checks these three promises at every step, not just at the end.
INV_Batch == IF result = "checking" THEN writes = 0  \* No early writes.
             ELSE IF Unique THEN result = "accepted" /\ writes = Batch  \* A valid request gets through.
                  ELSE result = "refused" /\ writes = 0  \* A repeat stops even the first row.
Spec == Init /\ [][Next]_vars  \* Start with each request and follow the scanner's steps.
=============================================================================
