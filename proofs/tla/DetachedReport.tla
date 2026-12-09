---- MODULE DetachedReport ----
\* The story: someone asks the database to build an index. The database
\* hands the build to a task of its own, so the build finishes even if the
\* caller stops waiting, and the caller waits for the task's answer. The
\* task holds the database while it works. Once the answer is in, the
\* caller closes the database, lets go of it, and opens the same directory
\* again. The directory stays locked while anyone still holds the database.
\*
\* Who acts: the task (doing the work, then letting go of the database and
\* sending its answer, in one order or the other) and the caller (waiting
\* for the answer, closing, letting go, and opening again). A database with
\* a worker pool of its own stops that pool when it closes, and the stop
\* waits for every task on it; one without a pool has nothing that waits.
\*
\* What must never happen:
\*   - the caller opens the directory again while the task still holds the
\*     database, and the open finds the directory locked.
\*
\* Code it models:
\*   crates/database/db/src/database/spawn.rs  spawn_reported (awaits the work,
\*       which drops it and all it holds, then sends the answer)
\*   crates/database/db/src/index/create.rs  DB::backfill_defined_index,
\*   crates/database/db/src/index/drop.rs  DB::drop_index,
\*   crates/database/db/src/index/in_txn.rs  DB::create_index_in, DB::drop_index_in
\*       (each waits for the answer of a task spawn_reported started)
\*   crates/database/db/src/database/mod.rs  DB::close (stops the pool only
\*       when the database has one)
EXTENDS Naturals

CONSTANTS
  ReleaseFirst, \* TRUE: the task lets go of the database before it answers | FALSE: it answers first
  Pooled        \* TRUE: the database has a pool, and its close waits for every task | FALSE: nothing waits

\* Each switch is a yes or a no.
ASSUME ReleaseFirst \in BOOLEAN
ASSUME Pooled \in BOOLEAN

VARIABLES
  task,      \* the task: "working", "half" (did one of its two last steps) or "ended"
  held,      \* TRUE while the task holds the database
  answered,  \* TRUE once the task sent its answer
  caller     \* the caller: "waiting", "returned", "closed", "reopened" or "locked" (the open failed)

vars == <<task, held, answered, caller>>  \* every variable

TypeOK ==
  /\ task \in {"working", "half", "ended"}                                    \* a known stage
  /\ held \in BOOLEAN                                                         \* a flag
  /\ answered \in BOOLEAN                                                     \* a flag
  /\ caller \in {"waiting", "returned", "closed", "reopened", "locked"}        \* a known stage

Init ==
  /\ task = "working"     \* the build runs
  /\ held = TRUE          \* holding the database
  /\ answered = FALSE     \* no answer yet
  /\ caller = "waiting"   \* the caller waits for it

\* The work is done; the task does the first of its two last steps: lets go
\* of the database (ReleaseFirst) or sends its answer.
TaskFirst ==
  /\ task = "working"                               \* still working
  /\ task' = "half"                                 \* one step left
  /\ IF ReleaseFirst
     THEN /\ held' = FALSE /\ UNCHANGED answered    \* lets go first
     ELSE /\ answered' = TRUE /\ UNCHANGED held     \* answers first
  /\ UNCHANGED caller

\* The task does the other step and has ended.
TaskSecond ==
  /\ task = "half"                                  \* one step left
  /\ task' = "ended"                                \* nothing left
  /\ held' = FALSE                                  \* it holds nothing now
  /\ answered' = TRUE                               \* and has answered
  /\ UNCHANGED caller

\* The answer wakes the caller, and its call returns.
Return ==
  /\ caller = "waiting"          \* waiting for the answer
  /\ answered                    \* which came
  /\ caller' = "returned"        \* the call returned
  /\ UNCHANGED <<task, held, answered>>

\* The caller closes the database. With a pool, the close stops it, and the
\* stop waits until every task on it has ended.
Close ==
  /\ caller = "returned"                \* the call returned
  /\ Pooled => task = "ended"           \* a pool's stop waits for the task
  /\ caller' = "closed"                 \* the database is closed
  /\ UNCHANGED <<task, held, answered>>

\* The caller lets go of the database and opens its directory again. The
\* directory is still locked if the task still holds the database.
Reopen ==
  /\ caller = "closed"                                  \* closed and let go
  /\ caller' = IF held THEN "locked" ELSE "reopened"    \* the open's verdict
  /\ UNCHANGED <<task, held, answered>>

\* Any one thing happens.
Next == TaskFirst \/ TaskSecond \/ Return \/ Close \/ Reopen

\* Fairness: the task keeps going and the caller keeps going; no step that
\* can happen waits forever.
Spec ==
  /\ Init                                        \* start
  /\ [][Next]_vars                               \* then take steps
  /\ WF_vars(TaskFirst) /\ WF_vars(TaskSecond)   \* the task moves
  /\ WF_vars(Return) /\ WF_vars(Close)           \* the caller moves
  /\ WF_vars(Reopen)                             \* and opens again

\* ---- What must hold ----

\* Opening the directory again never finds it locked by the task.
INV_ReopenFindsDirectoryFree == caller # "locked"

\* The caller always gets to open the directory again.
LIVE_Reopens == <>(caller = "reopened")

====
