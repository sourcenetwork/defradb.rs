--------------------------- MODULE PortalSync ---------------------------
\* A PostgreSQL client pauses a named portal after one row and sends Sync.
\* An open transaction must keep the next row and the write count together.
\* After Close or transaction end, Execute must never return an old row.
\* Rust: crates/database/pg-compat/src/wire/process.rs
\* `dispatch`
EXTENDS Naturals                                               \* Use two rows to distinguish resuming from restarting.
CONSTANT Fault                                                 \* Change one lifetime rule in each negative run.
VARIABLES phase, event, nextRow, count                          \* Track the unread value and affected-row count.
vars == <<phase, event, nextRow, count>>                        \* Each step accounts for the entire binding.
Init == /\ phase = "pause"                                      \* The client already consumed row 10.
        /\ event \in {"open", "idle", "close", "commit", "rollback"} \* The next message keeps or releases the binding.
        /\ nextRow = 20 /\ count = 1                            \* One row remains and one has been returned.
Keep == IF event = "open" THEN Fault # "drop" ELSE Fault = event \* Only an explicit live transaction survives Sync.
Boundary == /\ phase = "pause" /\ phase' = "resume"            \* Apply the client action before the next Execute.
            /\ UNCHANGED event                                 \* Keep the chosen action visible.
            /\ nextRow' = IF Keep THEN (IF Fault = "restart" THEN 10 ELSE nextRow) ELSE 0 \* Zero means no binding.
            /\ count' = IF Keep /\ Fault # "reset" THEN count ELSE 0 \* Counts live exactly as long as the page.
Resume == /\ phase = "resume" /\ phase' = "done"               \* The client asks for all remaining rows.
          /\ UNCHANGED <<event, nextRow>>                       \* Record the first row the client sees, or zero for refusal.
          /\ count' = IF nextRow = 0 THEN count ELSE count + 1   \* Count the returned row only on success.
Next == Boundary \/ Resume                                      \* A boundary must precede the second Execute.
\* Only an open transaction can return 20, and its final write tag must include both rows.
INV_Resume == phase = "done" =>                                 \* Observe the second reply.
    IF event = "open" THEN nextRow = 20 /\ count = 2 ELSE nextRow = 0 /\ count = 0 \* No rows or counters survive closure.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
