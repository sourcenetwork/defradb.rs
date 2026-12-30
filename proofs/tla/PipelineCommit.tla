------------------------- MODULE PipelineCommit -------------------------
\* A PostgreSQL client sends writes before Sync while another connection reads the same table.
\* The writer must never lose sight of its own rows or expose any of them to another client at Flush.
\* Sync must never publish a failed group, lose a successful group or take ownership away from an explicit transaction.
\* A disconnect before Sync must never commit a staged write.
\* Rust: crates/database/pg-compat/src/handler/execute.rs
\* `execute_statement`, `execute_sql`, `commit_pipeline`
\* Rust: crates/database/pg-compat/src/handler/mod.rs
\* `take_transaction`, `abandon_open_txn`
\* Rust: crates/database/pg-compat/src/handler/protocol.rs
\* `on_sync`
\* Rust: crates/database/pg-compat/src/wire/process.rs
\* `run`, `dispatch`
EXTENDS Naturals                                         \* Count newly written notes.
CONSTANT Mode                                            \* Break one rule per RED.
VARIABLES phase, owner, finish, n, pending, other, writer  \* Stage and observe the two connections.
vars == <<phase,owner,finish,n,pending,other,writer>>      \* All changing observations.
Init == /\ phase="write" /\ n \in {1,2}                  \* Execute one or two successful inserts.
        /\ owner \in {"implicit","commit","rollback"}    \* An explicit block may end either way.
        /\ finish \in {"sync","portal","sql","close"}    \* Errors precede recovery Sync; close has none.
        /\ pending=0 /\ other=0 /\ writer=0               \* Start from an empty table.
Write == /\ phase="write" /\ phase'="flush"              \* Report the command without committing it.
         /\ pending'=IF Mode="Last" THEN 1 ELSE n         \* All writes need the same transaction.
         /\ other'=IF Mode="Eager" THEN n ELSE 0          \* A second connection cannot see them yet.
         /\ UNCHANGED <<owner,finish,n,writer>>           \* No reader on the first connection yet.
Flush == /\ phase="flush" /\ phase'="boundary"           \* Deliver replies and observe both clients.
         /\ writer'=IF Mode="Blind" THEN 0 ELSE pending  \* Read through the writer's handle.
         /\ other'=IF Mode="Flush" THEN pending ELSE other \* Flush does not end a transaction.
         /\ UNCHANGED <<owner,finish,n,pending>>          \* No further writes.
Keep == owner#"implicit" /\ finish#"close"               \* Even a failed explicit block awaits its owner.
Accept == finish="sync" \/ (Mode="Portal" /\ finish="portal") \* A missing portal is an error.
                      \/ (Mode="Sql" /\ finish="sql")    \* A statement can fail after an earlier success.
                      \/ (Mode="Close" /\ finish="close") \* A disconnect is not a Sync.
Boundary == /\ phase="boundary" /\ phase'="reply"         \* Process Sync or drop the connection.
            /\ pending'=IF Keep /\ Mode#"Steal" THEN pending ELSE 0 \* Only explicit handles can survive.
            /\ other'=IF Accept /\ ~Keep /\ Mode#"Drop" THEN pending ELSE 0 \* Publish the entire group or nothing.
            /\ UNCHANGED <<owner,finish,n,writer>>        \* Retain the history for the final check.
End == /\ phase="reply" /\ phase'="done"                 \* If needed, the owner now ends the block.
       /\ other'=IF Keep /\ owner="commit" /\ finish="sync" THEN pending ELSE other \* Failed COMMIT rolls back.
       /\ pending'=0 /\ UNCHANGED <<owner,finish,n,writer>> \* No leaked transaction.
Next == Write \/ Flush \/ Boundary \/ End                    \* Visit each checkpoint once.
\* Check both visibility and who still owns the transaction at each boundary.
INV_Group == /\ (phase \in {"flush","boundary"} => other=0) \* A completed insert is not committed yet.
             /\ (phase="boundary" => writer=n)            \* Reads include all prior writes.
             /\ (phase="reply" => pending=(IF Keep THEN n ELSE 0)) \* Only the explicit owner retains the handle.
             /\ (phase="reply" => other=(IF owner="implicit" /\ finish="sync" THEN n ELSE 0)) \* Error recovery publishes nothing.
             /\ (phase="done" => pending=0 /\ other=(IF owner#"rollback" /\ finish="sync" THEN n ELSE 0)) \* The final observer sees exactly the committed rows.
Spec == Init /\ [][Next]_vars                            \* Start empty, then take protocol steps or stutter.
================================================================================
