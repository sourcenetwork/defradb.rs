---- MODULE PendingCacheClose ----
\* The story, in plain words.
\*
\* An index can be dropped while a search or reload is handing a copy to its
\* pending cache. The drop marks the cache closed before it asks for the
\* cache's update lock. Whoever holds the lock gives it back and then looks
\* at the mark. One side therefore always clears the copy, so a closed cache
\* never keeps charged bytes that nothing can use again.
\*
\* The mark must come before the ask. If the drop asks first and a holder
\* gives the lock back before the mark is written, the holder sees an open
\* cache and leaves its copy behind.
\*
\* The holder must also look at the mark after giving the lock back. If it
\* only releases the lock, a drop that asked while the lock was held cannot
\* clear the copy afterwards.
\*
\* This model follows only that handshake. PendingCache.tla follows searches
\* and the cached pending entries. Here `copy` stands for a charged copy of
\* those entries, `updating` is PendingCache::updating, and `holder` is the
\* search or reload that owns PendingUpdate.
\*
\* Correspondence with the Rust code
\* (crates/database/db/src/index/vector/engine/diskann/pending_cache.rs):
\*   CloseBegin  PendingCache::close setting `closed`
\*   CloseAsk    PendingCache::close calling begin_update through
\*               PendingUpdate::drop
\*   Release     PendingUpdate::drop giving `updating` back and reading
\*               `closed`
\*   copy        the charged Arc<Copy> in PendingCache::current
\*   updating    PendingCache::updating
EXTENDS Naturals, TLC

\* MarkFirst: close writes `closed` before it asks for the update lock.
\* Recheck: the holder reads `closed` after it gives the update lock back.
CONSTANTS MarkFirst, Recheck

\* copy: the current pending copy is charged. closed: the index was dropped.
\* updating: a publisher or reload owns the update lock. holder: that owner
\* is represented by this model's holder. closePhase: where close is in its
\* mark-and-ask sequence.
VARIABLES copy, closed, updating, holder, closePhase

\* Every variable, for the steps that leave some unchanged.
vars == <<copy, closed, updating, holder, closePhase>>

\* A live index starts with one charged copy and no update in progress.
Init == /\ copy = TRUE
        /\ closed = FALSE
        /\ updating = FALSE
        /\ holder = FALSE
        /\ closePhase = "idle"

\* A publisher or reload takes the update lock.
Acquire == /\ ~holder /\ ~updating
           /\ holder' = TRUE /\ updating' = TRUE
           /\ UNCHANGED <<copy, closed, closePhase>>

\* A drop starts. MarkFirst writes the closed flag before asking; the buggy
\* order asks first and writes the flag in CloseMark after the ask.
CloseBegin == /\ closePhase = "idle"
              /\ closePhase' = "asking"
              /\ closed' = IF MarkFirst THEN TRUE ELSE closed
              /\ UNCHANGED <<copy, updating, holder>>

\* Close asks for the update lock. An uncontended ask clears the copy at
\* once. A contended ask waits for the holder to finish Release.
CloseAsk == /\ closePhase = "asking"
            /\ closePhase' = IF updating THEN "asked" ELSE "done"
            /\ updating' = TRUE
            /\ copy' = IF updating THEN copy ELSE FALSE
            /\ UNCHANGED <<closed, holder>>

\* The buggy mark-after-ask order writes the closed flag only after the
\* holder has had a chance to release without seeing it.
CloseMark == /\ closePhase = "asked"
             /\ closePhase' = "done"
             /\ closed' = TRUE
             /\ UNCHANGED <<copy, updating, holder>>

\* The holder gives the lock back and, after that, reads the closed flag.
\* Recheck clears the copy when the cache is closed. Without Recheck the
\* holder leaves the charged copy behind for a closed cache.
Release == /\ holder /\ updating
           /\ holder' = FALSE /\ updating' = FALSE
           /\ copy' = IF Recheck /\ closed THEN FALSE ELSE copy
           /\ UNCHANGED <<closed, closePhase>>

\* Any handshake step may happen next.
Next == Acquire \/ CloseBegin \/ CloseAsk \/ CloseMark \/ Release

\* A run starts at Init and takes handshake steps, or stands still.
Spec == Init /\ [][Next]_vars

\* A closed cache never finishes with a charged copy: close is done and no
\* update holder is still waiting to give the lock back.
INV_ClosedHasNoCopy == (closed /\ closePhase = "done" /\ ~holder) => ~copy
====
