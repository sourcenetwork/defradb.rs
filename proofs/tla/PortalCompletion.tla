--------------------------- MODULE PortalCompletion ---------------------------
\* A PostgreSQL client executes a named portal twice.
\* A finished query must not emit another row or run a write twice.
\* An unfinished stream must still resume, and a fresh binding may run again.
\* Rust: crates/database/pg-compat/src/handler/protocol.rs
\* `on_execute`
EXTENDS Naturals                                              \* Count dispatches and rows emitted by each binding.
CONSTANT Fault                                                \* Change one rule per negative control.
VARIABLES phase, kind, fresh, stage, calls, rows, reply         \* Observe two Execute messages and an optional fresh Bind.
vars == <<phase, kind, fresh, stage, calls, rows, reply>>       \* Track the whole binding.
Init == /\ phase = "first" /\ stage = "initial"                \* The portal has just been bound.
        /\ kind \in {"read", "write", "page", "limited"}       \* Include command-only execution with a positive limit.
        /\ fresh \in BOOLEAN                                   \* The client may close and bind again.
        /\ calls = 0 /\ rows = 0 /\ reply = "pending"            \* No statement has run yet.
First == /\ phase = "first" /\ phase' = "again"               \* Execute the statement once.
         /\ UNCHANGED <<kind, fresh>> /\ calls' = 1             \* Every first Execute dispatches exactly once.
         /\ rows' = IF kind \in {"read", "page"} THEN 1 ELSE 0  \* A command without RETURNING emits no rows.
         /\ stage' = IF kind = "page" THEN (IF Fault = "stop" THEN "done" ELSE "paused") \* One row remains.
                     ELSE IF Fault = kind THEN "initial" ELSE "done" \* Never leave completed work runnable.
         /\ reply' = "first"                                   \* The first response is visible.
Again == /\ phase = "again" /\ phase' = "done"                \* Now ask for every remaining row.
         /\ UNCHANGED <<kind, fresh, stage>>                    \* Keep the earlier decision as evidence.
         /\ LET s == IF fresh /\ Fault # "rebind" THEN "initial" ELSE stage \* A new binding starts clean.
            IN /\ calls' = IF s = "initial" THEN calls + 1 ELSE calls \* Never re-dispatch on resume.
               /\ rows' = rows + (IF s = "done" THEN 0 ELSE IF s = "paused" THEN 1 \* Resume only the tail.
                                    ELSE CASE kind = "page" -> 2 [] kind = "read" -> 1 [] OTHER -> 0) \* Fresh runs return all rows.
               /\ reply' = IF s = "done" /\ Fault # "tag" THEN "noData" ELSE "complete" \* Distinguish terminal replies.
Next == First \/ Again                                         \* A second call follows a successful first one.
\* A repeated Execute resumes an unfinished page or reports NoData without repeating SQL.
INV_Once == phase = "done" =>                                   \* Observe the two replies together.
    /\ calls = (IF fresh THEN 2 ELSE 1)                         \* Only Bind enables a new dispatch.
    /\ rows = (CASE kind = "page" -> (IF fresh THEN 3 ELSE 2)   \* An existing stream cannot repeat the first row.
                 [] kind = "read" -> calls [] OTHER -> 0)       \* A command cannot emit duplicate rows.
    /\ reply = (IF fresh \/ kind = "page" THEN "complete" ELSE "noData") \* A finished name has no more data.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
