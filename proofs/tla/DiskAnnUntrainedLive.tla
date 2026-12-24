---- MODULE DiskAnnUntrainedLive ----
\* The story: an untrained DiskANN index keeps an advisory count of live
\* vectors so the training threshold is a point read, not a scan. New indexes
\* start with a stored zero, and writes change it with blind counter merges.
\* A legacy index has no count yet and initializes it with a tracked absence
\* read, a scan of live nodes, and a whole-value put.
\*
\* Who acts: two concurrent writers, A and B, each inserts (new or replacing)
\* or deletes one node from the same snapshot, then commits.
\*
\* What must never happen: whenever a count is stored, it does not equal the
\* number of live nodes.
\*
\* How the code keeps it: a seeded or initialized count moves by the exact
\* delta of the node change, with no delta for replacement. A legacy
\* initializer records a tracked read of the absent key, so two initializers
\* conflict instead of overwriting each other's scan. Inserts and deletes
\* use a tracked node read, so overlapping changes to one id conflict.
\*
\* Code it models:
\*   crates/database/db/src/index/vector/index.rs seed_untrained_live
\*   crates/database/db/src/index/vector/engine/diskann/mod.rs
\*     change_untrained_live, initialize_untrained_live, insert_prepared, delete
\*   crates/database/db/src/index/vector/store/kv.rs add_aux_counter
EXTENDS Naturals, Integers, FiniteSets

CONSTANTS
  Ids,          \* node ids the writers can touch
  InitialLive,  \* ids already live before the writers begin
  Seed,         \* TRUE: the index was seeded with counter zero
  TrackedInit,  \* TRUE: legacy initialization records a tracked absence read
  TrackedNode,  \* TRUE: inserts/deletes record a tracked node read
  ReplaceCounts \* TRUE (RED): a replacement increments the counter

\* No count stored yet (the legacy layout).
ABSENT == -99

\* A transaction record: its operation, id, and snapshot of live/count.
Tx == [status : {"tx"}, op : {"insert", "delete"}, id : Ids,
       snapLive : SUBSET Ids, snapCounter : Int]

Idle == [status |-> "idle"]

VARIABLES
  live,    \* ids live on disk now
  counter, \* stored count, or ABSENT
  tA,      \* transaction A: "idle" or its record
  tB       \* transaction B: "idle" or its record

vars == <<live, counter, tA, tB>>

\* Applying one operation to a live set.
Apply(l, op, id) ==
  IF op = "insert" THEN l \cup {id} ELSE l \ {id}

\* Whether a transaction is a replacement (insert of an already-live id).
IsReplace(tx) == tx.op = "insert" /\ tx.id \in tx.snapLive

\* Whether the operation actually changes the node set.
Changes(tx) == Apply(tx.snapLive, tx.op, tx.id) # tx.snapLive

\* A transaction begins on the current committed snapshot.
BeginTx ==
  \/ /\ tA.status = "idle"
     /\ \E op \in {"insert", "delete"} :
           \E id \in Ids :
             tA' = [status |-> "tx", op |-> op, id |-> id, snapLive |-> live, snapCounter |-> counter]
     /\ UNCHANGED <<live, counter, tB>>
  \/ /\ tB.status = "idle"
     /\ \E op \in {"insert", "delete"} :
           \E id \in Ids :
             tB' = [status |-> "tx", op |-> op, id |-> id, snapLive |-> live, snapCounter |-> counter]
     /\ UNCHANGED <<live, counter, tA>>

\* The new live set after tx commits: its own change lands on current live.
CommittedLive(tx) == Apply(live, tx.op, tx.id)

\* What a legacy initializer writes: a scan of the live set as its snapshot
\* plus its own change saw it (a stale scan if another writer committed).
ScannedCount(tx) == Cardinality(Apply(tx.snapLive, tx.op, tx.id))

\* The delta an initialized counter takes for tx.
Delta(tx) ==
  IF tx.op = "insert" THEN
    IF IsReplace(tx) THEN IF ReplaceCounts THEN 1 ELSE 0 ELSE 1
  ELSE IF tx.id \in tx.snapLive THEN -1 ELSE 0

\* Commit of tx is allowed when its validated reads have not been overtaken.
CanCommit(tx) ==
  LET present == tx.snapCounter # ABSENT
  IN IF ~present THEN
       /\ ~TrackedInit \/ counter = tx.snapCounter
       /\ (Changes(tx) \/ IsReplace(tx))
     ELSE
       /\ ~TrackedNode \/ ((tx.id \in live) = (tx.id \in tx.snapLive))
       /\ (tx.op = "insert" \/ tx.id \in tx.snapLive)

\* Commit a transaction: update live and count per the policy above.
CommitTx ==
  \/ /\ tA.status = "tx"
     /\ CanCommit(tA)
     /\ live' = CommittedLive(tA)
     /\ counter' =
          IF tA.snapCounter = ABSENT
          THEN IF Changes(tA) \/ IsReplace(tA) THEN ScannedCount(tA) ELSE counter
          ELSE counter + Delta(tA)
     /\ tA' = Idle
     /\ UNCHANGED tB
  \/ /\ tB.status = "tx"
     /\ CanCommit(tB)
     /\ live' = CommittedLive(tB)
     /\ counter' =
          IF tB.snapCounter = ABSENT
          THEN IF Changes(tB) \/ IsReplace(tB) THEN ScannedCount(tB) ELSE counter
          ELSE counter + Delta(tB)
     /\ tB' = Idle
     /\ UNCHANGED tA

Init ==
  /\ live = InitialLive
  /\ counter = IF Seed THEN Cardinality(InitialLive) ELSE ABSENT
  /\ tA = Idle
  /\ tB = Idle

Next == BeginTx \/ CommitTx

Spec == Init /\ [][Next]_vars

\* A stored count always equals the live node count.
INV_CounterMatchesLive == counter = ABSENT \/ counter = Cardinality(live)
====
