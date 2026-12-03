---------------- MODULE DeferredVectorPendingLimit ----------------
\* The story: a deferred vector index keeps a pending set, one entry per
\* document whose latest write the graph has not taken yet. A drain applies
\* entries and deletes them. With `deferred: {pendingLimit: L}`, L > 0, a local
\* write that would give a document its first pending entry is refused when
\* the pending set it can see already holds L documents. A write to a document
\* that already has an entry replaces it and is never refused for the limit.
\* A replicated write (a merge of a peer's change) is never refused either: it
\* always lands with its pending entry, so replication never stalls on a local
\* admission rule.
\*
\* Who acts: local writers, each an explicit transaction made of statements;
\* peers, whose merges land one at a time; the drain; and a crash that loses
\* every open transaction.
\*
\* A transaction sees the entries committed when it began (its snapshot) plus
\* its own writes. A statement that fails, the limit's refusal included, rolls
\* back to its savepoint: its writes go, earlier statements' writes stay. A
\* commit makes the transaction's writes stored; an abort or a crash drops
\* them. Writers do not see each other's uncommitted entries, so the limit is
\* soft: two writers that start together can both take the last room.
\*
\* A replacement of an entry the transaction only saw in its snapshot writes
\* that entry's key inside the range its admission scanned. If the drain
\* deleted the entry after the snapshot, the commit fails (regolith: a write
\* after a scan loses to a newer delete), so a stale snapshot never brings
\* back an entry the drain took.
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
\* the stored set passes the limit by more than the local writers that ran at
\* once could each add plus what peers sent (INV_OvershootBounded); a
\* replacement is refused (INV_ReplacementAdmitted); a merge is refused
\* (INV_ReplicationLands).
\*
\* Code it models:
\*   crates/database/db/src/index/vector/index/deferred.rs  VectorIndex::landing (the admission:
\*                                            the replicated bypass, count_pending_up_to, then
\*                                            holds_pending)
\*   crates/database/db/src/index/vector/pending/mod.rs  count_pending_up_to, holds_pending (scans
\*                                            that validate nothing and see the transaction's
\*                                            own writes), count_pending (the listing's count)
\*   crates/database/db/src/index/vector/index.rs  VectorIndex::save, delete (a refusal is the
\*                                            statement's error, so it rolls back to its savepoint)
\*   crates/database/db/src/index/manager/mod.rs  IndexManager::for_replicated_writes (what the
\*                                            merge handler's composite_persist.rs and parked.rs
\*                                            build their index managers with)
\*   crates/database/db/src/index/vector/pending/drain.rs  DeferredVector::apply (the drain deletes
\*                                            the entries it applied)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Nodes,      \* the documents, one pending entry at most each
  Txns,       \* the local writers' transactions
  Limit,      \* the index's positive pendingLimit
  MaxWrites,  \* how many local write attempts happen in all, so the counter stays finite
  MaxMerges,  \* how many merges peers send in all
  Admission,  \* "Stored": the design | "External": the old reservation | "Unguarded": no check
  Plant       \* "None": the design | a bug a RED configuration plants (see below)

\* The admission rule is one of the three explored.
ASSUME Admission \in {"Stored", "External", "Unguarded"}
\* The planted bug, if any: a replacement counted like a fresh write, a commit
\* that keeps a replacement of a drained entry, or a merge held to the limit.
ASSUME Plant \in {"None", "RefuseReplacement", "StaleReplacement", "RefuseMerges"}
\* The limit is positive: zero and negative limits never count (proofs/lean/VectorPendingLimit).
ASSUME Limit \in Nat \ {0}
\* The write budget is a natural number.
ASSUME MaxWrites \in Nat
\* The merge budget is a natural number.
ASSUME MaxMerges \in Nat

VARIABLES
  stored,    \* the committed pending entries: what the store holds
  open,      \* each transaction: whether it is running
  snap,      \* each transaction: the stored entries it saw when it began
  done,      \* each transaction: entries written by its finished statements
  stmt,      \* each transaction: entries written by its running statement
  doneRepl,  \* each transaction: snapshot entries its finished statements replaced
  stmtRepl,  \* each transaction: snapshot entries its running statement replaced
  reserved,  \* External only: the node-wide counter admission reads
  doneRes,   \* External only: reservations whose abort callback survives
  stmtRes,   \* External only: reservations whose callback the running statement registered
  writes,    \* how many local write attempts have happened
  merges,    \* how many merges have landed or been refused
  refusedReplacement, \* whether a write to a document with an entry was ever refused
  refusedMerge        \* whether a merge was ever refused

\* Every variable, for stuttering.
vars == <<stored, open, snap, done, stmt, doneRepl, stmtRepl, reserved, doneRes, stmtRes,
          writes, merges, refusedReplacement, refusedMerge>>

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
  /\ doneRepl \in [Txns -> SUBSET Nodes]
  /\ stmtRepl \in [Txns -> SUBSET Nodes]
  /\ reserved \in Nat
  /\ doneRes \in [Txns -> Nat]
  /\ stmtRes \in [Txns -> Nat]
  /\ writes \in 0..MaxWrites
  /\ merges \in 0..MaxMerges
  /\ refusedReplacement \in BOOLEAN
  /\ refusedMerge \in BOOLEAN

\* Nothing pending, nothing open, nothing reserved, nothing refused.
Init ==
  /\ stored = {}
  /\ open = [t \in Txns |-> FALSE]
  /\ snap = [t \in Txns |-> {}]
  /\ done = [t \in Txns |-> {}]
  /\ stmt = [t \in Txns |-> {}]
  /\ doneRepl = [t \in Txns |-> {}]
  /\ stmtRepl = [t \in Txns |-> {}]
  /\ reserved = 0
  /\ doneRes = [t \in Txns |-> 0]
  /\ stmtRes = [t \in Txns |-> 0]
  /\ writes = 0
  /\ merges = 0
  /\ refusedReplacement = FALSE
  /\ refusedMerge = FALSE

\* Transaction t begins on a snapshot of the stored entries.
Begin(t) ==
  /\ ~open[t]
  /\ open' = [open EXCEPT ![t] = TRUE]
  /\ snap' = [snap EXCEPT ![t] = stored]
  /\ done' = [done EXCEPT ![t] = {}]
  /\ stmt' = [stmt EXCEPT ![t] = {}]
  /\ doneRepl' = [doneRepl EXCEPT ![t] = {}]
  /\ stmtRepl' = [stmtRepl EXCEPT ![t] = {}]
  /\ doneRes' = [doneRes EXCEPT ![t] = 0]
  /\ stmtRes' = [stmtRes EXCEPT ![t] = 0]
  /\ UNCHANGED <<stored, reserved, writes, merges, refusedReplacement, refusedMerge>>

\* The running statement of t fails: its writes go back to the savepoint, and
\* callbacks it registered are dropped unrun, so an External reservation
\* taken in it is never returned.
RollBackStatement(t) ==
  /\ stmt' = [stmt EXCEPT ![t] = {}]
  /\ stmtRepl' = [stmtRepl EXCEPT ![t] = {}]
  /\ stmtRes' = [stmtRes EXCEPT ![t] = 0]

\* The running statement of t writes document n.
Write(t, n) ==
  /\ open[t]
  /\ writes < MaxWrites
  /\ writes' = writes + 1
  /\ LET fresh == n \notin View(t)
         \* Whether n's entry is one t only knows from its snapshot.
         fromSnapshot == n \in snap[t] \ (done[t] \cup stmt[t])
         \* Whether the admission rule lets the write add its entry: a
         \* replacement always (unless the RefuseReplacement bug is planted),
         \* a fresh write while the count it sees is below the limit.
         admitted == \/ ~fresh /\ Plant /= "RefuseReplacement"
                     \/ Admission = "Unguarded"
                     \/ SeenCount(t) < Limit
     IN IF admitted
        THEN \* The entry is written; a fresh External write takes a reservation.
             /\ stmt' = [stmt EXCEPT ![t] = @ \cup {n}]
             \* A replacement of a snapshot entry is remembered for the commit.
             /\ stmtRepl' = IF fromSnapshot
                            THEN [stmtRepl EXCEPT ![t] = @ \cup {n}]
                            ELSE stmtRepl
             /\ IF Admission = "External" /\ fresh
                THEN /\ reserved' = reserved + 1
                     /\ stmtRes' = [stmtRes EXCEPT ![t] = @ + 1]
                ELSE UNCHANGED <<reserved, stmtRes>>
             /\ UNCHANGED <<stored, open, snap, done, doneRepl, doneRes, refusedReplacement>>
        ELSE \* The refusal fails the statement, which rolls back; a refused
             \* replacement is recorded, since the design never refuses one.
             /\ RollBackStatement(t)
             /\ refusedReplacement' = (refusedReplacement \/ ~fresh)
             /\ UNCHANGED <<stored, open, snap, done, doneRepl, reserved, doneRes>>
  /\ UNCHANGED <<merges, refusedMerge>>

\* The running statement of t fails for any other reason.
FailStatement(t) ==
  /\ open[t]
  /\ stmt[t] /= {}
  /\ RollBackStatement(t)
  /\ UNCHANGED <<stored, open, snap, done, doneRepl, reserved, doneRes, writes, merges,
                 refusedReplacement, refusedMerge>>

\* The running statement of t succeeds: its writes and callbacks stay.
EndStatement(t) ==
  /\ open[t]
  /\ stmt[t] /= {}
  /\ done' = [done EXCEPT ![t] = @ \cup stmt[t]]
  /\ stmt' = [stmt EXCEPT ![t] = {}]
  /\ doneRepl' = [doneRepl EXCEPT ![t] = @ \cup stmtRepl[t]]
  /\ stmtRepl' = [stmtRepl EXCEPT ![t] = {}]
  /\ doneRes' = [doneRes EXCEPT ![t] = @ + stmtRes[t]]
  /\ stmtRes' = [stmtRes EXCEPT ![t] = 0]
  /\ UNCHANGED <<stored, open, snap, reserved, writes, merges, refusedReplacement, refusedMerge>>

\* Whether t's commit goes through: every snapshot entry it replaced is still
\* stored. (A drain deleted the others after the snapshot, and the write over
\* each loses to that newer delete, so t can only abort.) The
\* StaleReplacement bug skips the check.
CommitHolds(t) == Plant = "StaleReplacement" \/ doneRepl[t] \subseteq stored

\* Transaction t commits between statements: its entries are stored, and an
\* External reservation becomes part of the stored count.
Commit(t) ==
  /\ open[t]
  /\ stmt[t] = {}
  /\ CommitHolds(t)
  /\ stored' = stored \cup done[t]
  /\ open' = [open EXCEPT ![t] = FALSE]
  /\ doneRes' = [doneRes EXCEPT ![t] = 0]
  /\ UNCHANGED <<snap, done, stmt, doneRepl, stmtRepl, reserved, stmtRes, writes, merges,
                 refusedReplacement, refusedMerge>>

\* Transaction t ends without its writes: discarded by its caller, or its
\* commit lost to a drain's newer delete. Every abort callback still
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
  /\ stmtRepl' = [stmtRepl EXCEPT ![t] = {}]
  /\ UNCHANGED <<stored, snap, done, doneRepl, writes, merges, refusedReplacement, refusedMerge>>

\* A peer's change to document n merges here, in a transaction of its own
\* that commits at once. The design never refuses it: its entry lands even
\* past the limit. The RefuseMerges bug holds it to the limit like a local
\* write, and records the refusal.
Merge(n) ==
  /\ merges < MaxMerges
  /\ merges' = merges + 1
  /\ IF Plant = "RefuseMerges" /\ n \notin stored /\ Cardinality(stored) >= Limit
     THEN /\ refusedMerge' = TRUE
          /\ UNCHANGED <<stored, reserved>>
     ELSE /\ stored' = stored \cup {n}
          \* The old counter counts every entry that appears.
          /\ reserved' = IF Admission = "External" /\ n \notin stored
                         THEN reserved + 1
                         ELSE reserved
          /\ UNCHANGED refusedMerge
  /\ UNCHANGED <<open, snap, done, stmt, doneRepl, stmtRepl, doneRes, stmtRes, writes,
                 refusedReplacement>>

\* The drain applies the stored entry of n and deletes it; the External
\* counter goes down with it.
Drain(n) ==
  /\ n \in stored
  /\ stored' = stored \ {n}
  /\ reserved' = IF reserved > 0 THEN reserved - 1 ELSE 0
  /\ UNCHANGED <<open, snap, done, stmt, doneRepl, stmtRepl, doneRes, stmtRes, writes, merges,
                 refusedReplacement, refusedMerge>>

\* The node stops and opens again: open transactions are lost, the store is
\* kept, and the External counter starts from the stored entries.
Crash ==
  /\ \E t \in Txns : open[t]
  /\ open' = [t \in Txns |-> FALSE]
  /\ stmt' = [t \in Txns |-> {}]
  /\ stmtRepl' = [t \in Txns |-> {}]
  /\ doneRes' = [t \in Txns |-> 0]
  /\ stmtRes' = [t \in Txns |-> 0]
  /\ reserved' = Cardinality(stored)
  /\ UNCHANGED <<stored, snap, done, doneRepl, writes, merges, refusedReplacement, refusedMerge>>

\* Any writer step, a merge, a drain or a crash happens next.
Next ==
  \/ \E t \in Txns :
       \/ Begin(t)
       \/ \E n \in Nodes : Write(t, n)
       \/ FailStatement(t)
       \/ EndStatement(t)
       \/ Commit(t)
       \/ Abort(t)
  \/ \E n \in Nodes : Merge(n)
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

\* Promise: the limit bounds local writes. Each local writer adds a document
\* only while the set it sees holds fewer than Limit, and a replacement never
\* brings back a drained entry, so local writers hold at most Limit documents
\* each; peers may add one more per merge on top.
INV_OvershootBounded == Cardinality(stored) <= Limit * Cardinality(Txns) + merges

\* Promise: a write to a document that already has an entry is never refused.
INV_ReplacementAdmitted == ~refusedReplacement

\* Promise: a peer's merge is never refused for the limit.
INV_ReplicationLands == ~refusedMerge

==================================================================
