---- MODULE WorkerTurn ----
\* The story, in plain words.
\*
\* A worker runs in rounds called turns. Each turn it takes the jobs other
\* threads left in its inbox, then polls the tasks that are ready to run, one
\* after another, then fires its due timers, and starts the next turn. A task
\* that yields often (a long scan that spends a budget) is ready again right
\* after each of its polls, so the worker could keep polling it all turn long.
\* Each poll is short, so the stuck-poll monitor never marks the worker, and
\* routing keeps sending it jobs. Those jobs sit in the inbox until the turn
\* ends.
\*
\* Two limits end the polling part of a turn:
\*   * run_batch: at most that many polls per turn;
\*   * turn_slice: the turn stops after the first poll that started at least a
\*     slice after the turn's first poll. The worker reads no extra clock for
\*     this: it uses the start time each poll already reads.
\*
\* A tiny example. The slice is 2 time units, each poll takes 1 or 2 units, and
\* run_batch is 6. The turn's first poll starts at 0, the next at 2: that one
\* started a slice after the first, so the turn ends when it returns, at 4 at
\* the latest. A job pushed at time 0, just after the inbox was taken, is taken
\* at 4. Without the slice the turn could run six polls of 2 units, and the
\* job would wait 12.
\*
\* What must never happen:
\*   1. a job waits in the inbox longer than one slice plus two polls (the
\*      poll running when the slice is spent, and the one that started then)
\*      - INV_InboxWaitBounded;
\*   2. a turn ends without polling anything while a task is ready, so ready
\*      tasks could wait forever - INV_TurnPollsOne;
\*   3. a turn stops polling early: before run_batch polls, with a task still
\*      ready, and before its own slice was spent - INV_TurnUsesItsSlice;
\*   4. a turn runs more than run_batch polls - INV_RunBatch.
\*
\* What is left out: more than one yielding task, an inbox holding more jobs
\* than one turn takes, and the time a job taken from the inbox waits in the
\* ready queue; the bound below is claimed for none of them. Also left out:
\* the hook polled between tasks (it runs in the same time the model gives
\* each poll), timers (they fire where the turn ends, so the
\* bound on the inbox is theirs too), and the stuck-poll monitor (it watches
\* one poll at a time, and no poll here is long).
\*
\* Correspondence with the Rust code (crates/foundation/workers/src/):
\*
\*   | Model           | Rust                                                     |
\*   |-----------------|----------------------------------------------------------|
\*   | inbox           | worker/shared.rs WorkerShared::push / take: the jobs     |
\*   |                 | other threads sent, each with the time it was pushed     |
\*   | ready           | worker/signal.rs Signal ready queue, first in first out; |
\*   |                 | "S" is a task that yields after every poll, "J" a job    |
\*   |                 | that finishes in one poll                                |
\*   | Arrive          | Pool::submit from another thread -> WorkerShared::push   |
\*   | TakeInbox       | worker/run.rs Worker::turn, the inbox loop, then         |
\*   |                 | Local::start putting each job's task on the ready queue  |
\*   | Poll            | worker/run.rs Worker::turn, one pass of the run loop:    |
\*   |                 | worker/local.rs Local::poll reads the start time         |
\*   |                 | (poll_start) and polls; the yielding task wakes itself   |
\*   | batchStart      | worker/run.rs Worker::turn `batch_start`, the first      |
\*   |                 | poll's start, reset each turn (RED: kept across turns)   |
\*   | EndBatch        | the run loop's exit, then the timers firing in           |
\*   |                 | worker/run.rs Worker::turn                               |
\*   | Slice           | config/mod.rs Config::turn_slice (default 1 ms)          |
\*   | RunBatch        | config/mod.rs Config::run_batch (default 64)             |
\*   | SliceBreak      | worker/run.rs Worker::turn: `if started - first >=       |
\*   |                 | slice { break }` (RED: no such break)                    |
\*   | BreakAfterPoll  | that check runs after the poll (RED: before it, on a     |
\*   |                 | clock read before polling)                               |
\*   | StartPerTurn    | `let mut batch_start = None` inside Worker::turn (RED:   |
\*   |                 | the first start of an earlier turn)                      |
\*   | RunBatchCap     | `while polled < local.tuning.run_batch` (RED: no cap)    |
\*   | turnFirst,      | ghosts: no Rust value; they record what the invariants   |
\*   | emptyTurn,      | judge when a turn's polling ends                         |
\*   | earlyEnd, brk   |                                                          |
EXTENDS Integers, Sequences

CONSTANTS
  Slice,         \* turn_slice, in model time units
  MaxPoll,       \* the longest one poll can take
  RunBatch,      \* run_batch: polls a turn may run at most
  InboxBatch,    \* inbox jobs a turn takes at most
  MaxJobs,       \* how many jobs other threads send in the whole run
  MaxTime,       \* where the run stops, to keep the state space finite
  SliceBreak,    \* guard: the turn ends once its slice is spent
  BreakAfterPoll,\* guard: that check runs after a poll, never before one
  StartPerTurn,  \* guard: the slice is timed from this turn's first poll
  RunBatchCap    \* guard: a turn runs at most RunBatch polls

VARIABLES
  now,        \* the pool clock
  phase,      \* "inbox": the turn is about to take its inbox; "poll": polling
  inbox,      \* the times the jobs still in the inbox were pushed, oldest first
  ready,      \* the ready queue, first in first out
  sent,       \* how many jobs other threads have sent so far
  polled,     \* polls this turn has run
  batchStart, \* the start the slice is timed from; -1 when none yet
  turnFirst,  \* ghost: this turn's first poll start; -1 before it
  lastStart,  \* the start of the last poll
  brk,        \* the slice check said stop after the last poll
  emptyTurn,  \* ghost: some turn ended with a ready task and no poll
  earlyEnd    \* ghost: some turn ended early, its slice unspent

\* Every variable, for the stuttering steps Spec allows.
vars == <<now, phase, inbox, ready, sent, polled, batchStart, turnFirst,
          lastStart, brk, emptyTurn, earlyEnd>>

\* The longest a job may wait in the inbox: a turn's polls start before the
\* slice is spent (the last of them at Slice - 1 at the latest), that poll
\* runs up to MaxPoll, the poll that starts then runs up to MaxPoll more, and
\* the next turn takes the inbox at once. The bound is on the time in the
\* inbox only, for the case modeled here: one yielding task, and never more
\* jobs waiting than one turn takes (MaxJobs <= InboxBatch in every config).
\* A job behind a backlog of more than InboxBatch waits more turns, and a job
\* taken waits again in the ready queue behind the tasks already there.
Bound == Slice + 2 * MaxPoll - 1

\* The worker starts at time 0 with the yielding task ready and nothing sent.
Init ==
  /\ now = 0
  /\ phase = "inbox"
  /\ inbox = <<>>
  /\ ready = <<"S">>
  /\ sent = 0
  /\ polled = 0
  /\ batchStart = -1
  /\ turnFirst = -1
  /\ lastStart = 0
  /\ brk = FALSE
  /\ emptyTurn = FALSE
  /\ earlyEnd = FALSE

\* Another thread pushes a job at the current time, between two of the
\* worker's steps (a push never interrupts a poll's effect on the worker).
Arrive ==
  /\ sent < MaxJobs
  /\ now < MaxTime
  /\ inbox' = Append(inbox, now)
  /\ sent' = sent + 1
  /\ UNCHANGED <<now, phase, ready, polled, batchStart, turnFirst, lastStart,
                 brk, emptyTurn, earlyEnd>>

\* How many inbox jobs this turn takes.
Taken == IF Len(inbox) < InboxBatch THEN Len(inbox) ELSE InboxBatch

\* The turn takes up to InboxBatch jobs; each job's task joins the ready
\* queue behind the tasks already there. Polling starts afresh.
TakeInbox ==
  /\ phase = "inbox"
  /\ now < MaxTime
  /\ ready' = ready \o [i \in 1..Taken |-> "J"]
  /\ inbox' = SubSeq(inbox, Taken + 1, Len(inbox))
  /\ phase' = "poll"
  /\ polled' = 0
  /\ turnFirst' = -1
  /\ brk' = FALSE
  \* The code's batch_start starts unset each turn; the RED keeps the old one.
  /\ batchStart' = IF StartPerTurn THEN -1 ELSE batchStart
  /\ UNCHANGED <<now, sent, lastStart, emptyTurn, earlyEnd>>

\* The RED check made before a poll, on a clock read then: with nothing
\* polled yet it times from now, so a zero slice is spent before any poll.
SpentBefore ==
  /\ SliceBreak
  /\ ~BreakAfterPoll
  /\ now - (IF batchStart = -1 THEN now ELSE batchStart) >= Slice

\* Whether the run loop may poll once more.
MayPoll ==
  /\ ready /= <<>>
  /\ ~brk
  /\ (RunBatchCap => polled < RunBatch)
  /\ ~SpentBefore

\* One poll: the head of the ready queue runs for d units. The yielding task
\* goes back to the tail; a job finishes. The poll's start is the time the
\* slice check reads.
Poll ==
  /\ phase = "poll"
  /\ now < MaxTime
  /\ MayPoll
  /\ \E d \in 1..MaxPoll :
       LET start == now
           first == IF batchStart = -1 THEN start ELSE batchStart
       IN /\ now' = now + d
          /\ ready' = IF Head(ready) = "S" THEN Append(Tail(ready), "S")
                                           ELSE Tail(ready)
          /\ polled' = polled + 1
          /\ batchStart' = first
          /\ turnFirst' = IF turnFirst = -1 THEN start ELSE turnFirst
          /\ lastStart' = start
          \* The code's check, after the poll: this poll started a slice or
          \* more after the first.
          /\ brk' = (SliceBreak /\ BreakAfterPoll /\ start - first >= Slice)
  /\ UNCHANGED <<phase, inbox, sent, emptyTurn, earlyEnd>>

\* The run loop ends (no ready task, the batch is full, or the slice check
\* said stop); timers fire, which takes no model time, and the next turn
\* begins. The ghosts record how this turn ended.
EndBatch ==
  /\ phase = "poll"
  /\ ~MayPoll
  /\ phase' = "inbox"
  \* A ready task, yet no poll this turn.
  /\ emptyTurn' = (emptyTurn \/ (ready /= <<>> /\ polled = 0))
  \* A ready task and room in the batch, yet this turn's own slice unspent.
  /\ earlyEnd' = (earlyEnd \/
                   (/\ ready /= <<>>
                    /\ polled < RunBatch
                    /\ (turnFirst = -1 \/ lastStart - turnFirst < Slice)))
  /\ UNCHANGED <<now, inbox, ready, sent, polled, batchStart, turnFirst,
                 lastStart, brk>>

\* Each step is a job arriving, the turn taking its inbox, one poll, or the
\* end of the turn's polling.
Next == Arrive \/ TakeInbox \/ Poll \/ EndBatch

\* The worker starts as Init says and then takes Next steps, or stands still.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of the right kind.
TypeOK ==
  /\ now \in 0..(MaxTime + MaxPoll)
  /\ phase \in {"inbox", "poll"}
  /\ \A i \in 1..Len(inbox) : inbox[i] \in 0..MaxTime
  /\ \A i \in 1..Len(ready) : ready[i] \in {"S", "J"}
  /\ sent \in 0..MaxJobs
  /\ polled \in Nat
  /\ batchStart \in -1..(MaxTime + MaxPoll)
  /\ turnFirst \in -1..(MaxTime + MaxPoll)
  /\ brk \in BOOLEAN
  /\ emptyTurn \in BOOLEAN
  /\ earlyEnd \in BOOLEAN

\* No job waits in the inbox longer than one slice and two polls.
INV_InboxWaitBounded == \A i \in 1..Len(inbox) : now - inbox[i] <= Bound

\* No turn ends without a poll while a task is ready.
INV_TurnPollsOne == ~emptyTurn

\* No turn stops polling before its batch is full, with a task ready, while
\* its own slice is unspent.
INV_TurnUsesItsSlice == ~earlyEnd

\* No turn runs more than run_batch polls.
INV_RunBatch == polled <= RunBatch
====
