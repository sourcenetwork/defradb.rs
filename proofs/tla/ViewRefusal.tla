--------------------------- MODULE ViewRefusal ---------------------------
\* A caller may still hold a namespace view when it commits a transaction.
\* Refusal must never lose the direct abort callbacks or return before they finish.
\* Dropping the last view later must not repeat the cleanup.
\* Rust: crates/engine/datastore/src/txn.rs BasicTxn::commit
EXTENDS Naturals                                                 \* Count callback executions.
CONSTANT Fault                                                  \* Inject a single ownership mistake.
VARIABLES phase, held, sync, async, commit, stored, result       \* The caller retains the direct callbacks, not the view.
vars == <<phase,held,sync,async,commit,stored,result>>           \* Observe counts even after the last view drops.
Init == /\ phase = "own" /\ held \in BOOLEAN                     \* One write and one direct callback of each kind are pending.
        /\ sync = 0 /\ async = 0 /\ commit = 0                   \* No outcome yet.
        /\ stored = FALSE /\ result = "pending"                  \* The staged write is not visible.
Decide == /\ phase = "own" /\ phase' = "wait"                  \* Ownership is refused exactly when a view remains.
          /\ async' = IF held /\ Fault # "lost" THEN 1 ELSE 0   \* The detached async callback must finish.
          /\ result' = IF held /\ Fault = "early" THEN "views" ELSE "pending" \* The caller must still be waiting during cleanup.
          /\ UNCHANGED <<held,sync,commit,stored>>               \* No success effects on this path.
Return == /\ phase = "wait" /\ phase' = "returned"              \* Return after both parts of cleanup.
          /\ sync' = IF held THEN 1 ELSE 0                      \* A sync marker runs only on refusal.
          /\ result' = IF held THEN "views" ELSE "ok"           \* Retain the original ownership error.
          /\ stored' = (~held \/ Fault = "write")                \* Only an accepted transaction publishes its write.
          /\ commit' = IF stored' THEN 1 ELSE 0                  \* A success marker follows a write.
          /\ UNCHANGED <<async,held>>                            \* No second execution of async work.
Release == /\ phase = "returned" /\ phase' = "done"            \* Drop any remaining view.
           /\ sync' = IF held /\ Fault = "double" THEN 2 ELSE sync \* The view no longer owns the detached list.
           /\ UNCHANGED <<async,commit,stored,held,result>>       \* Later release cannot affect the returned value.
Next == Decide \/ Return \/ Release                              \* Three steps for the single transaction.
\* The caller must observe the completed cleanup at return and still see it exactly once afterward.
INV_Cleanup == result # "pending" =>                            \* A pending call may still be cleaning up.
    /\ async = sync /\ sync = (IF held THEN 1 ELSE 0)            \* Await both abort markers only on refusal.
    /\ stored = ~held /\ commit = (IF held THEN 0 ELSE 1)        \* Only a successful write has success effects.
    /\ result = (IF held THEN "views" ELSE "ok")                \* Keep the original error.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
