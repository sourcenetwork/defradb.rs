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
\*       closes, it compacts until a soft deadline checked before each slice.
\* What must never happen: two compactions of one store at once; an idle
\* compaction that starts in a burst of writes, or when nothing was written
\* since the last one; a slice taken after a write has landed, or after the
\* node began to close; a close that compacts without end; a close that skips
\* a due store because another compaction still held the store's claim; a
\* slice job dropping the store's claim while the job still runs; a store
\* that closes while any compaction, idle or close, is still running; a
\* closed store whose directory cannot be opened again at once, because the
\* thread of one of its compaction jobs still holds the engine.
\* Rust: crates/database/db/src/database/compaction.rs DB::start_compaction_task
\* (the looks, the quiet count), DB::compact_while_idle (the stop on a write or
\* a close), DB::compact_on_close and DB::compact_within (the budget, and the
\* wait for a held claim before retrying);
\* crates/engine/storage/src/backends/regolith/compaction/mod.rs
\* RegolithStore::compact_in_slices (the one-at-a-time claim, which outlives a
\* dropped compaction until its slice ends, and the resume check before every
\* slice), RegolithStore::run_off_worker (the thread a job runs on, and the
\* order in which it ends: it lets go of its engine handle, then of its claim
\* and its slot, and sends its result last),
\* RegolithStore::compaction_due, CompactionWatch::until_free;
\* crates/database/db/src/database/mod.rs DB::close (the order: the store
\* closes only after the compaction, and a second close waits for the first
\* instead of closing the store under it);
\* crates/engine/storage/src/backends/regolith/store.rs RegolithStore::close (it
\* waits for the slot every compaction thread holds, so a slice still running is
\* waited for).
EXTENDS Integers
\* Slices: how many slices the keyspace is cut into.
\* MaxWrites: the writes a run may commit.
\* QuietLooks: consecutive looks that find the write count unchanged before the
\* idle period is over.
\* Budget: the slices a close may compact.
\* The next ten are the guards, each TRUE in the real code; a RED
\* configuration turns one off:
\*   Single      a compaction starts only when none runs;
\*   WaitQuiet   the idle start waits out the quiet looks;
\*   CheckDue    a start needs the store to be due (see Due);
\*   Yield       a slice runs only if no write landed since the start;
\*   StopOnClose an idle compaction takes no slice once the close began;
\*   BoundClose  a close compaction stops at its budget;
\*   Await       the store closes only once no compaction runs;
\*   WaitClaim   a close that finds the store's claim held waits for the claim
\*               and then compacts the store if it is still due, instead of
\*               discarding the Running answer;
\*   HoldClaim   a slice job keeps the store's claim until the job ends, even
\*               when the idle compaction's future is dropped;
\*   HandleFirst a job's thread lets go of its engine handle before it gives
\*               back its slot.
CONSTANTS Slices, MaxWrites, QuietLooks, Budget,
          Single, WaitQuiet, CheckDue, Yield, StopOnClose, BoundClose, Await,
          WaitClaim, HoldClaim, HandleFirst
\* written: writes committed so far.
\* compactedAt: the write count when the last compaction began and then ended
\*   having done every slice, -1 before the first since the store opened.
\* seen: the write count the idle job last saw.
\* quiet: how many looks in a row saw the count unchanged.
\* idle: whether the idle compaction's future runs.
\* close: whether the close compaction runs.
\* next, nextClose: the next slice the idle / the close compaction would take.
\* startWrites: the write count when the idle compaction started.
\* closing: the node began to close.
\* storeClosed: the store is closed.
\* closeTaken: slices the close compaction has compacted.
\* claim: whether the store's one-at-a-time claim is held, by a running
\*   compaction or by a slice job a dropped compaction left running.
\* job, closeJob: whether the thread of an idle / a close slice job still holds
\*   its slot of the store (and its share of the claim). An idle job's claim
\*   outlives the idle future when closing drops it.
\* jobHandle, closeHandle: whether that thread still holds a handle on the
\*   engine. The engine keeps the store's directory locked while any handle
\*   lives. One flag stands for every thread of its kind: in the real code the
\*   next job starts only after the one before it let go.
\* closeWaiting: the close found the claim held and waits for it to end.
\* closeDone: the close's compaction phase has ended (it compacted, found
\*   nothing to compact, or skipped a held claim).
VARIABLES written, compactedAt, seen, quiet, idle, close, next, nextClose,
          startWrites, closing, storeClosed, closeTaken, claim, job,
          closeWaiting, closeDone, jobHandle, closeJob, closeHandle,
          \* history: facts about the past an invariant judges.
          startedLoud, startedClean, sliceAfterWrite, sliceAfterClose, twoAtOnce
\* Every variable, for the steps that change none.
vars == <<written, compactedAt, seen, quiet, idle, close, next, nextClose,
          startWrites, closing, storeClosed, closeTaken, claim, job,
          closeWaiting, closeDone, jobHandle, closeJob, closeHandle,
          startedLoud, startedClean, sliceAfterWrite, sliceAfterClose, twoAtOnce>>
\* What the job threads hold beyond the idle job's slot, for the steps that
\* leave it alone.
threads == <<jobHandle, closeJob, closeHandle>>
\* Nothing has happened: no writes, no compaction, the node is up.
Init == /\ written = 0 /\ compactedAt = -1   \* no writes; never compacted
        /\ seen = 0 /\ quiet = 0             \* the job has seen nothing yet
        /\ idle = FALSE /\ close = FALSE     \* no compaction runs
        /\ next = 0 /\ nextClose = 0         \* no slice taken
        /\ startWrites = 0                   \* no idle compaction started
        /\ closing = FALSE /\ storeClosed = FALSE   \* the node is up
        /\ closeTaken = 0                    \* the close has compacted nothing
        /\ claim = FALSE /\ job = FALSE      \* nothing holds the store
        /\ jobHandle = FALSE                 \* no job thread holds the engine
        /\ closeJob = FALSE /\ closeHandle = FALSE   \* the close runs no job
        /\ closeWaiting = FALSE /\ closeDone = FALSE   \* no close phase yet
        /\ startedLoud = FALSE /\ startedClean = FALSE   \* no bad start yet
        /\ sliceAfterWrite = FALSE /\ sliceAfterClose = FALSE
        /\ twoAtOnce = FALSE                 \* no overlap yet
\* Whether a compaction of the store runs now, idle or close.
Running == idle \/ close
\* Whether a start finds the store's claim held.
Held == IF Single THEN claim ELSE FALSE
\* Whether a start may go ahead as far as the one-at-a-time claim goes.
Free == ~Held
\* The store has never been compacted since it opened, or has been written
\* since the last compaction began. (The code asks for a quarter of the
\* store's size in writes, not for any write; the volume only grows with
\* writes, so the model's weaker test over-approximates when a compaction may
\* start.)
Due == written > compactedAt
\* Whether the close has a compaction to start: it has a budget, and the store
\* is due when CheckDue holds.
WantClose == Budget > 0 /\ (~CheckDue \/ Due)
\* A client commits a write. A closing node admits none.
Write == /\ ~closing /\ written < MaxWrites   \* the node is up and the run has room
         /\ written' = written + 1            \* one more committed write
         /\ UNCHANGED <<compactedAt, seen, quiet, idle, close, next, nextClose,
                        startWrites, closing, storeClosed, closeTaken, claim, job,
                        closeWaiting, closeDone, startedLoud, startedClean,
                        sliceAfterWrite, sliceAfterClose, twoAtOnce>>
         /\ UNCHANGED threads                 \* no job thread moves
\* The idle job looks at the write count: a changed count starts the idle
\* period over, an unchanged one is one more quiet look.
Look == /\ ~closing /\ ~storeClosed           \* the job runs only on a live node
        /\ IF written # seen
             THEN /\ seen' = written /\ quiet' = 0   \* a write: start the period over
             ELSE /\ seen' = seen                    \* no write since the last look
                  /\ quiet' = IF quiet < QuietLooks THEN quiet + 1 ELSE quiet   \* one more quiet look
        /\ UNCHANGED <<written, compactedAt, idle, close, next, nextClose,
                       startWrites, closing, storeClosed, closeTaken, claim, job,
                       closeWaiting, closeDone, startedLoud, startedClean,
                       sliceAfterWrite, sliceAfterClose, twoAtOnce>>
        /\ UNCHANGED threads                  \* no job thread moves
\* The idle job starts a compaction. It does so at a look: the count it acts on
\* is the one it last saw, so a write that committed since then is not part of
\* what the compaction is told it may ignore.
StartIdle == /\ ~closing /\ ~storeClosed /\ Free   \* a live node with no claim held
             /\ (~WaitQuiet \/ quiet >= QuietLooks)   \* the whole idle period has passed
             /\ (~CheckDue \/ Due)                    \* and there is something to free
             /\ (~WaitQuiet \/ written = seen)        \* and no write landed since the last look
             /\ idle' = TRUE /\ next' = 0             \* the compaction runs, at its first slice
             /\ startWrites' = seen                   \* it remembers the count it started on
             /\ quiet' = 0                            \* the next period starts over
             /\ claim' = TRUE                         \* it holds the store's claim
             /\ startedLoud' = (startedLoud \/ quiet < QuietLooks)   \* remember a start in a burst
             /\ startedClean' = (startedClean \/ ~Due)               \* remember a start with nothing to free
             /\ twoAtOnce' = (twoAtOnce \/ Running)   \* remember an overlap
             /\ UNCHANGED <<written, compactedAt, seen, close, nextClose, job,
                            closeWaiting, closeDone, closing, storeClosed,
                            closeTaken, sliceAfterWrite, sliceAfterClose>>
             /\ UNCHANGED threads             \* no job thread exists yet
\* The idle compaction starts its next slice on a thread of its own. The
\* thread holds a handle on the engine, a slot and the claim until it ends.
SliceIdle == /\ idle /\ ~job /\ next < Slices              \* it runs and has slices left
             /\ (~Yield \/ written = startWrites)        \* no write landed since it started
             /\ (~StopOnClose \/ ~closing)               \* the node is not closing
             /\ job' = TRUE                              \* a slice job runs, holding its slot
             /\ jobHandle' = TRUE                        \* and a handle on the engine
             /\ claim' = TRUE                            \* and the claim
             /\ sliceAfterWrite' = (sliceAfterWrite \/ written # startWrites)   \* remember a slice under a write
             /\ sliceAfterClose' = (sliceAfterClose \/ closing)                 \* remember a slice after the close began
             /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                            nextClose, startWrites, closing, storeClosed,
                            closeTaken, closeWaiting, closeDone, startedLoud,
                            startedClean, twoAtOnce>>
             /\ UNCHANGED <<closeJob, closeHandle>>      \* the close runs no job
\* The idle job's thread lets go of its engine handle. In the real code this
\* is the first thing it does when its work ends; without HandleFirst it
\* happens only after the slot was given back.
LetGoIdle == /\ jobHandle /\ (HandleFirst \/ ~job)     \* it holds the handle, and it is its turn
             /\ jobHandle' = FALSE                     \* the handle is gone
             /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                            nextClose, startWrites, closing, storeClosed,
                            closeTaken, claim, job, closeWaiting, closeDone,
                            closeJob, closeHandle, startedLoud, startedClean,
                            sliceAfterWrite, sliceAfterClose, twoAtOnce>>
\* The idle slice ends: its thread gives back its slot and its share of the
\* claim. The store stays claimed while the idle future lives, and is freed
\* once it does not, and no close compaction holds it either.
SliceIdleEnd == /\ job
                /\ (HandleFirst => ~jobHandle)          \* the handle went first
                /\ job' = FALSE                         \* the slot is given back
                /\ next' = next + 1                     \* the slice is compacted
                /\ claim' = (idle \/ close)             \* the claim ends with the last holder
                /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close,
                               nextClose, startWrites, closing, storeClosed,
                               closeTaken, closeWaiting, closeDone, startedLoud,
                               startedClean, sliceAfterWrite, sliceAfterClose,
                               twoAtOnce>>
                /\ UNCHANGED threads                    \* its handle is as it left it
\* The idle compaction ends having done every slice. The store counts as clean
\* as of the writes it saw when it started: a write that landed during it is
\* still owed a compaction.
IdleComplete == /\ idle /\ next = Slices /\ ~job      \* every slice is done
                /\ idle' = FALSE                         \* the compaction ends
                /\ compactedAt' = startWrites            \* clean as of the writes at its start
                /\ claim' = close                        \* only a close compaction may still hold it
                /\ UNCHANGED <<written, seen, quiet, close, next, nextClose,
                               startWrites, closing, storeClosed, closeTaken, job,
                               closeWaiting, closeDone, startedLoud, startedClean,
                               sliceAfterWrite, sliceAfterClose, twoAtOnce>>
                /\ UNCHANGED threads                     \* no job thread moves
\* The idle compaction ends early: a write landed, or the close began and
\* dropped it. Its finished slices stay compacted, but the store is not
\* clean, so the baseline does not move. A close that drops the future while
\* a slice job runs leaves the claim with the job; a write waits for the job
\* before it stops the compaction at the next resume check.
IdleStop == /\ idle /\ next < Slices                     \* it runs with slices left
            /\ (written # startWrites \/ closing)        \* a write landed, or the node is closing
            /\ (closing \/ ~job)                         \* a write stops it only between slices
            /\ idle' = FALSE                             \* it ends
            /\ claim' = (HoldClaim /\ closing /\ job) \/ close   \* a dropped slice keeps the claim until it ends
            /\ UNCHANGED <<written, compactedAt, seen, quiet, close, next,
                           nextClose, startWrites, closing, storeClosed,
                           closeTaken, job, closeWaiting, closeDone, startedLoud,
                           startedClean, sliceAfterWrite, sliceAfterClose,
                           twoAtOnce>>
            /\ UNCHANGED threads                         \* a running job's thread goes on
\* The node begins to close: no more writes are admitted, and the workers,
\* the idle job among them, are told to stop.
BeginClose == /\ ~closing                                \* it has not begun yet
              /\ closing' = TRUE                         \* it begins
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             nextClose, startWrites, storeClosed, closeTaken,
                             claim, job, closeWaiting, closeDone, startedLoud,
                             startedClean, sliceAfterWrite, sliceAfterClose,
                             twoAtOnce>>
              /\ UNCHANGED threads                       \* job threads go on
\* The close's compaction phase finds the store claimed. With WaitClaim it
\* waits for the claim to end, and when it ends the close tries again; without
\* WaitClaim it discards the Running answer and the due store goes
\* uncompacted.
WaitClose == /\ closing /\ ~storeClosed /\ ~close /\ ~closeDone
              /\ WantClose /\ Held /\ WaitClaim
              /\ closeWaiting' = TRUE
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             nextClose, startWrites, closing, storeClosed, closeTaken,
                             claim, job, closeDone, startedLoud, startedClean,
                             sliceAfterWrite, sliceAfterClose, twoAtOnce>>
              /\ UNCHANGED threads
SkipClose == /\ closing /\ ~storeClosed /\ ~close /\ ~closeDone
              /\ WantClose /\ Held /\ ~WaitClaim
              /\ closeWaiting' = FALSE
              /\ closeDone' = TRUE
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             nextClose, startWrites, closing, storeClosed, closeTaken,
                             claim, job, startedLoud, startedClean,
                             sliceAfterWrite, sliceAfterClose, twoAtOnce>>
              /\ UNCHANGED threads
\* The close has nothing to compact: no budget, or the store is not due. A
\* held claim does not matter because no compaction is asked of the store.
CloseNothing == /\ closing /\ ~storeClosed /\ ~close /\ ~closeDone
                 /\ ~WantClose
                 /\ closeWaiting' = FALSE
                 /\ closeDone' = TRUE
                 /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                                nextClose, startWrites, closing, storeClosed, closeTaken,
                                claim, job, startedLoud, startedClean,
                                sliceAfterWrite, sliceAfterClose, twoAtOnce>>
                 /\ UNCHANGED threads
\* The close starts its own compaction, before the store closes, once the
\* store's claim is free and it is due.
StartClose == /\ closing /\ ~storeClosed /\ ~close /\ ~closeDone
              /\ WantClose /\ ~Held
              /\ close' = TRUE /\ nextClose' = 0       \* it runs, at its first slice
              /\ closeWaiting' = FALSE
              /\ claim' = TRUE                         \* it holds the store's claim
              /\ startedClean' = (startedClean \/ ~Due)   \* remember a start with nothing to free
              /\ twoAtOnce' = (twoAtOnce \/ Running)      \* remember an overlap
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, next,
                             startWrites, closing, storeClosed, closeTaken, job,
                             closeDone, startedLoud, sliceAfterWrite,
                             sliceAfterClose>>
              /\ UNCHANGED threads                     \* its first job is not started yet
\* The close compaction starts its next slice on a thread of its own, within
\* its budget. The Rust budget is a deadline read before each slice; the model
\* counts slices, so a slice already running past the deadline is not
\* represented here. The wait for a held claim is not a slice either, so a
\* deadline expiring during that wait is not represented. (The planning pass
\* runs on such a thread too, and ends as a slice job does.)
SliceClose == /\ close /\ ~closeJob /\ nextClose < Slices   \* it runs with slices left
              /\ (~BoundClose \/ closeTaken < Budget)    \* and budget left
              /\ closeJob' = TRUE                        \* a slice job runs, holding its slot
              /\ closeHandle' = TRUE                     \* and a handle on the engine
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             nextClose, startWrites, closing, storeClosed,
                             closeTaken, claim, job, jobHandle, closeWaiting,
                             closeDone, startedLoud, startedClean,
                             sliceAfterWrite, sliceAfterClose, twoAtOnce>>
\* The close job's thread lets go of its engine handle, first in the real code.
LetGoClose == /\ closeHandle /\ (HandleFirst \/ ~closeJob)   \* it holds the handle, and it is its turn
              /\ closeHandle' = FALSE                        \* the handle is gone
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             nextClose, startWrites, closing, storeClosed,
                             closeTaken, claim, job, jobHandle, closeWaiting,
                             closeDone, closeJob, startedLoud, startedClean,
                             sliceAfterWrite, sliceAfterClose, twoAtOnce>>
\* The close slice ends: its thread gives back its slot. The close compaction
\* still holds the claim.
SliceCloseEnd == /\ closeJob
                 /\ (HandleFirst => ~closeHandle)        \* the handle went first
                 /\ closeJob' = FALSE                    \* the slot is given back
                 /\ nextClose' = nextClose + 1           \* one slice compacted
                 /\ closeTaken' = closeTaken + 1         \* one slice of the budget spent
                 /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close,
                                next, startWrites, closing, storeClosed, claim,
                                job, jobHandle, closeHandle, closeWaiting,
                                closeDone, startedLoud, startedClean,
                                sliceAfterWrite, sliceAfterClose, twoAtOnce>>
\* The close compaction ends: every slice done, or its budget spent. Its claim
\* is released.
EndClose == /\ close /\ ~closeJob                        \* it runs, and its last job reported
            /\ (nextClose = Slices \/ (BoundClose /\ closeTaken >= Budget))   \* all done, or the budget is
            /\ close' = FALSE                            \* it ends
            /\ closeDone' = TRUE                         \* its phase is over
            /\ claim' = idle                              \* only a running idle compaction may hold it
            /\ compactedAt' = IF nextClose = Slices THEN written ELSE compactedAt   \* clean only if every slice ran
            /\ UNCHANGED <<written, seen, quiet, idle, next, nextClose,
                           startWrites, closing, storeClosed, closeTaken, job,
                           closeWaiting, startedLoud, startedClean,
                           sliceAfterWrite, sliceAfterClose, twoAtOnce>>
            /\ UNCHANGED threads
\* The store closes: after every compaction has ended, the close's own and an
\* idle one's last slice. (Every compaction thread holds a slot of the store
\* until its job ends, and the store's close waits for the slots, so a slice
\* that a dropped idle compaction left running is waited for. A second close
\* waits for the first to end, so it is not a second CloseStore.) The wait for
\* the slots, `~job /\ ~closeJob`, is in every configuration.
CloseStore == /\ closing /\ ~storeClosed                 \* the node is closing
              /\ (~Await \/ (closeDone /\ ~closeWaiting /\ ~Running))   \* after its own phase, with nothing running
              /\ ~job /\ ~closeJob                       \* and every slot given back
              /\ storeClosed' = TRUE                     \* the store closes
              /\ UNCHANGED <<written, compactedAt, seen, quiet, idle, close, next,
                             nextClose, startWrites, closing, closeTaken, claim, job,
                             closeWaiting, closeDone, startedLoud, startedClean,
                             sliceAfterWrite, sliceAfterClose, twoAtOnce>>
              /\ UNCHANGED threads                       \* a handle still held stays held
\* A closed node's rest state: nothing moves, and nothing may.
Done == storeClosed /\ UNCHANGED vars
\* Every step the node can take.
Next == Write \/ Look \/ StartIdle \/ SliceIdle \/ LetGoIdle \/ SliceIdleEnd
        \/ IdleComplete \/ IdleStop \/ BeginClose \/ WaitClose \/ SkipClose
        \/ CloseNothing \/ StartClose \/ SliceClose \/ LetGoClose
        \/ SliceCloseEnd \/ EndClose \/ CloseStore \/ Done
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
\* The store is never closed under a compaction that still runs, idle or close,
\* or under a slice job a dropped compaction left running.
INV_ClosesAfterCompaction == storeClosed => ~Running /\ ~job /\ ~closeJob
\* Once a store has closed, no job thread holds the engine, so the directory
\* is free and the store can be opened again at once.
INV_ClosedStoreIsFree == storeClosed => ~jobHandle /\ ~closeHandle
\* A slice job holds the store's claim until it ends: dropping an idle
\* compaction's future does not free the store while its slice still runs.
INV_JobHoldsClaim == (job \/ closeJob) => claim
\* A close takes at least one slice of a store that was due when it closed if
\* it had a budget: waiting for a held claim ends in a compaction, not in
\* giving up. (The model counts slices rather than time; a deadline expiring
\* during the claim wait is not represented.)
INV_CloseTookSlice == (storeClosed /\ Budget > 0 /\ Due) => closeTaken > 0
=============================================================================
