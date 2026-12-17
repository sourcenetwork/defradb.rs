---- MODULE PendingCacheClose ----
\* Who acts: one search publishing a pending copy races one index drop closing
\* the cache. Both need the cache's update right to change the copy.
\*
\* What can happen: a publisher may pass its open check, then wait while a
\* close marks the cache and asks for the update right. If the close cannot
\* take the right, the publisher already holds it and may publish after close
\* returns. The holder of the right always gives it back; either the holder or
\* close then clears any copy that remains after the mark.
\*
\* What must never happen: after close returns, a closed cache keeps a charged
\* copy. That would leave a dropped index holding memory it no longer uses.
\*
\* Why each order matters:
\* - close marks before asking for the right, so a holder that misses the ask
\*   can still see the mark;
\* - close rechecks after taking the right, so it clears a copy the publisher
\*   installed before releasing the ask;
\* - the holder releases the right before reading the mark, so a mark written
\*   while the holder owned the right is visible before it decides to clear.
\*
\* The three RED configurations break those orders one at a time and must
\* violate INV_ClosedHasNoCopy.
\*
\* This model follows one close and one publisher. PendingCache.tla follows
\* searches and their cached entries. A reload can also hold the update
\* right and runs the same release steps.
\*
\* Rust correspondence (crates/database/db/src/index/vector/engine/diskann/pending_cache.rs):
\* PendingCache::publish_if checks closed, takes the update, and swaps the copy.
\* PendingCache::close writes the mark and calls begin_update without waiting.
\* PendingUpdate::drop releases updating, reads closed, and tries to clear.
EXTENDS TLC

\* Switches for marking before the ask, rechecking, and releasing before the read.
CONSTANTS MarkFirst, Recheck, ReleaseFirst

\* The current copy is charged or empty. The two flags are the Rust atomics.
\* The phases track what the publisher and close still have to do.
VARIABLES copy, closed, updating, publisher, closePhase

\* All state used by the step relation.
vars == <<copy, closed, updating, publisher, closePhase>>

\* The open cache starts with a charged copy and no owner.
Init == /\ copy = TRUE /\ closed = FALSE /\ updating = FALSE
        /\ publisher = "start" /\ closePhase = "idle"

\* publish_if can pass its early check before close writes the mark.
CheckOpen == /\ publisher = "start" /\ ~closed
             /\ publisher' = "checked"
             /\ UNCHANGED <<copy, closed, updating, closePhase>>

\* The publisher can take the update after close has already returned.
Acquire == /\ publisher = "checked" /\ ~updating
           /\ publisher' = "held" /\ updating' = TRUE
           /\ UNCHANGED <<copy, closed, closePhase>>

\* The publisher installs a charged copy while it owns the update.
Publish == /\ publisher = "held"
           /\ publisher' = "published" /\ copy' = TRUE
           /\ UNCHANGED <<closed, updating, closePhase>>

\* Close writes its mark before it tries to take the update right.
CloseBegin == /\ closePhase = "idle"
              /\ closePhase' = "asking"
              /\ closed' = MarkFirst
              /\ UNCHANGED <<copy, updating, publisher>>

\* A failed ask returns immediately. A successful ask owns the update.
CloseAsk == /\ closePhase = "asking"
            /\ closePhase' = IF ~updating THEN "held"
                             ELSE IF MarkFirst THEN "done" ELSE "marking"
            /\ updating' = TRUE
            /\ UNCHANGED <<copy, closed, publisher>>

\* After a successful ask, close drops its update right before the recheck.
\* Even in the broken order, a close that got the right can mark before
\* releasing it. The missed handoff needs a failed ask.
CloseRelease == /\ closePhase = "held"
                /\ closePhase' = "released" /\ updating' = FALSE
                /\ closed' = TRUE
                /\ UNCHANGED <<copy, publisher>>

\* Close can clear only if the mark is set and it can retake the update.
\* Otherwise a publisher that took the update will do its own recheck.
CloseClear == /\ closePhase = "released"
              /\ closePhase' = "done"
              /\ copy' = IF ~updating THEN FALSE ELSE copy
              /\ UNCHANGED <<closed, updating, publisher>>

\* With the broken close order, the mark goes down after the ask.
CloseMark == /\ closePhase = "marking"
             /\ closePhase' = "done" /\ closed' = TRUE
             /\ UNCHANGED <<copy, updating, publisher>>

\* Drop gives up the update. A broken drop may already have read the mark.
Release == /\ IF ReleaseFirst \/ ~Recheck THEN publisher = "published"
              ELSE publisher \in {"readOpen", "readClosed"}
           /\ updating' = FALSE
           /\ publisher' = IF publisher = "readClosed" THEN "clear"
                              ELSE IF ReleaseFirst /\ Recheck THEN "released"
                              ELSE "done"
           /\ UNCHANGED <<copy, closed, closePhase>>

\* This is a separate atomic read. The broken order reads while still holding
\* the update, so it can miss a mark that close writes before the release.
ReadClosed == /\ Recheck
              /\ publisher = (IF ReleaseFirst THEN "released" ELSE "published")
              /\ publisher' = IF ReleaseFirst
                              THEN IF closed THEN "clear" ELSE "done"
                              ELSE IF closed THEN "readClosed" ELSE "readOpen"
              /\ UNCHANGED <<copy, closed, updating, closePhase>>

\* The publisher tries to take the update back to clear. If close owns it,
\* close clears instead. A successful attempt clears and frees it again.
Clear == /\ publisher = "clear"
         /\ publisher' = "done"
         /\ copy' = IF updating THEN copy ELSE FALSE
         /\ UNCHANGED <<closed, updating, closePhase>>

\* The close and publisher can take their steps in any order they allow.
Next == CheckOpen \/ Acquire \/ Publish \/ CloseBegin \/ CloseAsk
        \/ CloseRelease \/ CloseClear \/ CloseMark \/ Release \/ ReadClosed \/ Clear

\* Start at Init and take these steps or leave the state alone.
Spec == Init /\ [][Next]_vars

\* Once close has returned and no publisher is holding or clearing the copy,
\* a closed cache has no charged copy left.
INV_ClosedHasNoCopy ==
    (closed /\ closePhase = "done"
     /\ publisher \in {"start", "checked", "done"}) => ~copy
====
