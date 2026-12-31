---- MODULE DiskAnnUntrainedLive ----
\* The story: an untrained DiskANN index keeps an advisory count of live
\* vectors so the training threshold is a point read, not a scan. New indexes
\* start with a stored zero, and writes change it with blind counter merges.
\* A legacy index has no count yet and initializes it with a tracked absence
\* read, a scan of live nodes, and a whole-value put.
\*
\* A paged reindex clear removes an epoch's keys in key order: nodes first,
\* the counter last. The stored count is therefore stale while pages are
\* still being cleared, and a writer may commit during that window. The code
\* treats a count at or above the threshold as advisory: it confirms with the
\* same bounded scan before declaring training due. The last clear page scans
\* the surviving nodes with a validated range and writes their exact count,
\* so a node a writer restored behind the clear cursor is not lost.
\*
\* Who acts: two concurrent writers, A and B, each inserts (new or replacing)
\* or deletes one node from the same snapshot, then commits; and one paged
\* clear walks the epoch's node keys, removes them without touching the
\* counter, then scans the surviving nodes and commits the seeded count.
\*
\* What must never happen:
\*   - when no clear is in progress, a stored count does not equal the number
\*     of live nodes (INV_CounterMatchesLive);
\*   - training is due while fewer than the threshold of live nodes exist
\*     (INV_TrainingDueAtThreshold), even on a stale count between clear pages.
\*
\* How the code keeps it: a seeded or initialized count moves by the exact
\* delta of the node change, with no delta for replacement. A legacy
\* initializer records a tracked read of the absent key, so two initializers
\* conflict instead of overwriting each other's scan. Inserts and deletes
\* use a tracked node read on every path, so overlapping changes to one id
\* conflict. A positive count is confirmed by scanning the actual live nodes
\* before training is due, so a stale count left by a clear page cannot train
\* early. The last clear page captures the surviving live set in its seed
\* scan and, with a validated range scan, may commit only if no writer
\* changed a node since; otherwise the page retries. A blind zero seed or an
\* unvalidated scan instead commits a stale count. The store also makes a
\* writer's counter merge conflict with the clear's replacement put, but that
\* conflict is not needed for the invariant: the tracked node read makes the
\* writer's delta exact against the post-clear live set.
\*
\* Code it models:
\*   crates/database/db/src/index/vector/index.rs seed_untrained_live,
\*     seed_untrained_live_from_nodes
\*   crates/database/db/src/index/vector/engine/diskann/mod.rs
\*     change_untrained_live, initialize_untrained_live, insert_prepared, delete,
\*     should_build, should_build_inline
\*   crates/database/db/src/index/vector/engine/diskann/build.rs
\*     live_count_at_least, scanned_live_count_at_least
\*   crates/database/db/src/index/vector/store/kv.rs
\*     remove_page, count_live_nodes_validated, add_aux_counter
\*   crates/database/db/src/definition/migration/reindex/page.rs clear
EXTENDS Naturals, Integers, FiniteSets

CONSTANTS
  Ids,              \* node ids the writers can touch, in key order
  InitialLive,      \* ids already live before the writers begin
  InitialSeed,      \* TRUE: the index was seeded with a count of InitialLive
  Wanted,           \* training threshold: live nodes needed before training
  TrackedInit,      \* TRUE: legacy initialization records a tracked absence read
  TrackedNode,      \* TRUE: inserts/deletes record a tracked node read
  ReplaceCounts,    \* TRUE (RED): a replacement increments the counter
  ConfirmCounts,    \* TRUE: a positive count is confirmed by scanning live nodes
  SeedFromNodes,    \* TRUE: clear seed writes the surviving live count; FALSE (RED) writes zero
  ValidatedSeedScan \* TRUE: clear seed commit requires no node change since its scan; FALSE (RED) allows stale commit

\* No count stored yet (the legacy layout).
ABSENT == -99

\* A transaction record: its operation, id, and snapshot of the index.
Tx == [status : {"tx"}, op : {"insert", "delete"}, id : Ids,
       snapLive : SUBSET Ids, snapCounter : Int]

Idle == [status |-> "idle"]

VARIABLES
  live,      \* ids live on disk now
  counter,   \* stored count, or ABSENT
  clearing,  \* clear phase: "none", "paging" while node keys are removed, "seeding" after the seed scan
  passed,    \* node keys the clear cursor has already walked past
  cleared,   \* TRUE once the clear completed; one clear per behavior is enough
  seedLive,  \* surviving live set captured by the clear's seed scan
  tA,        \* transaction A: "idle" or its record
  tB         \* transaction B: "idle" or its record

vars == <<live, counter, clearing, passed, cleared, seedLive, tA, tB>>

\* Applying one operation to a live set.
Apply(l, op, id) ==
  IF op = "insert" THEN l \cup {id} ELSE l \ {id}

\* Whether a transaction is a replacement (insert of an already-live id).
IsReplace(tx) == tx.op = "insert" /\ tx.id \in tx.snapLive

\* Whether the operation actually changes the node set.
Changes(tx) == Apply(tx.snapLive, tx.op, tx.id) # tx.snapLive

\* A transaction begins on the current committed snapshot.
BeginTx ==
  \/ /\ tA.status = "idle"                         \* writer A is free
     /\ \E op \in {"insert", "delete"} :           \* choose what A will do
           \E id \in Ids :                          \* and which node
             tA' = [status |-> "tx", op |-> op, id |-> id,
                    snapLive |-> live, snapCounter |-> counter] \* record A's snapshot
     /\ UNCHANGED <<live, counter, clearing, passed, cleared, seedLive, tB>> \* nothing committed yet
  \/ /\ tB.status = "idle"                         \* writer B is free
     /\ \E op \in {"insert", "delete"} :           \* choose what B will do
           \E id \in Ids :                          \* and which node
             tB' = [status |-> "tx", op |-> op, id |-> id,
                    snapLive |-> live, snapCounter |-> counter] \* record B's snapshot
     /\ UNCHANGED <<live, counter, clearing, passed, cleared, seedLive, tA>> \* nothing committed yet

\* The new live set after tx commits: its own change lands on current live.
CommittedLive(tx) == Apply(live, tx.op, tx.id)

\* What a legacy initializer writes: a scan of the live set as its snapshot
\* plus its own change saw it (a stale scan if another writer committed).
ScannedCount(tx) == Cardinality(Apply(tx.snapLive, tx.op, tx.id))

\* The delta an initialized counter takes for tx.
Delta(tx) ==
  IF tx.op = "insert" THEN                       \* an insert adds a node
    IF IsReplace(tx) THEN IF ReplaceCounts THEN 1 ELSE 0 \* replacement may be buggy
    ELSE 1                                      \* new id adds one
  ELSE IF tx.id \in tx.snapLive THEN -1 ELSE 0   \* delete removes only live one

\* Commit of tx is allowed when its validated reads have not been overtaken.
CanCommit(tx) ==
  LET present == tx.snapCounter # ABSENT          \* was a count stored?
  IN IF ~present THEN                             \* legacy absent count
       /\ ~TrackedInit \/ counter = tx.snapCounter \* initializer conflicts if another wrote
       /\ ~TrackedNode \/ ((tx.id \in live) = (tx.id \in tx.snapLive)) \* node read not overtaken
       /\ (Changes(tx) \/ IsReplace(tx))          \* no-op writes need no initialization
     ELSE                                         \* count already stored
       /\ ~TrackedNode \/ ((tx.id \in live) = (tx.id \in tx.snapLive)) \* node read not overtaken
       /\ (tx.op = "insert" \/ tx.id \in tx.snapLive) \* delete saw a live node
       \* The merge's delta follows the exact node read above; no counter guard is needed.

\* Commit a transaction: update live and count per the policy above.
CommitTx ==
  \/ /\ tA.status = "tx"                          \* A has a transaction
     /\ CanCommit(tA)                             \* A's reads are still valid
     /\ live' = CommittedLive(tA)                 \* land A's node change
     /\ counter' =                                \* update or initialize count
          IF tA.snapCounter = ABSENT THEN         \* legacy index
            IF Changes(tA) \/ IsReplace(tA) THEN ScannedCount(tA) ELSE counter \* scan and put
          ELSE IF counter = ABSENT THEN Delta(tA)  \* merge on absent base starts at zero
          ELSE counter + Delta(tA)                \* merge delta onto count
     /\ clearing' = clearing                      \* a writer does not clear
     /\ passed' = passed                          \* a writer does not move cursor
     /\ cleared' = cleared                        \* a writer does not seed
     /\ seedLive' = seedLive                      \* a writer does not capture the seed scan
     /\ tA' = Idle                                \* A is free again
     /\ UNCHANGED tB                              \* B untouched
  \/ /\ tB.status = "tx"                          \* B has a transaction
     /\ CanCommit(tB)                             \* B's reads are still valid
     /\ live' = CommittedLive(tB)                 \* land B's node change
     /\ counter' =                                \* update or initialize count
          IF tB.snapCounter = ABSENT THEN         \* legacy index
            IF Changes(tB) \/ IsReplace(tB) THEN ScannedCount(tB) ELSE counter \* scan and put
          ELSE IF counter = ABSENT THEN Delta(tB)  \* merge on absent base starts at zero
          ELSE counter + Delta(tB)                \* merge delta onto count
     /\ clearing' = clearing                      \* a writer does not clear
     /\ passed' = passed                          \* a writer does not move cursor
     /\ cleared' = cleared                        \* a writer does not seed
     /\ seedLive' = seedLive                      \* a writer does not capture the seed scan
     /\ tB' = Idle                                \* B is free again
     /\ UNCHANGED tA                              \* A untouched

\* Begin a paged clear of the index's epoch.
BeginClear ==
  /\ clearing = "none"                            \* no clear is running
  /\ ~cleared                                     \* the one modeled clear has not completed
  /\ passed = {}                                  \* the cursor starts at the first key
  /\ seedLive = {}                                \* no seed scan yet
  /\ clearing' = "paging"                         \* the first clear page starts
  /\ UNCHANGED <<live, counter, passed, cleared, seedLive, tA, tB>> \* no keys removed yet

\* One clear page walks past one node key. The node key is removed if it is
\* live; the counter key sorts after every node, so the count is unchanged.
ClearNode ==
  /\ clearing = "paging"                          \* only while pages remain
  /\ passed # Ids                                 \* some node key remains to walk
  /\ \E id \in Ids \ passed :                     \* take an unvisited node key
       /\ live' = live \ {id}                     \* remove the node if present
       /\ passed' = passed \cup {id}              \* cursor moves past this key
       /\ UNCHANGED <<counter, clearing, cleared, seedLive, tA, tB>> \* its key is gone; count is not

\* The final clear page starts its seed scan: a validated range over the
\* surviving nodes. It captures the live set but has not committed the
\* seeded counter yet, so a writer can still change nodes before commit.
SeedScan ==
  /\ clearing = "paging"                          \* still clearing pages
  /\ passed = Ids                                 \* every node key walked
  /\ clearing' = "seeding"                        \* scan captured, commit still pending
  /\ seedLive' = live                             \* surviving live set the scan saw
  /\ UNCHANGED <<live, counter, passed, cleared, tA, tB>>

\* Commit the final clear page's seed. With a validated scan, a node change
\* since SeedScan blocks the commit (the page retries). Without one, a stale
\* snapshot is written as the count. A blind zero seed writes zero instead of
\* the captured surviving count.
FinishClear ==
  /\ clearing = "seeding"                         \* seed scan was taken
  /\ (~ValidatedSeedScan \/ live = seedLive)      \* validated range sees concurrent node writes
  /\ clearing' = "none"                           \* the clear transaction commits
  /\ passed' = {}                                 \* the next cursor starts over
  /\ cleared' = TRUE                              \* this clear completed
  /\ seedLive' = {}                               \* reset the captured scan
  /\ counter' = IF SeedFromNodes THEN Cardinality(seedLive) ELSE 0 \* exact count, or buggy zero
  /\ UNCHANGED <<live, tA, tB>>                   \* the clear changes no node

\* Whether training is due, as the engine decides it. With `ConfirmCounts`,
\* a positive stored count is confirmed by scanning the live nodes, exactly
\* like the fixed `live_count_at_least`; otherwise a stale positive count
\* alone can make training due.
TrainingDue ==
  IF counter = ABSENT THEN Cardinality(live) >= Wanted \* legacy path scans nodes
  ELSE IF counter < Wanted THEN FALSE              \* a low count needs no scan
  ELSE IF ConfirmCounts THEN Cardinality(live) >= Wanted \* confirm high count by scan
  ELSE TRUE                                        \* buggy path trusts stale count

Init ==
  /\ live = InitialLive                           \* initial live nodes
  /\ counter = IF InitialSeed THEN Cardinality(InitialLive) ELSE ABSENT \* seeded or legacy
  /\ clearing = "none"                            \* no clear in progress
  /\ passed = {}                                  \* cursor has not started
  /\ cleared = FALSE                              \* no clear completed yet
  /\ seedLive = {}                                \* no seed scan yet
  /\ tA = Idle                                    \* no writer A transaction
  /\ tB = Idle                                    \* no writer B transaction

Next == BeginTx \/ CommitTx \/ BeginClear \/ ClearNode \/ SeedScan \/ FinishClear

Spec == Init /\ [][Next]_vars

\* Promise: outside a clear in progress, a stored count equals the live count.
INV_CounterMatchesLive == clearing = "none" => (counter = ABSENT \/ counter = Cardinality(live))

\* Promise: training is never due below the threshold, even on a stale count
\* left between paged clear steps.
INV_TrainingDueAtThreshold == TrainingDue => Cardinality(live) >= Wanted

====
