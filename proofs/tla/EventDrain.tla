---------------------------- MODULE EventDrain ----------------------------
\* The story. A commit carries events that go out once it stands. Two things
\* must reach the drainer for that: the outcome, which the store (regolith)
\* queues when the commit lands, and the events, which the commit's owner
\* hands over. Whoever hands over also drains: it reads what is queued and
\* sends out what is complete. The store's callback only queues; it may not
\* run events itself.
\* The owner can be cancelled while its commit is still in flight. It hands
\* the events over then, before the outcome is there, and its drain finds
\* nothing complete. If the store is quiet, no later commit drains either. So
\* the cancelled owner looks whether the outcome was in, and when it was not
\* it leaves a task that waits for the outcome and drains.
\* What must never happen: the commit stands and its events never go out.
\* EventOrder.tla has the order of many commits; this has the one drain a
\* quiet store owes one commit.
\* Rust owners: crates/engine/storage/src/backends/regolith/event_order.rs
\* (EventOrder::bind: Lands and Signals; Binding's drop: Looks, HandsOver and
\* Leaves; EventOrder::drain, drain_once_ended: TaskDrains).
EXTENDS Naturals

\* Bug is "None" for the design, or the one guard a RED configuration breaks.
CONSTANT Bug

\* NoTask leaves no task behind; LookLate looks at the outcome after the
\* hand-over instead of before it.
ASSUME Bug \in {"None", "NoTask", "LookLate"}

VARIABLES
  queued,   \* the store queued the outcome
  signal,   \* the store said so, which it does after queueing
  owner,    \* the cancelled owner: "gone", "looked", "handed" or "done"
  saw,      \* the outcome was in when the owner looked
  task,     \* a task waits for the outcome
  sent      \* the events went out

\* Every variable, for steps that change nothing.
vars == <<queued, signal, owner, saw, task, sent>>

\* The owner was just cancelled and the commit is in flight.
Init ==
  /\ queued = FALSE /\ signal = FALSE     \* no outcome yet
  /\ owner = "gone" /\ saw = FALSE        \* it did nothing yet
  /\ task = FALSE /\ sent = FALSE         \* nothing waits, nothing went out

\* The commit lands: the store queues its outcome.
Lands ==
  /\ ~queued /\ queued' = TRUE            \* once
  /\ UNCHANGED <<signal, owner, saw, task, sent>>

\* Then it wakes whoever waits for the outcome.
Signals ==
  /\ queued /\ ~signal /\ signal' = TRUE  \* only after it is queued
  /\ UNCHANGED <<queued, owner, saw, task, sent>>

\* The owner looks whether the outcome is in, before it hands over. RED
\* LookLate skips this and looks in Leaves.
Looks ==
  /\ owner = "gone" /\ owner' = "looked"  \* its first step
  /\ saw' = signal                        \* what it saw
  /\ UNCHANGED <<queued, signal, task, sent>>

\* It hands its events over and drains: they go out if the outcome is queued.
HandsOver ==
  /\ owner = "looked" /\ owner' = "handed"  \* its second step
  /\ sent' = queued                         \* complete only with an outcome
  /\ UNCHANGED <<queued, signal, saw, task>>

\* It leaves a task when it saw no outcome. RED NoTask leaves none; RED
\* LookLate asks now, when the outcome may have come after its drain.
Leaves ==
  /\ owner = "handed" /\ owner' = "done"  \* its last step
  /\ task' = CASE Bug = "NoTask" -> FALSE       \* the planted bug
               [] Bug = "LookLate" -> ~signal   \* the planted bug
               [] OTHER -> ~saw                 \* the design
  /\ UNCHANGED <<queued, signal, saw, sent>>

\* The task wakes, drains and ends: outcome and events are both there.
TaskDrains ==
  /\ task /\ signal /\ task' = FALSE      \* woken by the signal
  /\ sent' = TRUE                         \* it finds both
  /\ UNCHANGED <<queued, signal, owner, saw>>

\* One step of the store, the owner or the task.
Next == Lands \/ Signals \/ Looks \/ HandsOver \/ Leaves \/ TaskDrains

\* Each of them gets on with it. The store lands the commit without its owner.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Every variable stays in its range.
INV_TypeOK ==
  /\ queued \in BOOLEAN /\ signal \in BOOLEAN /\ saw \in BOOLEAN  \* yes or no
  /\ task \in BOOLEAN /\ sent \in BOOLEAN                         \* yes or no
  /\ owner \in {"gone", "looked", "handed", "done"}               \* its steps

\* A commit that stands sends its events, though its owner is gone and nothing
\* else ever commits.
PROP_SentWithoutOwner == queued ~> sent
=============================================================================
