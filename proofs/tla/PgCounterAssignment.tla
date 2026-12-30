-------------------------- MODULE PgCounterAssignment --------------------------
\* A score of five is a counter. Sending SET score = 3 as a native write
\* would add three instead of replacing five. Refuse the whole statement,
\* including an earlier ordinary field and any new row ahead of a conflict.
\* Another client can replace the table after BEGIN. Only after ROLLBACK
\* does the same SQL see the new register and set its score to three.
\* Rust: crates/database/pg-compat/src/handler/execute.rs set_assignments, assignment_types
\* Rust: crates/database/pg-compat/src/handler/mod.rs session_collections
CONSTANT Mode \* A negative run breaks one guard or one atomicity rule.
VARIABLES snapshot, live, conflict, mixed, stage, result, score, other, inserted \* One session and the public schema.
vars == <<snapshot, live, conflict, mixed, stage, result, score, other, inserted>> \* All state for one trace.
Init == /\ snapshot \in {"register", "pcounter", "pncounter"} \* The column captured at BEGIN.
        /\ live = snapshot \* The current catalog agrees until another client replaces the table.
        /\ conflict \in BOOLEAN /\ mixed \in BOOLEAN \* Try UPDATE or upsert, alone or after another assignment.
        /\ stage = "transaction" /\ result = "pending" \* The statement has not run.
        /\ score = 5 /\ other = 5 /\ inserted = FALSE \* Original values and no new row.
Replace == /\ stage = "transaction" /\ live = snapshot /\ snapshot # "register" \* Change the public schema once.
           /\ ~conflict /\ ~mixed \* The wire test retries a simple UPDATE.
           /\ live' = "register" \* The other client replaces the counter with a normal integer.
           /\ UNCHANGED <<snapshot, conflict, mixed, stage, result, score, other, inserted>> \* BEGIN still owns the old view.
Target == IF stage = "transaction" THEN snapshot ELSE live \* Where dispatch would actually write.
Checked == IF Mode = "Live" THEN live ELSE Target \* Only the broken guard consults the new catalog early.
Bypass == (Mode = "Update" /\ ~conflict) \/ (Mode = "Upsert" /\ conflict) \* Skip one SQL entry point.
          \/ (Mode = "Positive" /\ Checked = "pcounter") \* Accept a positive-only counter.
          \/ (Mode = "Signed" /\ Checked = "pncounter") \* Accept a signed counter.
Run == Checked = "register" \/ Bypass \* Validate all targets before dispatching anything.
Assign == /\ result = "pending" /\ (Mode # "Stuck" \/ Run) \* A refusal must also produce a response.
          /\ result' = IF Run THEN "ok" ELSE "refused" \* Never send a counter increment for SQL SET.
          /\ score' = IF Run THEN (IF Target = "register" THEN 3 ELSE 8) ELSE score \* Replace or accidentally increment.
          /\ other' = IF mixed /\ (Run \/ Mode = "Partial") THEN 7 ELSE other \* Guard the whole SET list.
          /\ inserted' = (conflict /\ (Run \/ Mode = "Partial")) \* Guard the first row of the batch too.
          /\ UNCHANGED <<snapshot, live, conflict, mixed, stage>> \* The reply belongs to the same schema context.
Retry == /\ stage = "transaction" /\ live # snapshot /\ result = "refused" \* The old transaction refused SET.
         /\ stage' = "autocommit" /\ result' = "pending" \* Roll back and repeat the statement outside the transaction.
         /\ score' = 5 \* Seed the replacement register with a new row, just as in the wire test.
         /\ UNCHANGED <<snapshot, live, conflict, mixed, other, inserted>> \* Do not rewrite the historical snapshot.
Next == Replace \/ Assign \/ Retry \* A statement may also execute without a catalog change.
INV_Set == IF result = "pending" THEN ENABLED Assign \* No input may leave the listener hanging.
           ELSE IF stage = "autocommit" \/ snapshot = "register" THEN \* The retry sees the replacement, not the old counter.
                result = "ok" /\ score = 3 /\ inserted = conflict \* An ordinary assignment replaces the score.
                /\ other = (IF mixed THEN 7 ELSE 5) \* Apply exactly the requested sibling assignments.
           ELSE result = "refused" /\ score = 5 /\ other = 5 /\ ~inserted \* Every rejected batch is untouched.
Spec == Init /\ [][Next]_vars \* Start after BEGIN and allow the client to stop at a reply.
================================================================================
