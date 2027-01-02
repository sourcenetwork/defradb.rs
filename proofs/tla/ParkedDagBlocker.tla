\* The story, in plain words.
\*
\* One document waits because another is storing a block the two share.
\* The wait is held on the document's pending entry as a storage blocker
\* (`blocker`), and `waits` remembers the block it was last told to wait for.
\*
\* The retry clock looks which waits are over and then clears them, in two
\* steps that are not one:
\*   * Collect: the clock first looks which waits are over - the blocker is
\*     no longer being stored by anyone - and remembers that blocker in
\*     `seen`;
\*   * Clear: the clock then clears the waits it found over, by comparing the
\*     entry's current blocker with the one it saw.
\* In between the two steps the document can be told to wait for a second
\* block (Repark): a second block starts being stored and the entry's blocker
\* becomes that one. The clear must leave that newer wait alone, or the
\* document is tried while the second block is still being stored.
\*
\* What must never happen:
\*   - a document is due to retry (its blocker cleared) while the block it was
\*     last told to wait for is still being stored - INV_NoRetryWhileBlocked;
\*   - a wait never ends - EveryWaitEnds.
\*
\* Code: crates/database/p2p/src/sync/manager/process/pending_dag.rs
\* SyncManager::defer_pending_dag_for_storage (Repark),
\* SyncManager::due_pending_dag_retries (Collect) and
\* SyncManager::clear_released_storage_blockers (Clear). This model leaves out
\* the pending record table, which ParkedDagWake.tla has: it models only the
\* blocker on an entry that is already recorded there.
------------------------- MODULE ParkedDagBlocker ------------------------- \* The module's name.
CONSTANT Bug \* "none" in GREEN; RED plants one bug by naming it here.
ASSUME Bug \in {"none", "clearsAny", "collectsActive"} \* Only the bugs the configs name exist.
Blocks == {"x", "y"} \* The two blocks the two documents share.
VARIABLES active, blocker, seen, waits \* The whole state of the model.
vars == <<active, blocker, seen, waits>> \* The tuple stuttering is checked on.
Init == /\ active = Blocks \* Both blocks start out being stored.
        /\ blocker = "x" \* The document waits for block "x".
        /\ seen = "none" \* The retry clock has not looked yet.
        /\ waits = "x" \* The block the document was last told to wait for.
Finish(b) == /\ b \in active \* Only a block being stored can finish being stored.
             /\ active' = active \ {b} \* The block is stored, so nobody is storing it now.
             /\ UNCHANGED <<blocker, seen, waits>> \* Finishing a block changes no wait.
Repark(b) == /\ b \in active \* A newer wait only names a block being stored.
             /\ blocker /= b \* A document is not told again to wait for the block it already waits for.
             /\ blocker' = b \* The entry now waits for the newer block.
             /\ waits' = b \* Remember the block it was last told to wait for.
             /\ UNCHANGED <<active, seen>> \* Parking wakes nothing and stores nothing.
Collect == /\ seen = "none" \* The clock looks only when it is not already holding a look.
           /\ blocker /= "none" \* A document waiting for nothing has nothing to look at.
           /\ blocker \notin active \/ Bug = "collectsActive" \* GREEN looks only at a blocker nobody stores; RED takes any blocker as over.
           /\ seen' = blocker \* Remember the blocker the look found over.
           /\ UNCHANGED <<active, blocker, waits>> \* Looking clears nothing yet.
Clear == /\ seen /= "none" \* Only a look that happened can be cleared.
         /\ blocker' = IF blocker = seen \/ Bug = "clearsAny" THEN "none" ELSE blocker \* GREEN clears only the blocker it saw; RED clears whatever the blocker is now.
         /\ seen' = "none" \* The look is used up.
         /\ UNCHANGED <<active, waits>> \* Clearing a wait stores nothing.
Next == \/ \E b \in Blocks : Finish(b) \/ Repark(b) \* Either a block finishes, or the document is told to wait for one of them.
        \/ Collect \* Or the clock looks which waits are over.
        \/ Clear \* Or the clock clears the waits it found over.
Spec == /\ Init \* The behaviour starts at Init.
        /\ [][Next]_vars \* And always takes a Next step.
        /\ \A b \in Blocks : WF_vars(Finish(b)) \* A block being stored is eventually stored.
        /\ WF_vars(Collect) \* A look that stays enabled happens.
        /\ WF_vars(Clear) \* A clear that stays enabled happens.
TypeOK == /\ active \subseteq Blocks \* Only the two blocks are stored.
          /\ blocker \in Blocks \cup {"none"} \* The blocker is a block, or none.
          /\ seen \in Blocks \cup {"none"} \* The look holds a block, or none.
          /\ waits \in Blocks \* The remembered wait is always a block.
INV_NoRetryWhileBlocked == blocker = "none" => waits \notin active \* A document never has its blocker cleared while the block it was last told to wait for is still being stored.
EveryWaitEnds == <>[](blocker = "none") \* Every wait ends: from some point on the document waits for nothing.
============================================================================ \* End of the module.
