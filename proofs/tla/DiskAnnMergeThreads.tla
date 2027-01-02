---- MODULE DiskAnnMergeThreads ----
\* The story, in plain words.
\*
\* A DiskANN merge on several threads runs on a thread of its own, which holds
\* the merge's transaction and everything of the store the transaction holds.
\* The sweep's task only waits for it. Meanwhile the database may close, or
\* the sweep's task may be dropped (a node shutting down aborts it), and then
\* the database itself may be dropped without a close.
\*
\* A close flags the database closed and closing, waits until no merge counts
\* as running, and then closes the store, which itself waits for every open
\* transaction. It does not wait for what else a thread may still hold of the
\* store: a thread alive after the close keeps the store's directory lock, and
\* a reopen fails with "database directory is already locked".
\*
\* Who acts:
\*   * the sweep: counts the merge, opens its transaction (refused once the
\*     database is closed), hands it to the thread and waits; it can be dropped
\*     at any of those steps;
\*   * the merge thread: works for as long as it likes, and commits, or stops
\*     and discards; then lets go of the store, and of its count;
\*   * the close: flags, waits for the count, closes the store;
\*   * the drop of the database, possible only once no task waits for a merge:
\*     flags, waits for the count, and returns. The caller may then open the
\*     store again at once. (A drop on a pool worker waits for nothing, and
\*     promises nothing; it is not modelled.)
\*
\* Both waits are bounded (30 s), so a close or a drop may give up on the
\* count at any moment. The store's own close still waits for the merge's
\* transaction, and fails if it is still open; a failed close can be run
\* again. A store closed or a database dropped after giving up may still be
\* held by the merge, and its directory stays locked until the merge lets go.
\*
\* What must never happen: a close or a drop that did not give up leaves a
\* merge holding anything of the store (INV_ClosedHoldsNothing,
\* INV_DroppedHoldsNothing); the store closes over an open transaction
\* (INV_ClosedHasNoTransaction); a close fails without having given up
\* (INV_FailsOnlyAfterGivingUp). What must happen: a close and a drop end
\* however long the merge would have run (ClosesEnd, DropsEnd), and a merge
\* nobody waits for stops (DroppedMergeStops). None of these leans on the
\* bound expiring: giving up has no fairness.
\*
\* The guards the Rust code keeps (`rebuild_task/threads.rs`,
\* `merge_workers.rs`, `database/mod.rs`):
\*   * CountFirst: the merge is counted before its transaction opens;
\*   * WaitForThreads: the close waits for the count before the store closes;
\*   * CountLast: the thread gives up its count only once it holds nothing of
\*     the store;
\*   * StopOnClosing: the merge stops once the database is closing;
\*   * StopOnDrop: the merge stops once its sweep task is dropped;
\*   * WaitOnDrop: the database's drop waits for the count before it returns.

CONSTANTS CountFirst, WaitForThreads, CountLast, StopOnClosing, StopOnDrop,
          WaitOnDrop

VARIABLES sweep,      \* "idle", "counted", "opened", "waiting", "gone"
          thread,     \* "none", "working", "finished", "ended"
          counted,    \* whether the merge counts as running
          txn,        \* whether the merge's transaction is open
          holds,      \* whether the merge holds the store otherwise
          cancelled,  \* set when the waiting task is dropped
          close,      \* "open", "flagged", "waited", "closed", "failed"
          db,         \* "live", "dropping", "dropped"
          closeGaveUp, \* the close stopped waiting for the count
          dropGaveUp,  \* the drop stopped waiting for the count
          tick        \* the merge's work

bounds == <<closeGaveUp, dropGaveUp>>
vars == <<sweep, thread, counted, txn, holds, cancelled, close, db, closeGaveUp,
          dropGaveUp, tick>>

Init ==
    /\ sweep = "idle"
    /\ thread = "none"
    /\ counted = FALSE
    /\ txn = FALSE
    /\ holds = FALSE
    /\ cancelled = FALSE
    /\ close = "open"
    /\ db = "live"
    /\ closeGaveUp = FALSE
    /\ dropGaveUp = FALSE
    /\ tick = FALSE

\* The database is closing, for a close or for its drop.
Closing == close /= "open" \/ db /= "live"

Count ==
    /\ sweep = IF CountFirst THEN "idle" ELSE "opened"
    /\ counted' = TRUE
    /\ sweep' = "counted"
    /\ UNCHANGED <<thread, txn, holds, cancelled, close, db, bounds, tick>>

\* The database refuses a new transaction once closed.
Open ==
    /\ sweep = IF CountFirst THEN "counted" ELSE "idle"
    /\ IF Closing
       THEN /\ sweep' = "gone"
            /\ counted' = FALSE
            /\ UNCHANGED <<txn, holds>>
       ELSE /\ sweep' = "opened"
            /\ txn' = TRUE
            /\ holds' = TRUE
            /\ UNCHANGED counted
    /\ UNCHANGED <<thread, cancelled, close, db, bounds, tick>>

Send ==
    /\ sweep = IF CountFirst THEN "opened" ELSE "counted"
    /\ sweep' = "waiting"
    /\ thread' = "working"
    /\ UNCHANGED <<counted, txn, holds, cancelled, close, db, bounds, tick>>

\* The sweep's task is dropped: before the thread has the merge, the merge goes
\* with it.
Drop ==
    /\ sweep \notin {"gone"}
    /\ IF sweep = "waiting"
       THEN /\ cancelled' = StopOnDrop
            /\ UNCHANGED <<counted, txn, holds>>
       ELSE /\ counted' = FALSE
            /\ txn' = FALSE
            /\ holds' = FALSE
            /\ UNCHANGED cancelled
    /\ sweep' = "gone"
    /\ UNCHANGED <<thread, close, db, bounds, tick>>

Stopped == cancelled \/ (StopOnClosing /\ Closing)

Work ==
    /\ thread = "working"
    /\ tick' = ~tick
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, close, db, bounds>>

\* The merge commits, or stops and discards: either ends the transaction.
Commit ==
    /\ thread = "working"
    /\ thread' = "finished"
    /\ txn' = FALSE
    /\ UNCHANGED <<sweep, counted, holds, cancelled, close, db, bounds, tick>>

Stop ==
    /\ Stopped
    /\ Commit

LetGo ==
    /\ thread = "finished"
    /\ holds
    /\ holds' = FALSE
    /\ UNCHANGED <<sweep, thread, counted, txn, cancelled, close, db, bounds, tick>>

Uncount ==
    /\ thread = "finished"
    /\ counted
    /\ CountLast => ~holds
    /\ counted' = FALSE
    /\ UNCHANGED <<sweep, thread, txn, holds, cancelled, close, db, bounds, tick>>

End ==
    /\ thread = "finished"
    /\ ~holds
    /\ ~counted
    /\ thread' = "ended"
    /\ UNCHANGED <<sweep, counted, txn, holds, cancelled, close, db, bounds, tick>>

\* A close, or the same close run again after it failed.
Flag ==
    /\ close \in {"open", "failed"}
    /\ close' = "flagged"
    /\ closeGaveUp' = FALSE
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, db, dropGaveUp,
                   tick>>

Wait ==
    /\ close = "flagged"
    /\ WaitForThreads => ~counted
    /\ close' = "waited"
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, db, bounds, tick>>

\* The bound expires with the merge still counted.
GiveUpClose ==
    /\ close = "flagged"
    /\ counted
    /\ close' = "waited"
    /\ closeGaveUp' = TRUE
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, db, dropGaveUp,
                   tick>>

CloseStore ==
    /\ close = "waited"
    /\ ~txn
    /\ close' = "closed"
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, db, bounds, tick>>

\* The store's own close stops waiting for the transaction.
CloseFails ==
    /\ close = "waited"
    /\ txn
    /\ close' = "failed"
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, db, bounds, tick>>

\* A merge borrows the database, so the database is dropped only once the
\* sweep's task is gone.
DbDrop ==
    /\ db = "live"
    /\ sweep = "gone"
    /\ db' = "dropping"
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, close, bounds, tick>>

DropReturns ==
    /\ db = "dropping"
    /\ WaitOnDrop => ~counted
    /\ db' = "dropped"
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, close, bounds, tick>>

GiveUpDrop ==
    /\ db = "dropping"
    /\ counted
    /\ db' = "dropped"
    /\ dropGaveUp' = TRUE
    /\ UNCHANGED <<sweep, thread, counted, txn, holds, cancelled, close,
                   closeGaveUp, tick>>

Next ==
    \/ Count \/ Open \/ Send \/ Drop
    \/ Work \/ Commit \/ Stop \/ LetGo \/ Uncount \/ End
    \/ Flag \/ Wait \/ GiveUpClose \/ CloseStore \/ CloseFails
    \/ DbDrop \/ DropReturns \/ GiveUpDrop

\* Nothing makes the merge end by itself: only what stops it does.
Fairness ==
    /\ WF_vars(Count) /\ WF_vars(Open) /\ WF_vars(Send)
    /\ WF_vars(Work) /\ WF_vars(Stop)
    /\ WF_vars(LetGo) /\ WF_vars(Uncount) /\ WF_vars(End)
    /\ WF_vars(Wait) /\ WF_vars(CloseStore) /\ WF_vars(CloseFails)
    /\ WF_vars(DropReturns)

Spec == Init /\ [][Next]_vars /\ Fairness

INV_ClosedHoldsNothing == close = "closed" /\ ~closeGaveUp => ~txn /\ ~holds

INV_DroppedHoldsNothing == db = "dropped" /\ ~dropGaveUp => ~txn /\ ~holds

INV_ClosedHasNoTransaction == close = "closed" => ~txn

INV_FailsOnlyAfterGivingUp == close = "failed" => closeGaveUp

ClosesEnd == (close = "flagged") ~> (close \in {"closed", "failed"})

DropsEnd == (db = "dropping") ~> (db = "dropped")

DroppedMergeStops ==
    (sweep = "gone" /\ thread = "working") ~> (thread = "ended")
====
