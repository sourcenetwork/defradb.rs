--------------------------- MODULE ConcurrentIndex ---------------------------
\* A migration client asks the server to create an index concurrently.
\* The server must never accept that as a plain index or report success for an unsupported build.
\* An active transaction must fail and require rollback. A refusal must not register a name,
\* erase existing metadata or prevent a later ordinary request from using the name.
\* Rust: crates/database/pg-compat/src/handler/execute.rs execute_sql
EXTENDS Naturals                                              \* Count names in the index catalog.
CONSTANT Fault                                                \* Introduce one incorrect behavior per red run.
VARIABLES phase, session, reply, names, blocked                \* Observe one refusal followed by a regular request.
vars == <<phase, session, reply, names, blocked>>              \* Record both visible errors and the catalog.
Init == /\ phase = "start"                                    \* One ordinary index already exists.
        /\ session \in {"idle", "active", "failed"}          \* Try every transaction status.
        /\ reply = "pending" /\ names = {"old"}              \* The requested name is available.
        /\ blocked = FALSE                                    \* No follow-up query has run yet.
Refuse == /\ phase = "start" /\ phase' = "inspect"           \* Reject the concurrent request before recording it.
          /\ reply' = IF Fault = "accept" THEN "ok"          \* A silent downgrade looks like success.
                      ELSE IF session = "failed" /\ Fault # "failed" THEN "25P02" \* Earlier failure has priority.
                      ELSE IF session = "active" /\ Fault # "active" THEN "25001" \* The transaction blocks the build.
                      ELSE IF Fault = "idle" THEN "25001" ELSE "0A000" \* Outside a transaction the feature is unsupported.
          /\ names' = IF Fault = "record" THEN names \cup {"new"} ELSE names \* Avoid publishing any index on failure.
          /\ blocked' = (session # "idle" /\ Fault # "continue") \* Only rollback releases a failed transaction.
          /\ UNCHANGED session                               \* Keep the initial status for comparison.
Rollback == /\ phase = "inspect" /\ phase' = "retry"         \* End any open transaction and inspect the catalog.
            /\ names' = IF Fault = "erase" THEN {} ELSE names \* Existing names must survive rollback.
            /\ UNCHANGED <<session, reply, blocked>>           \* Keep the observed responses.
Retry == /\ phase = "retry" /\ phase' = "done"               \* Run an ordinary index request with the same name.
         /\ names' = IF Fault = "reuse" THEN names ELSE names \cup {"new"} \* Now the new name belongs in the catalog.
         /\ UNCHANGED <<session, reply, blocked>>              \* The refusal remains available for inspection.
Next == Refuse \/ Rollback \/ Retry                             \* Execute the three steps in order.
\* Each refusal has the right cause, preserves all prior names and leaves the refused name free.
INV_Index == /\ phase # "start" =>                           \* Compare the result with the original transaction status.
                  /\ reply = CASE session = "idle" -> "0A000" \* An idle client sees unsupported functionality.
                               [] session = "active" -> "25001" \* A transaction sees its own restriction.
                               [] OTHER -> "25P02"            \* A prior failure remains in force.
                  /\ blocked = (session # "idle")             \* No work proceeds in a failed transaction.
             /\ names = IF phase = "done" THEN {"old", "new"} ELSE {"old"} \* Only the ordinary request adds a name.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
