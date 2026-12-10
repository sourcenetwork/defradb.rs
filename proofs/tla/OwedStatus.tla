---- MODULE OwedStatus ----
\* The story: writes ask one background task to do the work they owe. Someone
\* reads the status to see whether a target still waits. The answer comes from
\* two places: the requests, which writes add to and the task takes from, and
\* the board, which the task publishes as one whole. A target with work moves
\* from the requests to the board when a pass takes it, and back when its turn
\* leaves work, so a read of one place and then the other can miss it in both.
\*
\* The task puts a target on the board before it takes the request, and asks
\* again before it takes the target off the board. So at every moment a target
\* that waits is in one of the two. The read takes the board, then the
\* requests, and starts again if the board was published meanwhile.
\*
\* Who acts: writes, the task, and one reader, each a step at a time. One
\* target is enough: the read asks the same question of each.
\*
\* This is about one lane. OwedHandover.tla is about a target that moves between
\* a lane and the router in front of it.
\*
\* What must never happen: a read says nothing waits although the target owed
\* work at every moment of that read.
\*
\* Code it models:
\*   crates/database/db/src/owed/pass.rs      pass (the board shown before the requests are taken)
\*   crates/database/db/src/owed/requests.rs  Requests::take (shows, then removes), request, defer
\*   crates/database/db/src/owed/status.rs    Board::with (reads again if the board changed), status
EXTENDS Naturals

CONSTANTS
  MaxWrites,  \* how many writes may commit
  MaxMore,    \* how many turns may leave work
  Take,       \* "ShowFirst": on the board, then out of the requests | "TakeFirst": the other way round
  Read        \* "Same": the read holds for one board | "Once": the board is read once and trusted

\* Each switch takes one of its values.
ASSUME Take \in {"ShowFirst", "TakeFirst"}
ASSUME Read \in {"Same", "Once"}

VARIABLES
  writes,     \* how many writes committed
  mores,      \* how many turns left work
  owes,       \* whether the target owes work someone asked for
  asked,      \* whether the target is in the requests
  shown,      \* whether the board shows the target
  version,    \* how many times the board was published
  pc,         \* the task: "Wait", "Show", "Take", "Turn" or "Hide"
  reader,     \* the read: "Idle", "Board" (it has the board), "Both" (and the requests) or "Done"
  gotShown,   \* what the read's board showed
  gotVersion, \* which board it was
  gotAsked,   \* what the read's requests held
  calm        \* whether the target owed nothing at some moment of the read

\* Every variable.
vars == <<writes, mores, owes, asked, shown, version, pc, reader, gotShown, gotVersion, gotAsked, calm>>

\* What the read keeps, for the steps that are not its own.
got == <<reader, gotShown, gotVersion, gotAsked>>

\* Nothing is owed, the board is blank and nobody reads.
Init ==
  /\ writes = 0 /\ mores = 0             \* nothing happened yet
  /\ owes = FALSE /\ asked = FALSE       \* no work, no request
  /\ shown = FALSE /\ version = 0        \* a blank board
  /\ pc = "Wait"                         \* the task is asleep
  /\ reader = "Idle"                     \* nobody reads
  /\ gotShown = FALSE /\ gotVersion = 0 /\ gotAsked = FALSE   \* so nothing was read
  /\ calm = TRUE                         \* and nothing is owed

\* A write commits: it owes work and asks for it.
Write ==
  /\ writes < MaxWrites                  \* a bounded number of writes
  /\ writes' = writes + 1                \* one more
  /\ owes' = TRUE /\ asked' = TRUE       \* work, and the request for it
  /\ UNCHANGED <<mores, shown, version, pc>>
  /\ UNCHANGED got

\* The task wakes for the request.
Wake ==
  /\ pc = "Wait" /\ asked                \* asleep, and asked
  /\ pc' = IF Take = "ShowFirst" THEN "Show" ELSE "Take"   \* the bug takes before it shows
  /\ UNCHANGED <<writes, mores, owes, asked, shown, version>>
  /\ UNCHANGED got

\* The task publishes a board that shows the target.
Show ==
  /\ pc = "Show"                         \* time to show
  /\ shown' = TRUE /\ version' = version + 1   \* a new board
  /\ pc' = IF Take = "ShowFirst" THEN "Take" ELSE "Turn"   \* then the other half, or the turn
  /\ UNCHANGED <<writes, mores, owes, asked>>
  /\ UNCHANGED got

\* The task takes the request.
TakeRequest ==
  /\ pc = "Take"                         \* time to take
  /\ asked' = FALSE                      \* it leaves the requests
  /\ pc' = IF Take = "ShowFirst" THEN "Turn" ELSE "Show"   \* then the turn, or the other half
  /\ UNCHANGED <<writes, mores, owes, shown, version>>
  /\ UNCHANGED got

\* The turn does all the work there is.
DoesAll ==
  /\ pc = "Turn"                         \* the turn runs
  /\ owes' = FALSE                       \* nothing is owed any more
  /\ pc' = "Hide"                        \* the target was visited
  /\ UNCHANGED <<writes, mores, asked, shown, version>>
  /\ UNCHANGED got

\* The turn leaves work and asks for it again.
LeavesWork ==
  /\ pc = "Turn" /\ mores < MaxMore      \* the turn runs, a bounded number of times
  /\ mores' = mores + 1                  \* one more
  /\ asked' = TRUE                       \* asked again, before the board changes
  /\ pc' = "Hide"                        \* the target was visited
  /\ UNCHANGED <<writes, owes, shown, version>>
  /\ UNCHANGED got

\* The task publishes a board without the target.
Hide ==
  /\ pc = "Hide"                         \* the target was visited
  /\ shown' = FALSE /\ version' = version + 1   \* a new board
  /\ pc' = "Wait"                        \* asleep again
  /\ UNCHANGED <<writes, mores, owes, asked>>
  /\ UNCHANGED got

\* The read takes the board.
ReadBoard ==
  /\ reader = "Idle"                     \* a read starts, or starts again
  /\ gotShown' = shown /\ gotVersion' = version   \* it keeps the board
  /\ reader' = "Board"                   \* the requests are next
  /\ UNCHANGED gotAsked
  /\ UNCHANGED <<writes, mores, owes, asked, shown, version, pc>>

\* The read takes the requests.
ReadAsked ==
  /\ reader = "Board"                    \* it has the board
  /\ gotAsked' = asked                   \* it keeps what the requests hold
  /\ reader' = "Both"                    \* it has both
  /\ UNCHANGED <<gotShown, gotVersion>>
  /\ UNCHANGED <<writes, mores, owes, asked, shown, version, pc>>

\* The read answers, or starts again because the board changed meanwhile.
Answer ==
  /\ reader = "Both"                     \* it has both
  /\ reader' = IF Read = "Once" \/ gotVersion = version THEN "Done" ELSE "Idle"   \* the bug trusts any board
  /\ UNCHANGED <<gotShown, gotVersion, gotAsked>>
  /\ UNCHANGED <<writes, mores, owes, asked, shown, version, pc>>

\* The next read starts from scratch.
Again ==
  /\ reader = "Done"                     \* the last one answered
  /\ reader' = "Idle"                    \* nobody reads
  /\ UNCHANGED <<gotShown, gotVersion, gotAsked>>
  /\ UNCHANGED <<writes, mores, owes, asked, shown, version, pc>>

\* Any one step happens next. A read that starts looks at that moment only,
\* every other step adds its own moment to the read.
Next ==
  \/ ReadBoard /\ calm' = ~owes          \* the first moment of a read
  \/ /\ \/ Write \/ Wake \/ Show \/ TakeRequest \/ DoesAll \/ LeavesWork \/ Hide
        \/ ReadAsked \/ Answer \/ Again
     /\ calm' = (calm \/ ~owes')         \* one more moment

\* Start in Init, take any steps.
Spec == Init /\ [][Next]_vars

\* A target that owes asked-for work is in the requests or on the board.
INV_Somewhere == owes => (asked \/ shown)

\* A read that says nothing waits met a moment when nothing was owed.
INV_NoFalseCalm == (reader = "Done" /\ ~gotShown /\ ~gotAsked) => calm
====
