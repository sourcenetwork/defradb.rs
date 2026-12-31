---- MODULE TxnAbandon ----
\* The story. An open transaction waits in a slot. One task looks after it: it
\* takes messages from a mailbox, one at a time, and runs each request on the
\* transaction. Anyone may let the transaction go at any moment, for example
\* because the peer that opened it disconnected. That takes three steps: take
\* the transaction off the list, empty the slot, and post a last message, "it
\* was abandoned". A request may already be waiting in the mailbox, in front of
\* that last message. The task then meets the request first and finds the slot
\* empty.
\*
\* What must never happen:
\*   - the task is gone but the record still says "open": such a record is kept
\*     for good, so a peer that comes and goes fills the node's memory;
\*   - the task throws the last message away unread and then waits for it.
\*
\* Left out: a commit or a discard, which CommitOutcome and CommitResponseWait
\* model, the end of a transaction nobody used for too long, and how long a
\* finished record is kept, which is TxnOutcomeQuery's.
\*
\* The Rust code this models:
\*   - Request, Take, Empty, Post   crates/database/db/src/txn/owner/table.rs
\*                                  Table::send_request, Table::abandon
\*   - Handle, Leave, LastMessage   crates/database/db/src/txn/owner/actor.rs own
\*   - the record                   crates/database/db/src/txn/owner/mod.rs
\*                                  OutcomeStore::mark
EXTENDS Naturals, Sequences

CONSTANTS
  MaxRequests, \* how many requests may be sent
  Bug          \* "None" for the design; otherwise the one bug a RED config plants

\* Each RED value plants one bug:
\*   NoMark   a request that finds the slot empty ends the task without a word
\*            in the record
\*   Swallow  the task empties its mailbox without noticing the last message
ASSUME Bug \in {"None", "NoMark", "Swallow"}

VARIABLES
  listed,   \* TRUE while requests can find the transaction
  slot,     \* TRUE while the transaction waits in its slot
  mailbox,  \* the messages waiting, oldest first: "request" or "abandon"
  giver,    \* the one letting go: "none", "took", "emptied" or "posted"
  task,     \* the task: "serving", "leaving", "waiting" (for the last message) or "gone"
  heard,    \* TRUE once the task knows that nothing more will come
  record,   \* what the node says became of it: "open" or "aborted"
  requests  \* how many requests were sent

\* All of them, for steps that change nothing.
vars == <<listed, slot, mailbox, giver, task, heard, record, requests>>

\* An open transaction nobody uses, and an empty mailbox.
Init ==
  /\ listed = TRUE /\ slot = TRUE              \* it can be found, and it waits
  /\ mailbox = <<>> /\ requests = 0            \* nothing was sent
  /\ giver = "none"                            \* nobody lets go of it
  /\ task = "serving" /\ heard = FALSE         \* its task listens
  /\ record = "open"                           \* and it is open

\* A caller sends a request, which only finds a listed transaction.
Request ==
  /\ listed /\ requests < MaxRequests          \* found, and a bounded number
  /\ mailbox' = Append(mailbox, "request")     \* last in line
  /\ requests' = requests + 1                  \* counted
  /\ UNCHANGED <<listed, slot, giver, task, heard, record>>

\* Letting go, first step: off the list, so no later request finds it.
Take ==
  /\ listed /\ giver = "none"                  \* whoever takes it first
  /\ listed' = FALSE /\ giver' = "took"        \* it is this one's to end
  /\ UNCHANGED <<slot, mailbox, task, heard, record, requests>>

\* Second step: a transaction waiting in its slot is dropped at once.
Empty ==
  /\ giver = "took"                            \* after the first step
  /\ slot' = FALSE /\ giver' = "emptied"       \* nothing waits there now
  /\ UNCHANGED <<listed, mailbox, task, heard, record, requests>>

\* Third step: the last message, behind whatever is already waiting.
Post ==
  /\ giver = "emptied"                         \* after the second step
  /\ mailbox' = Append(mailbox, "abandon")     \* last in line
  /\ giver' = "posted"                         \* done
  /\ UNCHANGED <<listed, slot, task, heard, record, requests>>

\* The task takes the oldest message. A request that finds the transaction runs
\* and puts it back. One that finds an empty slot ends the task, and so does the
\* last message. The record then says "aborted" (RED NoMark: not for a request).
Handle ==
  /\ task = "serving" /\ mailbox # <<>>        \* something to take
  /\ mailbox' = Tail(mailbox)                  \* taken
  /\ LET message == Head(mailbox)              \* the oldest one
         ends == message = "abandon" \/ ~slot  \* whether the task ends on it
     IN /\ task' = IF ends THEN "leaving" ELSE "serving"  \* on, or towards the end
        /\ heard' = (message = "abandon")      \* it may be the last message
        /\ record' = IF ends /\ ~(Bug = "NoMark" /\ message = "request")
                       THEN "aborted" ELSE record  \* no commit ran
  /\ UNCHANGED <<listed, slot, giver, requests>>

\* The task leaves: it throws away what still waits. If the last message was
\* among it (RED Swallow: not noticed), nothing more comes and the task is done.
\* Otherwise that message is still on its way, and the task waits for it.
Leave ==
  /\ task = "leaving"                          \* it ended
  /\ heard' = (heard \/ (Bug # "Swallow" /\ \E i \in DOMAIN mailbox : mailbox[i] = "abandon"))
  /\ mailbox' = <<>>                           \* all thrown away
  /\ task' = IF heard' THEN "gone" ELSE "waiting"  \* done, or one message to come
  /\ UNCHANGED <<listed, slot, giver, record, requests>>

\* The last message arrives at a task that waited for it.
LastMessage ==
  /\ task = "waiting" /\ mailbox # <<>>        \* something came
  /\ mailbox' = Tail(mailbox)                  \* taken
  /\ task' = IF Head(mailbox) = "abandon" THEN "gone" ELSE "waiting"  \* the last one ends it
  /\ UNCHANGED <<listed, slot, giver, heard, record, requests>>

\* Any one step.
Next == Request \/ Take \/ Empty \/ Post \/ Handle \/ Leave \/ LastMessage

\* Requests and letting go may never come. What was begun is finished, and the
\* task keeps working.
Spec == /\ Init /\ [][Next]_vars               \* any order
        /\ WF_vars(Empty) /\ WF_vars(Post)     \* who takes it finishes letting go
        /\ WF_vars(Handle) /\ WF_vars(Leave) /\ WF_vars(LastMessage)  \* the task works

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ {listed, slot, heard} \subseteq BOOLEAN                   \* true or false
  /\ giver \in {"none", "took", "emptied", "posted"}           \* a known step
  /\ task \in {"serving", "leaving", "waiting", "gone"}        \* a known phase
  /\ record \in {"open", "aborted"}                            \* a known answer
  /\ requests \in 0..MaxRequests                               \* counted
  /\ \A i \in DOMAIN mailbox : mailbox[i] \in {"request", "abandon"}  \* known messages

\* Once the task ends, the record no longer says "open".
INV_EndIsRecorded == task # "serving" => record = "aborted"

\* A transaction somebody let go of ends, and its task with it.
PROP_AbandonEnds == (giver # "none") ~> (task = "gone")
====
