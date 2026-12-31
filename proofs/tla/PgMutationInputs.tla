---- MODULE PgMutationInputs ----
\* A second table can prevent a write even when the filter mentions only
\* the target. Model bridge/mod.rs parse_statement, shared by Describe
\* and execution, before a target-only operation can change a matching row.
CONSTANT Skip  \* A red run bypasses the guard for this shape. The green run skips none.
\* Pick a parsed input and whether a client describes or runs it.
VARIABLES shape, request, stage, changed
\* The two single-table shapes are positive controls. Each extra shape
\* adds just one reason to refuse, so dropping any guard is observable.
Plain == {"update", "delete"}  \* Only the target table is involved.
Extra == {"from", "using", "updateJoin", "deleteJoin", "deleteList", "deleteTargets"}  \* More input is required.
\* Begin before translation with an untouched target and an empty other table.
Init == /\ shape \in Plain \cup Extra  \* Try each kind of statement.
        /\ request \in {"describe", "execute"}  \* Ask for its columns or run it.
        /\ stage = "parsed"  \* The parser has returned the whole statement.
        /\ changed = FALSE  \* The row is still untouched.
\* Either refuse the statement or hand out a plan that sees only the target.
\* Each red run lets one extra source slip past the shape check.
Check == /\ stage = "parsed"  \* Check the input before making a plan.
         /\ stage' = IF shape \in Extra /\ shape # Skip THEN "refused" ELSE "planned"  \* Reject unsupported shapes.
         /\ UNCHANGED <<shape, request, changed>>  \* Planning cannot write.
\* A plan can report fields or write the matching row. Describe never writes.
Use == /\ stage = "planned"  \* Only an accepted plan may run.
       /\ stage' = "done"  \* The client gets its answer.
       /\ changed' = (request = "execute")  \* Only execution changes the row.
       /\ UNCHANGED <<shape, request>>  \* The input stays fixed.
\* Stop changing state when the client has an answer.
Finish == /\ stage \in {"refused", "done"}  \* An error is also a final answer.
          /\ UNCHANGED <<shape, request, stage, changed>>  \* Keep the result.
Next == Check \/ Use \/ Finish  \* Check the input, use an accepted plan or stay at the final answer.
\* Rejection must happen before a header or a write plan can escape.
INV_Input == (stage \in {"planned", "done"}) => shape \in Plain
\* Both ordinary forms must still run, and only those executions can write.
INV_Result == (stage \in {"refused", "done"}) =>  \* Check each final answer.
              /\ (stage = "done") = (shape \in Plain)  \* Exactly the supported shapes succeed.
              /\ changed = (shape \in Plain /\ request = "execute")  \* Refused statements never write.
====
