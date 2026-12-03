---------------- MODULE DeferredVectorPendingLimit ----------------
\* The story: a deferred vector index keeps a pending set, one entry per
\* document whose latest write the graph has not taken yet. A drain applies
\* entries and deletes them. With `deferred: {pendingLimit: L}`, L > 0, a write
\* that would give a document its first pending entry is refused when the
\* pending set it can see already holds L documents. A write to a document that
\* already has an entry replaces it and is never refused for the limit.
\*
\* Who acts: writers, each an explicit transaction made of statements; the
\* drain; and a crash that loses every open transaction.
\*
\* A transaction sees the entries committed when it began (its snapshot) plus
\* its own writes. A statement that fails, the limit's refusal included, rolls
\* back to its savepoint: its writes go, earlier statements' writes stay. A
\* commit makes the transaction's writes stored; an abort or a crash drops
\* them. Writers do not see each other's uncommitted entries, so the limit is
\* soft: two writers that start together can both take the last room.
\*
\* The count admission reads is the thing this model is about. The design
\* (Admission = "Stored") derives it from the pending set itself, as the
\* transaction sees it, so nothing has to be given back when work is undone.
\* The earlier design (Admission = "External") kept a node-wide counter beside
\* the store: a write took a reservation, registered a callback to return it
\* on abort, and a commit turned it into a stored count. A statement rollback
\* drops the callbacks registered since its savepoint without running them,
\* so the reservation never came back.
\*
\* What must never happen: once no transaction is open, the count admission
\* reads differs from the number of stored entries (INV_NoLeakedReservation);
\* the count differs from the stored set at any time (INV_CountIsStoredSet);
\* the stored set passes the limit by more than the writers that ran at once
\* could each add (INV_OvershootBounded).
\*
\* Code it models:
\*   crates/database/db/src/index/vector/index/deferred.rs  VectorIndex::landing (the admission:
\*                                            count_pending_up_to, then holds_pending)
\*   crates/database/db/src/index/vector/pending/mod.rs  count_pending_up_to, holds_pending (scans
\*                                            that validate nothing and see the transaction's
\*                                            own writes), count_pending (the listing's count)
\*   crates/database/db/src/index/vector/index.rs  VectorIndex::save, delete (a refusal is the
\*                                            statement's error, so it rolls back to its savepoint)
\*   crates/database/db/src/index/vector/pending/drain.rs  DeferredVector::apply (the drain deletes
\*                                            the entries it applied)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Nodes,      \* the documents, one pending entry at most each
  Txns,       \* the writers' transactions
  Limit,      \* the index's positive pendingLimit
  MaxWrites,  \* how many write attempts happen in all, so the counter stays finite
  Admission   \* "Stored": the design | "External": the old reservation | "Unguarded": no check

\* The admission rule is one of the three explored.
ASSUME Admission \in {"Stored", "External", "Unguarded"}
\* The limit is positive: zero and negative limits never count (proofs/lean/VectorPendingLimit).
ASSUME Limit \in Nat \ {0}
\* The write budget is a natural number.
ASSUME MaxWrites \in Nat

VARIABLES
  stored,    \* the committed pending entries: what the store holds
  open,      \* each transaction: whether it is running
  snap,      \* each transaction: the stored entries it saw when it began
  done,      \* each transaction: entries written by its finished statements
  stmt,      \* each transaction: entries written by its running statement
  reserved,  \* External only: the node-wide counter admission reads
  doneRes,   \* External only: reservations whose abort callback survives
  stmtRes,   \* External only: reservations whose callback the running statement registered
  writes     \* how many write attempts have happened

\* Every variable, for stuttering.
vars == <<stored, open, snap, done, stmt, reserved, doneRes, stmtRes, writes>>

\* The pending set transaction t sees: its snapshot and its own writes.
View(t) == snap[t] \cup done[t] \cup stmt[t]

\* The count a write in transaction t compares with the limit.
SeenCount(t) == IF Admission = "External" THEN reserved ELSE Cardinality(View(t))

\* The count a write that starts now would read before writing anything.
AdmissionCount == IF Admission = "External" THEN reserved ELSE Cardinality(stored)

\* Every variable stays in its range.
TypeOK ==
  /\ stored \subseteq Nodes
  /\ open \in [Txns -> BOOLEAN]
  /\ snap \in [Txns -> SUBSET Nodes]
  /\ done \in [Txns -> SUBSET Nodes]
  /\ stmt \in [Txns -> SUBSET Nodes]
  /\ reserved \in Nat
  /\ doneRes \in [Txns -> Nat]
  /\ stmtRes \in [Txns -> Nat]
  /\ writes \in 0..MaxWrites

\* Nothing pending, nothing open, nothing reserved.
Init ==
  /\ stored = {}
  /\ open = [t \in Txns |-> FALSE]
  /\ snap = [t \in Txns |-> {}]
  /\ done = [t \in Txns |-> {}]
  /\ stmt = [t \in Txns |-> {}]
  /\ reserved = 0
  /\ doneRes = [t \in Txns |-> 0]
  /\ stmtRes = [t \in Txns |-> 0]
  /\ writes = 0

\* Transaction t begins on a snapshot of the stored entries.
Begin(t) ==
  /\ ~open[t]
  /\ open' = [open EXCEPT ![t] = TRUE]
  /\ snap' = [snap EXCEPT ![t] = stored]
  /\ done' = [done EXCEPT ![t] = {}]
  /\ stmt' = [stmt EXCEPT ![t] = {}]
  /\ doneRes' = [doneRes EXCEPT ![t] = 0]
  /\ stmtRes' = [stmtRes EXCEPT ![t] = 0]
  /\ UNCHANGED <<stored, reserved, writes>>

\* The running statement of t fails: its writes go back to the savepoint, and
\* callbacks it registered are dropped unrun, so an External reservation
\* taken in it is never returned.
RollBackStatement(t) ==
  /\ stmt' = [stmt EXCEPT ![t] = {}]
  /\ stmtRes' = [stmtRes EXCEPT ![t] = 0]

\* The running statement of t writes document n.
Write(t, n) ==
  /\ open[t]
  /\ writes < MaxWrites
  /\ writes' = writes + 1
  /\ LET fresh == n \notin View(t)
         \* Whether the admission rule lets the write add its entry.
         admitted == \/ ~fresh
                     \/ Admission = "Unguarded"
                     \/ SeenCount(t) < Limit
     IN IF admitted
        THEN \* The entry is written; a fresh External write takes a reservation.
             /\ stmt' = [stmt EXCEPT ![t] = @ \cup {n}]
             /\ IF Admission = "External" /\ fresh
                THEN /\ reserved' = reserved + 1
                     /\ stmtRes' = [stmtRes EXCEPT ![t] = @ + 1]
                ELSE UNCHANGED <<reserved, stmtRes>>
             /\ UNCHANGED <<stored, open, snap, done, doneRes>>
        ELSE \* The refusal fails the statement, which rolls back.
             /\ RollBackStatement(t)
             /\ UNCHANGED <<stored, open, snap, done, reserved, doneRes>>

\* The running statement of t fails for any other reason.
FailStatement(t) ==
  /\ open[t]
  /\ stmt[t] /= {}
  /\ RollBackStatement(t)
  /\ UNCHANGED <<stored, open, snap, done, reserved, doneRes, writes>>

\* The running statement of t succeeds: its writes and callbacks stay.
EndStatement(t) ==
  /\ open[t]
  /\ stmt[t] /= {}
  /\ done' = [done EXCEPT ![t] = @ \cup stmt[t]]
  /\ stmt' = [stmt EXCEPT ![t] = {}]
  /\ doneRes' = [doneRes EXCEPT ![t] = @ + stmtRes[t]]
  /\ stmtRes' = [stmtRes EXCEPT ![t] = 0]
  /\ UNCHANGED <<stored, open, snap, reserved, writes>>

\* Transaction t commits between statements: its entries are stored, and an
\* External reservation becomes part of the stored count.
Commit(t) ==
  /\ open[t]
  /\ stmt[t] = {}
  /\ stored' = stored \cup done[t]
  /\ open' = [open EXCEPT ![t] = FALSE]
  /\ doneRes' = [doneRes EXCEPT ![t] = 0]
  /\ UNCHANGED <<snap, done, stmt, reserved, stmtRes, writes>>

\* Transaction t is discarded: its writes go, and every abort callback still
\* registered returns its reservation.
Abort(t) ==
  /\ open[t]
  /\ open' = [open EXCEPT ![t] = FALSE]
  /\ reserved' = IF reserved >= doneRes[t] + stmtRes[t]
                  THEN reserved - (doneRes[t] + stmtRes[t])
                  ELSE 0
  /\ doneRes' = [doneRes EXCEPT ![t] = 0]
  /\ stmtRes' = [stmtRes EXCEPT ![t] = 0]
  /\ stmt' = [stmt EXCEPT ![t] = {}]
  /\ UNCHANGED <<stored, snap, done, writes>>

\* The drain applies the stored entry of n and deletes it; the External
\* counter goes down with it.
Drain(n) ==
  /\ n \in stored
  /\ stored' = stored \ {n}
  /\ reserved' = IF reserved > 0 THEN reserved - 1 ELSE 0
  /\ UNCHANGED <<open, snap, done, stmt, doneRes, stmtRes, writes>>

\* The node stops and opens again: open transactions are lost, the store is
\* kept, and the External counter starts from the stored entries.
Crash ==
  /\ \E t \in Txns : open[t]
  /\ open' = [t \in Txns |-> FALSE]
  /\ stmt' = [t \in Txns |-> {}]
  /\ doneRes' = [t \in Txns |-> 0]
  /\ stmtRes' = [t \in Txns |-> 0]
  /\ reserved' = Cardinality(stored)
  /\ UNCHANGED <<stored, snap, done, writes>>

\* Any writer step, a drain or a crash happens next.
Next ==
  \/ \E t \in Txns :
       \/ Begin(t)
       \/ \E n \in Nodes : Write(t, n)
       \/ FailStatement(t)
       \/ EndStatement(t)
       \/ Commit(t)
       \/ Abort(t)
  \/ \E n \in Nodes : Drain(n)
  \/ Crash

\* Start in Init and take any sequence of steps.
Spec == Init /\ [][Next]_vars

\* Promise: every value stays in its range.
INV_TypeOK == TypeOK

\* Promise: with no transaction open, admission counts exactly the stored entries,
\* so no rolled-back, aborted or crashed write left a count behind.
INV_NoLeakedReservation ==
  (\A t \in Txns : ~open[t]) => AdmissionCount = Cardinality(stored)

\* Promise: the count admission reads is the stored set's size at every moment,
\* never work still in flight.
INV_CountIsStoredSet == AdmissionCount = Cardinality(stored)

\* Promise: the stored set holds at most Limit documents per writer: each
\* writer adds a document only while the set it sees holds fewer than Limit,
\* so it can pass the limit only by what writers running beside it added.
INV_OvershootBounded == Cardinality(stored) <= Limit * Cardinality(Txns)

==================================================================
