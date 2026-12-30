--------------------------- MODULE PgMissingPortal ---------------------------
\* A PostgreSQL driver describes a missing statement or portal, or executes a closed portal.
\* The server must never give a portal the statement code or a statement the cursor code.
\* The error must never prevent Sync from returning to an existing statement.
\* Rust: crates/database/pg-compat/src/wire/process.rs report
CONSTANT Fault                                                     \* Each fault breaks one visible reply.
VARIABLES phase, request, code, usable                              \* Observe one failure and the next statement after Sync.
vars == <<phase, request, code, usable>>                             \* Keep both observations with the failed request.
Init == /\ phase = "start"                                         \* A valid statement exists before the failed lookup.
        /\ request \in {"statement", "portal", "executeClosed"}     \* Describe either kind or execute a closed cursor.
        /\ code = "none" /\ usable = TRUE                           \* No error has been sent yet.
Next == /\ UNCHANGED request                                       \* Remember which lookup failed.
        /\ \/ /\ phase = "start" /\ phase' = "sync"                 \* Send an error, then wait for Sync.
              /\ usable' = FALSE                                   \* Normal work must wait during recovery.
              /\ code' = IF request = "statement"                  \* Select the code by object kind, not by message tag.
                         THEN IF Fault = "statement" THEN "34000" ELSE "26000" \* A statement has its own code.
                         ELSE IF Fault = "portal" THEN "26000" ELSE "34000" \* Both portal operations agree.
           \/ /\ phase = "sync" /\ phase' = "done"                  \* The driver sends Sync and describes the live statement.
              /\ UNCHANGED code                                    \* Recovery cannot change the earlier reply.
              /\ usable' = (Fault # "recovery")                    \* The live statement should still describe successfully.
\* Both the error field and the next successful Describe are visible on the wire.
INV_ErrorTarget == phase = "done" =>                               \* Check after the recovery exchange.
    usable /\ code = (IF request = "statement" THEN "26000" ELSE "34000") \* The target alone determines the code.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
