---- MODULE PgMutationInputs ----
\* A second table can prevent a write even when the filter mentions only
\* the target. Model bridge/mod.rs parse_statement, shared by Describe
\* and execution, before a target-only operation can change a matching row.
CONSTANT Skip
\* Pick a parsed input and whether a client describes or runs it.
VARIABLES shape, request, stage, changed
\* The two single-table shapes are positive controls. Each extra shape
\* adds just one reason to refuse, so dropping any guard is observable.
Plain == {"update", "delete"}
Extra == {"from", "using", "updateJoin", "deleteJoin", "deleteList", "deleteTargets"}
\* Begin before translation with an untouched target and an empty other table.
Init == /\ shape \in Plain \cup Extra
        /\ request \in {"describe", "execute"}
        /\ stage = "parsed"
        /\ changed = FALSE
\* Either refuse the statement or hand out a plan that sees only the target.
\* Each red run lets one extra source slip past the shape check.
Check == /\ stage = "parsed"
         /\ stage' = IF shape \in Extra /\ shape # Skip THEN "refused" ELSE "planned"
         /\ UNCHANGED <<shape, request, changed>>
\* A plan can report fields or write the matching row. Describe never writes.
Use == /\ stage = "planned"
       /\ stage' = "done"
       /\ changed' = (request = "execute")
       /\ UNCHANGED <<shape, request>>
\* Stop changing state when the client has an answer.
Finish == /\ stage \in {"refused", "done"}
          /\ UNCHANGED <<shape, request, stage, changed>>
Next == Check \/ Use \/ Finish
\* Rejection must happen before a header or a write plan can escape.
INV_Input == (stage \in {"planned", "done"}) => shape \in Plain
\* Both ordinary forms must still run, and only those executions can write.
INV_Result == (stage \in {"refused", "done"}) =>
              /\ (stage = "done") = (shape \in Plain)
              /\ changed = (shape \in Plain /\ request = "execute")
====
