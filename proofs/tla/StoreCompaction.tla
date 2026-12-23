--------------------------- MODULE StoreCompaction ---------------------------
\* The story. A node's store keeps superseded data on disk until a compaction
\* frees it, and a compaction rewrites the whole store. So the node runs one
\* in two situations only.
\*   (1) It has been quiet. A job looks at the store's count of committed
\*       writes a few times per idle period. When it has seen the count stand
\*       still for the whole period, and the store is due (it has been written
\*       since its last compaction, or has not compacted since it opened), it
\*       compacts the store one slice of the keyspace at a time.
\*   (2) It is closing. After the workers have stopped and before the store
\*       closes, it compacts for a bounded number of slices.
\* What must never happen: two compactions of one store at once; an idle
\* compaction that starts in a burst of writes, or when nothing was written
\* since the last one; a slice taken after a write has landed, or after the
\* node began to close; a close that compacts without end; a store that closes
\* while any compaction, idle or close, is still running.
\* Rust: crates/database/db/src/database/compaction.rs DB::start_compaction_task
\* (the looks, the quiet count), DB::compact_while_idle (the stop on a write or
\* a close), DB::compact_on_close and DB::compact_within (the budget);
\* crates/engine/storage/src/backends/regolith/compaction/mod.rs
\* RegolithStore::compact_in_slices (the one-at-a-time claim, which outlives a
\* dropped compaction until its slice ends, and the resume check before every
\* slice), RegolithStore::compaction_due;
\* crates/database/db/src/database/mod.rs DB::close (the order: the store
\* closes only after the compaction, and a second close waits for the first
\* instead of closing the store under it); RegolithStore::close (it waits for
\* the slot every compaction thread holds, so a slice still running is waited
\* for).
EXTENDS Integers
\* Slices: how many slices the keyspace is cut into.
\* MaxWrites: the writes a run may commit.
\* QuietLooks: consecutive looks that find the write count unchanged before the
\* idle period is over.
\* Budget: the slices a close may compact.
\* The next seven are the guards, each TRUE in the real code; a RED
\* configuration turns one off:
\*   Single      a compaction starts only when none runs;
\*   WaitQuiet   the idle start waits out the quiet looks;
\*   CheckDue    a start needs the store to be due (see Due);
\*   Yield       a slice runs only if no write landed since the start;
\*   StopOnClose an idle compaction takes no slice once the close began;
\*   BoundClose  a close compaction stops at its budget;
\*   Await       the store closes only once no compaction runs.
CONSTANTS Slices, MaxWrites, QuietLooks, Budget,
          Single, WaitQuiet, CheckDue, Yield, StopOnClose, BoundClose, Await
\* written: writes committed so far.
\* compactedAt: the write count when the last compaction began and then ended
\*   having done every slice, -1 before the first since the store opened.
\* seen: the write count the idle job last saw.
\* quiet: how many looks in a row saw the count unchanged.
\* idle: whether the idle compaction runs.
\* close: whether the close compaction runs.
\* next, nextClose: the next slice the idle / the close compaction would take.
\* startWrites: the write count when the idle compaction started.
\* closing: the node began to close.
\* storeClosed: the store is closed.
\* closeTaken: slices the close compaction has compacted.
VARIABLES written, compactedAt, seen, quiet, idle, close, next, nextClose,
          startWrites, closing, storeClosed, closeTaken,
          \* history: facts about the past an invariant judges.
          startedLoud, startedClean, sliceAfterWrite, sliceAfterClose, twoAtOnce
\* Every variable, for the steps that change none.
vars == <<written, compactedAt, seen, quiet, idle, close, next, nextClose,
          startWrites, closing, storeClosed, closeTaken,
          startedLoud, startedClean, sliceAfterWrite, sliceAfterClose, twoAtOnce>>
\* Nothing has happened: no writes, no compaction, the node is up.
Init == /\ written = 0 /\ compactedAt = -1   \* no writes; never compacted
        /\ seen = 0 /\ quiet = 0             \* the job has seen nothing yet
        /\ idle = FALSE /\ close = FALSE     \* no compaction runs
        /\ next = 0 /\ nextClose = 0         \* no slice taken
        /\ startWrites = 0                   \* no idle compaction started
        /\ closing = FALSE /\ storeClosed = FALSE   \* the node is up
        /\ closeTaken = 0                    \* the close has compacted nothing
        /\ startedLoud = FALSE /\ startedClean = FALSE   \* no bad start yet
        /\ sliceAfterWrite = FALSE /\ sliceAfterClose = FALSE
        /\ twoAtOnce = FALSE                 \* no overlap yet
\* Whether a compaction of the store runs now, idle or close.
Running == idle \/ close
\* The store has never been compacted since it opened, or has been written
\* since the last compaction began. (The code asks for a quarter of the
\* store's size in writes, not for any write; the volume only grows with
\* writes, so the model's weaker test over-approximates when a compaction may
\* start.)
Due == written > compactedAt
\* Whether a start may go ahead as far as the one-at-a-time claim goes.
Free == IF Single THEN ~Running ELSE TRUE
\* A client commits a write. A closing node admits none.
Write == /\ ~closing /\ written < MaxWrites   \* the node is up and the run has room
         /\ written' = written + 1            \* one more committed write
         /\ UNCHANGED <<compactedAt, seen, quiet, idle, close, next, nextClose,
                        startWrites, closing, storeClosed, closeTaken,
                        startedLoud, startedClean, sliceAfterWrite,
                        sliceAfterClose, twoAtOnce>>   \* nothing else moves
\* The idle job looks at the write count: a changed count starts the idle
\* period over, an unchanged one is one more quiet look.
Look == /\ ~closing /\ ~storeClosed           \* the job runs only on a live node
        /\ IF written # seen
             THEN /\ seen' = written /\ quiet' = 0   \* a write: start the period over
             ELSE /\ seen' = seen                    \* no write since the last look
                  /\ quiet' = IF quiet < QuietLooks THEN quiet + 1 ELSE quiet   \* one more quiet look
        /\ UNCHANGED <<written, compactedAt, idle, close, next, nextClose,
                       startWrites, closing, storeClosed, closeTaken,
                       startedLoud, startedClean, sliceAfterWrite,
                       sliceAfterClose, twoAtOnce>>   \* a look changes nothing else
\* The idle job starts a compaction. It does so at a look: the count it acts on
\* is the one it last saw, so a write that committed since then is not part of
\* what the compaction is told it may ignore.
StartIdle == /\ ~closing /\ ~storeClosed /\ Free   \* a live node with no compaction running
             /\ (~WaitQuiet \/ quiet >= QuietLooks)   \* the whole idle period has passed
             /\ (~CheckDue \/ Due)                    \* and there is something to free
             /\ (~WaitQuiet \/ written = seen)        \* and no write landed since the last look
             /\ idle' = TRUE /\ next' = 0             \* the compaction runs, at its first slice
             /\ startWrites' = seen                   \* it remembers the count it started on
             /\ quiet' = 0                            \* the next period starts over
             /\ startedLoud' = (startedLoud \/ quiet < QuietLooks)   \* remember a start in a burst
             /\ startedClean' = (startedClean \/ ~Due)               \* remember a start with nothing to free
             /\ twoAtOnce' = (twoAtOnce \/ Running)   \* remember an overlap
             /\ UNCHANGED <<written, compactedAt, seen, close, nextClose, closing,
                            storeClosed, closeTaken, sliceAfterWrite, sliceAfterClose>>
\* The idle compaction takes its next slice: only if it may resume, which is
\* that no write has landed since it started, and the node is not closing.
SliceIdle == /\ idle /\ next < Slices                    \* it runs and has slices left
             /\ (~Yield \/ written = startWrites)        \* no write landed since it started
             /\ (~StopOnClose \/ ~closing)               \* the node is not closing
             /\ next' = next + 1                         \* one slice compacted
             /\ sliceAfterWrite' = (sliceAfterWrite \/ written # startWrites)   \* remember a slice under a write
             /\ sliceAfterClose' = (sliceAfterClose \/ closing)                 \* remember a slice after the close began
             /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close,
                            nextClose, startWrites, closing, storeClosed,
                            closeTaken, startedLoud, startedClean, twoAtOnce>>
\* The idle compaction ends having done every slice. The store counts as clean
\* as of the writes it saw when it started: a write that landed during it is
\* still owed a compaction.
IdleComplete == /\ idle /\ next = Slices                 \* every slice is done
                /\ idle' = FALSE                         \* the compaction ends
                /\ compactedAt' = startWrites            \* clean as of the writes at its start
                /\ UNCHANGED <<written, seen, quiet, close, next, nextClose,
                               startWrites, closing, storeClosed, closeTaken,
                               startedLoud, startedClean, sliceAfterWrite,
                               sliceAfterClose, twoAtOnce>>
\* The idle compaction ends early: a write landed, or the close began and
\* dropped it. Its finished slices stay compacted, but the store is not
\* clean, so the baseline does not move.
IdleStop == /\ idle /\ next < Slices                     \* it runs with slices left
            /\ (written # startWrites \/ closing)        \* a write landed, or the node is closing
            /\ idle' = FALSE                             \* it ends
            /\ UNCHANGED <<written, compactedAt, seen, quiet, close, next,
                           nextClose, startWrites, closing, storeClosed,
                           closeTaken, startedLoud, startedClean,
                           sliceAfterWrite, sliceAfterClose, twoAtOnce>>
\* The node begins to close: no more writes are admitted, and the workers,
\* the idle job among them, are told to stop.
BeginClose == /\ ~closing                                \* it has not begun yet
              /\ closing' = TRUE                         \* it begins
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             nextClose, startWrites, storeClosed, closeTaken,
                             startedLoud, startedClean, sliceAfterWrite,
                             sliceAfterClose, twoAtOnce>>
\* The close starts its own compaction, before the store closes. If an idle
\* slice is still running it does not start (and the store waits for that
\* slice, see CloseStore).
StartClose == /\ closing /\ ~storeClosed /\ ~close /\ closeTaken = 0 /\ Free   \* closing, once, with nothing else running
              /\ (~CheckDue \/ Due)                    \* and something to free
              /\ close' = TRUE /\ nextClose' = 0       \* it runs, at its first slice
              /\ startedClean' = (startedClean \/ ~Due)   \* remember a start with nothing to free
              /\ twoAtOnce' = (twoAtOnce \/ Running)      \* remember an overlap
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, next,
                             startWrites, closing, storeClosed, closeTaken,
                             startedLoud, sliceAfterWrite, sliceAfterClose>>
\* The close compaction takes a slice, within its budget. The Rust budget is
\* a deadline read before each slice; the model counts slices, so a slice
\* already running past the deadline is not represented here.
SliceClose == /\ close /\ nextClose < Slices             \* it runs with slices left
              /\ (~BoundClose \/ closeTaken < Budget)    \* and budget left
              /\ nextClose' = nextClose + 1              \* one slice compacted
              /\ closeTaken' = closeTaken + 1            \* one slice of the budget spent
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             startWrites, closing, storeClosed, startedLoud,
                             startedClean, sliceAfterWrite, sliceAfterClose,
                             twoAtOnce>>
\* The close compaction ends: every slice done, or its budget spent.
EndClose == /\ close                                     \* it runs
            /\ (nextClose = Slices \/ (BoundClose /\ closeTaken >= Budget))   \* all done, or the budget is
            /\ close' = FALSE                            \* it ends
            /\ compactedAt' = IF nextClose = Slices THEN written ELSE compactedAt   \* clean only if every slice ran
            /\ UNCHANGED <<written, seen, quiet, idle, next, nextClose,
                           startWrites, closing, storeClosed, closeTaken,
                           startedLoud, startedClean, sliceAfterWrite,
                           sliceAfterClose, twoAtOnce>>
\* The store closes: after every compaction has ended, the close's own and an
\* idle one's last slice. (Every compaction thread holds a slot of the store
\* until its job ends, and the store's close waits for the slots, so a slice
\* that a dropped idle compaction left running is waited for. A second close
\* waits for the first to end, so it is not a second CloseStore.)
CloseStore == /\ closing /\ ~storeClosed                 \* the node is closing
              /\ (~Await \/ ~Running)                    \* and no compaction runs
              /\ storeClosed' = TRUE                     \* the store closes
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             nextClose, startWrites, closing, closeTaken,
                             startedLoud, startedClean, sliceAfterWrite,
                             sliceAfterClose, twoAtOnce>>
\* A closed node's rest state: nothing moves, and nothing may.
Done == storeClosed /\ UNCHANGED vars
\* Every step the node can take.
Next == Write \/ Look \/ StartIdle \/ SliceIdle \/ IdleComplete \/ IdleStop
        \/ BeginClose \/ StartClose \/ SliceClose \/ EndClose \/ CloseStore \/ Done
\* The model: start as Init, and take only steps of Next.
Spec == Init /\ [][Next]_vars
\* Never two compactions of one store at the same time.
INV_OneAtATime == ~twoAtOnce /\ ~(idle /\ close)
\* An idle compaction starts only once the write count has stood still for
\* the whole idle period: never in a burst.
INV_NoStartInBurst == ~startedLoud
\* A compaction never starts when nothing was written since the last one.
INV_NoStartWhenClean == ~startedClean
\* An idle compaction takes no slice once a write has landed since it started.
INV_YieldsToWrites == ~sliceAfterWrite
\* An idle compaction takes no slice once the node began to close.
INV_StopsOnClose == ~sliceAfterClose
\* A close compacts at most its budget of slices.
INV_CloseBudget == closeTaken <= Budget
\* The store is never closed under a compaction that still runs, idle or close.
INV_ClosesAfterCompaction == storeClosed => ~Running
=============================================================================
