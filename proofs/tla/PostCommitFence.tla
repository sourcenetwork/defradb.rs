---- MODULE PostCommitFence ----
\* The story, in plain words. Two clients each hand a commit to the worker
\* that owns its transaction. Either client may stop waiting before the
\* answer; its commit is then fenced: the database counts it as still
\* landing, and new transactions wait until the count clears. Each commit
\* that lands runs post-commit work (settling owed reindexes) before its
\* owner lets go of the fence, and that work opens transactions of its own.
\*
\* The count holds two numbers: the fences still owed, and how many of those
\* are durable (their commit is in, only their post-commit work still runs).
\* Post-commit work first marks its own commit durable, then waits until
\* every owed fence is a durable one. A fence enters the durable half once,
\* when both its caller has left and its commit is marked durable, whichever
\* comes second; entering wakes every waiter.
\*
\* What must never happen:
\*   - post-commit work reads while a counted commit is not in yet
\*     (INV_WaitsForEveryOtherFence);
\*   - everyone waits on everyone, with work left to do: two abandoned
\*     commits whose post-commit work each waits for the other's fence, or
\*     post-commit work asleep after the change it waited for
\*     (INV_NeverStuck);
\*   - the count is left off zero once everything is over (INV_CountExact).
\*
\* Rust anchors (crates/database/db/src/txn/fence.rs unless named):
\*   | Raise, Swap       | Fence::abandon: CommitFences::raise, Fence::leave  |
\*   | Begin             | owner/actor.rs: the Finish arm commits, or drops   |
\*   |                   | an abandoned transaction unrun                     |
\*   | Landed            | CommitToken::landed (txn/registry/patches.rs,      |
\*   |                   | collections.rs, schemas.rs call it first)          |
\*   | Enter             | CommitFences::enter_durable (fetch_add, notify)    |
\*   | Look              | CommitFences::cleared_except(Some(token)), through |
\*   |                   | database/mod.rs DB::new_txn_after_commit           |
\*   | Finish            | Landing::drop -> Fence::finish, after the owner's  |
\*   |                   | `last(txn, fence.token())` (owner/actor.rs)        |

EXTENDS Integers

CONSTANTS
  Mode,         \* how post-commit work waits: "durable" (the code), "own", "none"
  WakeOnEnter   \* whether entering the durable half wakes the waiters

\* "durable": wait until every owed fence is durable (the code).
\* "own"    : RED, the old rule: wait for every fence but one's own.
\* "none"   : RED, do not wait at all.
ASSUME Mode \in {"durable", "own", "none"} /\ WakeOnEnter \in BOOLEAN

\* The two commits.
C == 1..2

VARIABLES
  caller,     \* each caller: "waiting", "raised" (count raised, not swapped), "left"
  st,         \* each commit's state word: the set of its bits
  owner,      \* each owner: "queued", "committed", "dropping", "finished"
  committed,  \* whether each commit is in the store
  pc,         \* each commit's post-commit work: "none", "run", "look", "asleep", "over"
  pend,       \* entries into the durable half decided but not added yet
  owed,       \* the count's low half: fences still owed
  dur,        \* the count's high half, read signed: durable fences
  lowered,    \* whether each caller's raise has been taken off the count
  waited,     \* each post-commit read: the fences counted when it read
  snap        \* each post-commit read: the commits its snapshot holds

vars == <<caller, st, owner, committed, pc, pend, owed, dur, lowered, waited, snap>>
\* Every variable, for stuttering steps.

\* Whether commit d's caller raise is still on the count.
Counted(d) == caller[d] \in {"raised", "left"} /\ ~lowered[d]

\* Wake every sleeping waiter: each looks again.
Wake == [d \in C |-> IF pc[d] = "asleep" THEN "look" ELSE pc[d]]

TypeOK ==
  \* every variable keeps its shape
  /\ caller \in [C -> {"waiting", "raised", "left"}]
  /\ st \in [C -> SUBSET {"abandoned", "done", "durable", "finished"}]
  /\ owner \in [C -> {"queued", "committed", "dropping", "finished"}]
  /\ committed \in [C -> BOOLEAN]
  /\ pc \in [C -> {"none", "run", "look", "asleep", "over"}]
  /\ pend \in [C -> 0..1] /\ lowered \in [C -> BOOLEAN]
  /\ owed \in 0..2 /\ dur \in -2..2
  /\ waited \in [C -> SUBSET C] /\ snap \in [C -> SUBSET C]

Init ==
  \* both callers wait, no owner has begun, the count is zero
  /\ caller = [c \in C |-> "waiting"] /\ st = [c \in C |-> {}]
  /\ owner = [c \in C |-> "queued"] /\ committed = [c \in C |-> FALSE]
  /\ pc = [c \in C |-> "none"] /\ pend = [c \in C |-> 0]
  /\ owed = 0 /\ dur = 0 /\ lowered = [c \in C |-> FALSE]
  /\ waited = [c \in C |-> {}] /\ snap = [c \in C |-> {}]

\* A caller stops waiting: it raises the count first.
Raise(c) ==
  /\ caller[c] = "waiting"
  /\ caller' = [caller EXCEPT ![c] = "raised"]
  /\ owed' = owed + 1
  /\ UNCHANGED <<st, owner, committed, pc, pend, dur, lowered, waited, snap>>

\* The caller's swap. If the owner was done first, it takes its raise back
\* and wakes the waiters. Otherwise it marks the word abandoned; if the commit
\* was already marked durable, this swap is the second of the two, so it
\* enters the fence in the durable half.
Swap(c) ==
  /\ caller[c] = "raised"
  /\ caller' = [caller EXCEPT ![c] = "left"]
  /\ IF "done" \in st[c]
       THEN /\ owed' = owed - 1
            /\ lowered' = [lowered EXCEPT ![c] = TRUE]
            /\ pc' = Wake
            /\ UNCHANGED <<st, pend>>
       ELSE /\ st' = [st EXCEPT ![c] = @ \cup {"abandoned"}]
            /\ pend' = [pend EXCEPT ![c] = IF "durable" \in st[c] THEN 1 ELSE 0]
            /\ UNCHANGED <<owed, lowered, pc>>
  /\ UNCHANGED <<owner, committed, dur, waited, snap>>

\* The entry into the durable half lands on the count, and wakes the waiters
\* (RED NoDurableWake forgets to).
Enter(c) ==
  /\ pend[c] = 1
  /\ pend' = [pend EXCEPT ![c] = 0]
  /\ dur' = dur + 1
  /\ pc' = IF WakeOnEnter THEN Wake ELSE pc
  /\ UNCHANGED <<caller, st, owner, committed, owed, lowered, waited, snap>>

\* The owner takes the commit: if its caller left already, it drops the
\* transaction unrun; otherwise it commits and post-commit work starts.
Begin(c) ==
  /\ owner[c] = "queued"
  /\ IF "abandoned" \in st[c]
       THEN /\ owner' = [owner EXCEPT ![c] = "dropping"]
            /\ UNCHANGED <<committed, pc>>
       ELSE /\ owner' = [owner EXCEPT ![c] = "committed"]
            /\ committed' = [committed EXCEPT ![c] = TRUE]
            /\ pc' = [pc EXCEPT ![c] = "run"]
  /\ UNCHANGED <<caller, st, pend, owed, dur, lowered, waited, snap>>

\* Post-commit work marks its own commit durable. If the caller had left,
\* this mark is the second of the two, so it enters the durable half.
Landed(c) ==
  /\ pc[c] = "run"
  /\ pc' = [pc EXCEPT ![c] = "look"]
  /\ st' = [st EXCEPT ![c] = @ \cup {"durable"}]
  /\ pend' = [pend EXCEPT ![c] =
               IF "abandoned" \in st[c] /\ "durable" \notin st[c] /\ "finished" \notin st[c]
                 THEN 1 ELSE @]
  /\ UNCHANGED <<caller, owner, committed, owed, dur, lowered, waited, snap>>

\* Whether post-commit work of commit c may open its transaction now.
Clear(c) ==
  CASE Mode = "durable" -> owed <= dur
    [] Mode = "own"     -> owed - (IF Counted(c) THEN 1 ELSE 0) = 0
    [] Mode = "none"    -> TRUE

\* Post-commit work looks at the count (armed for a wake first): it reads
\* if clear, and sleeps otherwise.
Look(c) ==
  /\ pc[c] = "look"
  /\ IF Clear(c)
       THEN /\ pc' = [pc EXCEPT ![c] = "over"]
            /\ waited' = [waited EXCEPT ![c] = {d \in C : Counted(d)}]
            /\ snap' = [snap EXCEPT ![c] = {d \in C : committed[d]}]
       ELSE /\ pc' = [pc EXCEPT ![c] = "asleep"]
            /\ UNCHANGED <<waited, snap>>
  /\ UNCHANGED <<caller, st, owner, committed, pend, owed, dur, lowered>>

\* The owner lets go of the fence, once post-commit work is over or the
\* transaction was dropped. If its caller had not left, it marks the word
\* done; otherwise it lowers the fence out of both halves at once (out of the
\* durable half only if the commit was marked durable), and wakes the waiters.
Finish(c) ==
  /\ \/ owner[c] = "committed" /\ pc[c] = "over"
     \/ owner[c] = "dropping"
  /\ owner' = [owner EXCEPT ![c] = "finished"]
  /\ IF "abandoned" \notin st[c]
       THEN /\ st' = [st EXCEPT ![c] = @ \cup {"done"}]
            /\ UNCHANGED <<owed, dur, lowered, pc>>
       ELSE /\ st' = [st EXCEPT ![c] = @ \cup {"finished"}]
            /\ owed' = owed - 1
            /\ dur' = dur - (IF "durable" \in st[c] THEN 1 ELSE 0)
            /\ lowered' = [lowered EXCEPT ![c] = TRUE]
            /\ pc' = Wake
  /\ UNCHANGED <<caller, committed, pend, waited, snap>>

Next ==
  \E c \in C :
    \* any caller may leave, any owner and post-commit work may move
    \/ Raise(c) \/ Swap(c) \/ Enter(c) \/ Begin(c)
    \/ Landed(c) \/ Look(c) \/ Finish(c)

Spec == Init /\ [][Next]_vars
\* The model runs those steps.

\* Everything is over: both owners finished, no caller mid-leave, no entry
\* in flight.
Over == \A c \in C : owner[c] = "finished" /\ caller[c] \in {"waiting", "left"} /\ pend[c] = 0

\* Promise: post-commit work reads only once every counted commit is in.
INV_WaitsForEveryOtherFence ==
  \A c \in C : pc[c] = "over" => waited[c] \subseteq snap[c]

\* Promise: some step can always run until everything is over.
INV_NeverStuck == Over \/ ENABLED Next

\* Promise: once everything is over, both halves of the count are zero.
INV_CountExact == Over => owed = 0 /\ dur = 0
====
