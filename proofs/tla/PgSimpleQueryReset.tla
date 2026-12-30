--------------------------- MODULE PgSimpleQueryReset ---------------------------
\* A PostgreSQL driver switches between a simple Query and a prepared statement.
\* The accepted Query must never leave the old unnamed statement available, even on empty input or error.
\* It must never discard a named statement or prevent a fresh unnamed Parse after Sync.
\* Rust: crates/database/pg-compat/src/wire/process.rs dispatch
CONSTANT Fault                                                      \* Break one observable transition per red run.
VARIABLES phase, outcome, named, slot, reply                          \* Keep both statement values and the Bind response.
vars == <<phase, outcome, named, slot, reply>>                        \* Observe the old and new values across a protocol switch.
Init == /\ phase = "start"                                          \* The driver has parsed both statements.
        /\ outcome \in {"ok", "empty", "failed"}                    \* A simple query can finish in three ways.
        /\ named = "live" /\ slot = "old" /\ reply = "none"         \* Both names resolve at first.
Next == /\ UNCHANGED outcome                                        \* Keep this query's outcome fixed throughout.
        /\ \/ /\ phase = "start" /\ phase' = "bind"                  \* Accept one simple Query.
              /\ slot' = IF Fault = outcome THEN "old" ELSE "clear" \* Even empty or erroneous SQL removes the old statement.
              /\ named' = IF Fault = "named" THEN "clear" ELSE named \* The named statement must survive.
              /\ UNCHANGED reply                                    \* No Bind yet.
           \/ /\ phase = "bind" /\ phase' = "sync"                   \* Try to bind the unnamed slot.
              /\ reply' = IF slot = "clear" THEN "26000" ELSE "bound" \* A missing statement cannot produce BindComplete.
              /\ UNCHANGED <<named, slot>>                           \* No statement is created by Bind.
           \/ /\ phase = "sync" /\ phase' = "done"                   \* Recover, use the named query and reparse the unnamed one.
              /\ slot' = IF Fault = "fresh" THEN slot ELSE "new"     \* The new statement is now usable.
              /\ UNCHANGED <<named, reply>>                          \* Remember the earlier Bind and the live name.
\* All outcomes have the same slot lifetime and allow a new unnamed statement.
INV_QueryReset == phase = "done" =>                                 \* Examine the full exchange.
    reply = "26000" /\ named = "live" /\ slot = "new"               \* No stale Bind, lost named query or failed replacement.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
