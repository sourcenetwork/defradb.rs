-------------------------- MODULE PgCounterAssignment --------------------------
\* Rust: crates/database/pg-compat/src/handler/execute.rs set_assignments, assignment_types
\* Rust: crates/database/pg-compat/src/handler/mod.rs session_collections
\* A SET list can contain a register followed by a counter. For an upsert,
\* a fresh row could also be written before finding the conflicting row.
CONSTANT Mode
VARIABLES kind, replaced, conflict, mixed, result, score, other, inserted
vars == <<kind, replaced, conflict, mixed, result, score, other, inserted>>
Init == /\ kind \in {"register", "pcounter", "pncounter"} \* Kind visible to this statement.
        /\ replaced \in BOOLEAN \* A concurrent client may install a register after BEGIN.
        /\ conflict \in BOOLEAN /\ mixed \in BOOLEAN
        /\ result = "pending" /\ score = 5 /\ other = 5 /\ inserted = FALSE
Bypass == (Mode = "Update" /\ ~conflict) \/ (Mode = "Upsert" /\ conflict)
          \/ (Mode = "Positive" /\ kind = "pcounter")
          \/ (Mode = "Signed" /\ kind = "pncounter")
          \/ (Mode = "Live" /\ replaced) \* Wrongly use the replacement instead of the snapshot.
Run == kind = "register" \/ Bypass
Next == /\ result = "pending" /\ UNCHANGED <<kind, replaced, conflict, mixed>>
        /\ (Mode # "Stuck" \/ Run) \* A missing refusal is not a successful check.
        /\ result' = IF Run THEN "ok" ELSE "refused"
        /\ score' = IF Run THEN (IF kind = "register" THEN 3 ELSE 8) ELSE score
        /\ other' = IF mixed /\ (Run \/ Mode = "Partial") THEN 7 ELSE other
        /\ inserted' = (conflict /\ (Run \/ Mode = "Partial"))
\* Every input must have a response, even when no batch may be sent.
INV_Set == IF result = "pending" THEN ENABLED Next
           ELSE IF kind = "register" THEN result = "ok" /\ score = 3 /\ inserted = conflict
                                        /\ other = (IF mixed THEN 7 ELSE 5)
           ELSE result = "refused" /\ score = 5 /\ other = 5 /\ ~inserted
Spec == Init /\ [][Next]_vars
================================================================================
