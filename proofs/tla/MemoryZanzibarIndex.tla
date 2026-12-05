---- MODULE MemoryZanzibarIndex ----
\* Story:
\* `MemoryZanzibarStore` indexes relationships in a lock-free nested map:
\*   policy -> resource -> object_id -> ObjectNode -> relation -> RelationBucket.
\* Two concurrent threads can store tuples, delete individual tuples, or evict an
\* entire object (`delete_object_relationships`).
\*
\* Three guards keep concurrent operations safe while reclaiming empty containers:
\* 1. Monotonic presence flag (`mark_present`): a writer sets `has_*` with Release
\*    *before* inserting into a bucket's HopscotchMap, so a reader that sees a
\*    published entry never skips the table walk due to HopscotchMap's lagged
\*    Relaxed `len()`/`is_empty()` counter.
\* 2. Sealed retirement (`SealedCount`): each RelationBucket and ObjectNode tracks
\*    live entries plus in-flight writers. Deleting the last entry atomically
\*    transitions `1 -> SEALED`, blocking future writers from reusing that node
\*    before unlinking it.
\* 3. Pointer-checked unlink (`Arc::ptr_eq` in `HopscotchMap::remove_if`): an
\*    unlinker only removes the exact sealed node it observed, so a paused
\*    unlinking thread can never delete a fresh replacement installed meanwhile.
\*
\* What must never happen:
\* - `NoLostInsert`: a completed `store_relationship` without any overlapping
\*   delete of that tuple or object must never vanish from the live root map.
\* - `MonotonicVisibility`: once a tuple is published in the live bucket, a reader
\*   checking the presence gate must never see the bucket as empty.
\* - `SealedImpliesEmptyAndIdle`: a sealed bucket or object node must never hold
\*   live entries or an in-flight writer pin.
\* - `PrunedAtRest`: once all writers are idle, no empty bucket or empty object
\*   node remains reachable from the root.
\*
\* Rust correspondence:
\*   crates/building-blocks/zanzibar/src/store/memory.rs
\*     SealedCount, RelationBucket, ObjectNode, mark_present,
\*     acquire_object_node, acquire_relation_bucket, release_bucket,
\*     MemoryZanzibarStore::store_relationship,
\*     MemoryZanzibarStore::delete_relationship,
\*     MemoryZanzibarStore::check_permission_direct,
\*     MemoryZanzibarStore::get_relation_subjects,
\*     MemoryZanzibarStore::get_relation_targets,
\*     MemoryZanzibarStore::delete_object_relationships.

EXTENDS Integers, FiniteSets

\* Bug-injection switches (all FALSE in GREEN; one TRUE in each RED config):
\* - SkipPresenceFlag: gate reads on HopscotchMap's lagged `bktCount > 0` instead
\*   of the pre-insert monotonic presence flag `bktFlag`.
\* - NaivePrune: prune empty buckets without sealing them first.
\* - BlindUnlink: unlink by key without checking `Arc::ptr_eq`, risking deleting a
\*   concurrently installed replacement node.
\* - SkipPrune: never prune empty buckets or object nodes on individual delete.
CONSTANTS SkipPresenceFlag, NaivePrune, BlindUnlink, SkipPrune

\* Two concurrent threads, two distinct subjects, and a small finite node pool
\* (two generations suffice to exercise create -> seal/evict -> recreate races).
Writers  == {1, 2}
Subjects == {"e1", "e2"}
Nodes    == 1..2
NULL     == 0
SEALED   == -1

VARIABLES
    \* Root object map slot: NULL or an ObjectNode id in Nodes.
    objMap,
    \* Per ObjectNode: its relation slot (NULL or a RelationBucket id in Nodes).
    relMap,
    \* Per ObjectNode: 0 (unused), live count >= 1, or SEALED (-1).
    objState,
    \* Per RelationBucket: 0 (unused or empty under SkipPrune), live count >= 1, or SEALED (-1).
    bktState,
    \* Per RelationBucket: set of subjects currently linked in the HopscotchMap.
    bktTuples,
    \* Per RelationBucket: monotonic presence flag set before inserting a tuple.
    bktFlag,
    \* Per RelationBucket: HopscotchMap's lagged count (incremented after publish).
    bktCount,
    \* Next fresh ObjectNode id and RelationBucket id to allocate (1..3).
    nextObj,
    nextBkt,
    \* Remaining `delete_object_relationships` evictions allowed in this run.
    evictionsLeft,
    \* Per-writer program counter.
    pc,
    \* Per-writer target subject ("none" when idle).
    wSubj,
    \* Per-writer held ObjectNode id and RelationBucket id (NULL when none).
    wObj,
    wBkt,
    \* Per-writer flag: TRUE when the writer is finishing a duplicate `store`.
    wIsStore,
    \* Per-writer flag: whether a concurrent delete overlapped this store of wSubj.
    wDelOverlap,
    \* Ghost set of subjects whose store completed with no overlapping delete.
    mustExist

vars == <<objMap, relMap, objState, bktState, bktTuples, bktFlag, bktCount,
          nextObj, nextBkt, evictionsLeft, pc, wSubj, wObj, wBkt, wIsStore,
          wDelOverlap, mustExist>>

\* Every node starts unallocated, the root map is empty, and all writers are idle.
Init ==
    /\ objMap = NULL
    /\ relMap = [o \in Nodes |-> NULL]
    /\ objState = [o \in Nodes |-> 0]
    /\ bktState = [b \in Nodes |-> 0]
    /\ bktTuples = [b \in Nodes |-> {}]
    /\ bktFlag = [b \in Nodes |-> FALSE]
    /\ bktCount = [b \in Nodes |-> 0]
    /\ nextObj = 1
    /\ nextBkt = 1
    /\ evictionsLeft = 1
    /\ pc = [w \in Writers |-> "idle"]
    /\ wSubj = [w \in Writers |-> "none"]
    /\ wObj = [w \in Writers |-> NULL]
    /\ wBkt = [w \in Writers |-> NULL]
    /\ wIsStore = [w \in Writers |-> FALSE]
    /\ wDelOverlap = [w \in Writers |-> FALSE]
    /\ mustExist = {}

\* Helper: decrement a SealedCount by 1; transitioning 1 -> SEALED retires the node.
ReleaseState(s) == IF s = 1 THEN SEALED ELSE s - 1

\* Helper: return a writer to "idle", recording `mustExist` if a store completed
\* with no overlapping delete.
FinishWriter(w) ==
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ wSubj' = [wSubj EXCEPT ![w] = "none"]
    /\ wObj' = [wObj EXCEPT ![w] = NULL]
    /\ wBkt' = [wBkt EXCEPT ![w] = NULL]
    /\ wIsStore' = [wIsStore EXCEPT ![w] = FALSE]
    /\ wDelOverlap' = [wDelOverlap EXCEPT ![w] = FALSE]
    /\ mustExist' = IF wIsStore[w] /\ ~wDelOverlap[w]
                    THEN mustExist \cup {wSubj[w]}
                    ELSE mustExist

\* Start a `store_relationship(s)` on an idle writer.
StartStore(w, s) ==
    /\ pc[w] = "idle"
    /\ pc' = [pc EXCEPT ![w] = "s_acq_obj"]
    /\ wSubj' = [wSubj EXCEPT ![w] = s]
    /\ wObj' = [wObj EXCEPT ![w] = NULL]
    /\ wBkt' = [wBkt EXCEPT ![w] = NULL]
    /\ wIsStore' = [wIsStore EXCEPT ![w] = TRUE]
    /\ wDelOverlap' = [wDelOverlap EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<objMap, relMap, objState, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft, mustExist>>

\* `acquire_object_node`: acquire an existing unsealed ObjectNode from `objMap`.
StoreAcquireExistingObj(w) ==
    /\ pc[w] = "s_acq_obj"
    /\ objMap /= NULL
    /\ LET o == objMap IN
       /\ objState[o] >= 1
       /\ objState' = [objState EXCEPT ![o] = IF NaivePrune THEN @ ELSE @ + 1]
       /\ wObj' = [wObj EXCEPT ![w] = o]
       /\ pc' = [pc EXCEPT ![w] = "s_acq_bkt"]
    /\ UNCHANGED <<objMap, relMap, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft, wSubj, wBkt, wIsStore,
                   wDelOverlap, mustExist>>

\* `acquire_object_node`: help unlink a SEALED ObjectNode via `Arc::ptr_eq` and retry.
StoreHelpUnlinkSealedObj(w) ==
    /\ pc[w] = "s_acq_obj"
    /\ objMap /= NULL
    /\ objState[objMap] = SEALED
    /\ objMap' = NULL
    /\ UNCHANGED <<relMap, objState, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft, pc, wSubj, wObj, wBkt,
                   wIsStore, wDelOverlap, mustExist>>

\* `acquire_object_node`: allocate and insert a fresh ObjectNode when `objMap` is NULL.
StoreCreateObj(w) ==
    /\ pc[w] = "s_acq_obj"
    /\ objMap = NULL
    /\ nextObj \in Nodes
    /\ LET o == nextObj IN
       /\ objMap' = o
       /\ objState' = [objState EXCEPT ![o] = 1]
       /\ nextObj' = nextObj + 1
       /\ wObj' = [wObj EXCEPT ![w] = o]
       /\ pc' = [pc EXCEPT ![w] = "s_acq_bkt"]
    /\ UNCHANGED <<relMap, bktState, bktTuples, bktFlag, bktCount,
                   nextBkt, evictionsLeft, wSubj, wBkt, wIsStore, wDelOverlap, mustExist>>

\* `acquire_relation_bucket`: acquire an existing unsealed RelationBucket and
\* release our temporary pin on `ObjectNode`.
StoreAcquireExistingBkt(w) ==
    /\ pc[w] = "s_acq_bkt"
    /\ LET o == wObj[w]
           b == relMap[o]
       IN
       /\ b /= NULL
       \* Under SkipPrune, an empty unsealed bucket has state 0 and can still be acquired.
       /\ IF SkipPrune THEN bktState[b] >= 0 ELSE bktState[b] >= 1
       /\ bktState' = [bktState EXCEPT ![b] = IF NaivePrune THEN @ ELSE @ + 1]
       /\ objState' = [objState EXCEPT ![o] = IF NaivePrune THEN @ ELSE @ - 1]
       /\ wBkt' = [wBkt EXCEPT ![w] = b]
       /\ pc' = [pc EXCEPT ![w] = "s_mark"]
    /\ UNCHANGED <<objMap, relMap, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft, wSubj, wObj, wIsStore,
                   wDelOverlap, mustExist>>

\* `acquire_relation_bucket`: help unlink a SEALED RelationBucket via `Arc::ptr_eq`,
\* releasing the unlinked bucket's count on `ObjectNode` while keeping our own pin.
StoreHelpUnlinkSealedBkt(w) ==
    /\ pc[w] = "s_acq_bkt"
    /\ LET o == wObj[w]
           b == relMap[o]
       IN
       /\ b /= NULL
       /\ bktState[b] = SEALED
       /\ relMap' = [relMap EXCEPT ![o] = NULL]
       /\ objState' = [objState EXCEPT ![o] = @ - 1]
    /\ UNCHANGED <<objMap, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft, pc, wSubj, wObj, wBkt,
                   wIsStore, wDelOverlap, mustExist>>

\* `acquire_relation_bucket`: allocate and link a fresh RelationBucket; our
\* temporary pin on `ObjectNode` transfers to the newly linked bucket.
StoreCreateBkt(w) ==
    /\ pc[w] = "s_acq_bkt"
    /\ LET o == wObj[w] IN
       /\ relMap[o] = NULL
       /\ nextBkt \in Nodes
       /\ LET b == nextBkt IN
          /\ relMap' = [relMap EXCEPT ![o] = b]
          /\ bktState' = [bktState EXCEPT ![b] = 1]
          /\ nextBkt' = nextBkt + 1
          /\ wBkt' = [wBkt EXCEPT ![w] = b]
          /\ pc' = [pc EXCEPT ![w] = "s_mark"]
    /\ UNCHANGED <<objMap, objState, bktTuples, bktFlag, bktCount,
                   nextObj, evictionsLeft, wSubj, wObj, wIsStore, wDelOverlap, mustExist>>

\* `mark_present`: publish the monotonic presence flag before inserting into the map.
\* When SkipPresenceFlag = TRUE, this step is a no-op (simulating relying on bktCount).
StoreMarkFlag(w) ==
    /\ pc[w] = "s_mark"
    /\ bktFlag' = IF SkipPresenceFlag THEN bktFlag ELSE [bktFlag EXCEPT ![wBkt[w]] = TRUE]
    /\ pc' = [pc EXCEPT ![w] = "s_insert"]
    /\ UNCHANGED <<objMap, relMap, objState, bktState, bktTuples, bktCount,
                   nextObj, nextBkt, evictionsLeft, wSubj, wObj, wBkt, wIsStore,
                   wDelOverlap, mustExist>>

\* Publish the tuple into the bucket's HopscotchMap (`link_in`). Notice `bktCount`
\* is NOT updated yet: kovan-map 0.2.5 increments its Relaxed count afterwards.
\* If absent, our writer pin becomes the tuple's permanent pin and we finish;
\* if already present, we proceed to `release_bucket` to drop our duplicate pin.
StoreInsertTuple(w) ==
    /\ pc[w] = "s_insert"
    /\ LET b == wBkt[w]
           s == wSubj[w]
           alreadyPresent == s \in bktTuples[b]
       IN
       /\ bktTuples' = [bktTuples EXCEPT ![b] = @ \cup {s}]
       /\ IF alreadyPresent /\ ~NaivePrune
          THEN /\ pc' = [pc EXCEPT ![w] = "r_bkt_state"]
               /\ UNCHANGED <<wSubj, wObj, wBkt, wIsStore, wDelOverlap, mustExist>>
          ELSE FinishWriter(w)
    /\ UNCHANGED <<objMap, relMap, objState, bktState, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft>>

\* `release_bucket` step 1: decrement `bucket.state`. If it transitions `1 -> SEALED`
\* (and ~SkipPrune), proceed to unlink the sealed bucket; otherwise finish.
ReleaseBucketState(w) ==
    /\ pc[w] = "r_bkt_state"
    /\ LET b == wBkt[w]
           nextState == IF SkipPrune THEN bktState[b] - 1 ELSE ReleaseState(bktState[b])
       IN
       /\ bktState' = [bktState EXCEPT ![b] = nextState]
       /\ IF nextState = SEALED
          THEN /\ pc' = [pc EXCEPT ![w] = "r_bkt_unlink"]
               /\ UNCHANGED <<wSubj, wObj, wBkt, wIsStore, wDelOverlap, mustExist>>
          ELSE FinishWriter(w)
    /\ UNCHANGED <<objMap, relMap, objState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft>>

\* `release_bucket` step 2: unlink `bucket` from `object_node.relations` iff
\* `Arc::ptr_eq` matches (or blindly by key when BlindUnlink = TRUE). Only the
\* thread that removed an entry proceeds to decrement `object_node.state`.
ReleaseUnlinkBucket(w) ==
    /\ pc[w] = "r_bkt_unlink"
    /\ LET o == wObj[w]
           b == wBkt[w]
           matches == IF BlindUnlink THEN relMap[o] /= NULL ELSE relMap[o] = b
       IN
       IF matches
       THEN /\ relMap' = [relMap EXCEPT ![o] = NULL]
            /\ pc' = [pc EXCEPT ![w] = "r_obj_state"]
            /\ UNCHANGED <<wSubj, wObj, wBkt, wIsStore, wDelOverlap, mustExist>>
       ELSE /\ UNCHANGED relMap
            /\ FinishWriter(w)
    /\ UNCHANGED <<objMap, objState, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft>>

\* `release_bucket` step 3: decrement `object_node.state`. If `1 -> SEALED`,
\* proceed to unlink `object_node` from `objects`; otherwise finish.
ReleaseObjectState(w) ==
    /\ pc[w] = "r_obj_state"
    /\ LET o == wObj[w]
           nextState == ReleaseState(objState[o])
       IN
       /\ objState' = [objState EXCEPT ![o] = nextState]
       /\ IF nextState = SEALED
          THEN /\ pc' = [pc EXCEPT ![w] = "r_obj_unlink"]
               /\ UNCHANGED <<wSubj, wObj, wBkt, wIsStore, wDelOverlap, mustExist>>
          ELSE FinishWriter(w)
    /\ UNCHANGED <<objMap, relMap, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft>>

\* `release_bucket` step 4: unlink `object_node` from `objects` iff `Arc::ptr_eq`
\* matches (or blindly by key when BlindUnlink = TRUE), then finish.
ReleaseUnlinkObject(w) ==
    /\ pc[w] = "r_obj_unlink"
    /\ objMap' = IF (BlindUnlink \/ objMap = wObj[w]) THEN NULL ELSE objMap
    /\ FinishWriter(w)
    /\ UNCHANGED <<relMap, objState, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft>>

\* Models `kovan-map`'s `count_in` / `unlink_held` catching up `bktCount` to the
\* actual tuple count in a separate step after `link_in` / unlink.
SyncMapCount(b) ==
    /\ bktCount[b] /= Cardinality(bktTuples[b])
    /\ bktCount' = [bktCount EXCEPT ![b] = Cardinality(bktTuples[b])]
    /\ UNCHANGED <<objMap, relMap, objState, bktState, bktTuples, bktFlag,
                   nextObj, nextBkt, evictionsLeft, pc, wSubj, wObj, wBkt,
                   wIsStore, wDelOverlap, mustExist>>

\* Start `delete_relationship(s)`: look up `objMap -> relMap`. If absent, return false immediately.
StartDelete(w, s) ==
    /\ pc[w] = "idle"
    /\ IF objMap /= NULL /\ relMap[objMap] /= NULL
       THEN /\ pc' = [pc EXCEPT ![w] = "d_remove"]
            /\ wSubj' = [wSubj EXCEPT ![w] = s]
            /\ wObj' = [wObj EXCEPT ![w] = objMap]
            /\ wBkt' = [wBkt EXCEPT ![w] = relMap[objMap]]
            /\ wIsStore' = [wIsStore EXCEPT ![w] = FALSE]
       ELSE UNCHANGED <<pc, wSubj, wObj, wBkt, wIsStore>>
    /\ UNCHANGED <<objMap, relMap, objState, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft, wDelOverlap, mustExist>>

\* Remove `s` from the bucket's HopscotchMap. Only when `s` was actually present
\* (or when inspecting the live bucket) can this delete clear `mustExist` or mark
\* an overlapping store, so a stale failed delete on an evicted bucket cannot
\* weaken `NoLostInsert` for a live replacement.
DeleteRemoveTuple(w) ==
    /\ pc[w] = "d_remove"
    /\ LET b == wBkt[w]
           s == wSubj[w]
           wasPresent == s \in bktTuples[b]
           isLive == objMap /= NULL /\ relMap[objMap] = b
       IN
       /\ bktTuples' = [bktTuples EXCEPT ![b] = @ \ {s}]
       /\ mustExist' = IF wasPresent \/ isLive THEN mustExist \ {s} ELSE mustExist
       /\ wDelOverlap' = [u \in Writers |->
            IF (wasPresent \/ isLive) /\ wSubj[u] = s THEN TRUE ELSE wDelOverlap[u]]
       /\ IF wasPresent
          THEN /\ pc' = [pc EXCEPT ![w] = IF NaivePrune THEN "d_naive_check" ELSE "r_bkt_state"]
               /\ UNCHANGED <<wSubj, wObj, wBkt, wIsStore>>
          ELSE /\ pc' = [pc EXCEPT ![w] = "idle"]
               /\ wSubj' = [wSubj EXCEPT ![w] = "none"]
               /\ wObj' = [wObj EXCEPT ![w] = NULL]
               /\ wBkt' = [wBkt EXCEPT ![w] = NULL]
               /\ wIsStore' = [wIsStore EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<objMap, relMap, objState, bktState, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft>>

\* Buggy naive pruning (only enabled when NaivePrune = TRUE): check emptiness first,
\* then in a later step unlink the bucket without having sealed it.
NaivePruneCheck(w) ==
    /\ pc[w] = "d_naive_check"
    /\ IF bktTuples[wBkt[w]] = {}
       THEN /\ pc' = [pc EXCEPT ![w] = "d_naive_unlink"]
            /\ UNCHANGED <<wSubj, wObj, wBkt, wIsStore>>
       ELSE /\ pc' = [pc EXCEPT ![w] = "idle"]
            /\ wSubj' = [wSubj EXCEPT ![w] = "none"]
            /\ wObj' = [wObj EXCEPT ![w] = NULL]
            /\ wBkt' = [wBkt EXCEPT ![w] = NULL]
            /\ wIsStore' = [wIsStore EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<objMap, relMap, objState, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft, wDelOverlap, mustExist>>

\* Buggy naive unlink: detaches the bucket even if a concurrent store inserted into it!
NaivePruneUnlink(w) ==
    /\ pc[w] = "d_naive_unlink"
    /\ LET o == wObj[w]
           b == wBkt[w]
       IN
       /\ relMap' = IF relMap[o] = b THEN [relMap EXCEPT ![o] = NULL] ELSE relMap
       /\ objMap' = IF relMap'[o] = NULL /\ objMap = o THEN NULL ELSE objMap
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ wSubj' = [wSubj EXCEPT ![w] = "none"]
    /\ wObj' = [wObj EXCEPT ![w] = NULL]
    /\ wBkt' = [wBkt EXCEPT ![w] = NULL]
    /\ wIsStore' = [wIsStore EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<objState, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, evictionsLeft, wDelOverlap, mustExist>>

\* `delete_object_relationships`: single atomic remove of `objMap`.
EvictObject ==
    /\ evictionsLeft > 0
    /\ objMap /= NULL
    /\ objMap' = NULL
    /\ evictionsLeft' = evictionsLeft - 1
    /\ mustExist' = {}
    /\ wDelOverlap' = [u \in Writers |-> IF pc[u] /= "idle" THEN TRUE ELSE wDelOverlap[u]]
    /\ UNCHANGED <<relMap, objState, bktState, bktTuples, bktFlag, bktCount,
                   nextObj, nextBkt, pc, wSubj, wObj, wBkt, wIsStore>>

\* Finite-pool bound: once no fresh node id remains for an allocation that needs
\* one, allow stuttering so TLC checks real protocol deadlocks without halting on
\* the model's bounded node pool.
PoolExhaustedStutter ==
    /\ \E w \in Writers :
        \/ (pc[w] = "s_acq_obj" /\ objMap = NULL /\ nextObj \notin Nodes)
        \/ (pc[w] = "s_acq_bkt" /\ relMap[wObj[w]] = NULL /\ nextBkt \notin Nodes)
    /\ UNCHANGED vars

\* Any writer may advance one step, a map counter may sync, or an eviction may run.
Next ==
    \/ \E w \in Writers, s \in Subjects : StartStore(w, s) \/ StartDelete(w, s)
    \/ \E w \in Writers :
        \/ StoreAcquireExistingObj(w)
        \/ StoreHelpUnlinkSealedObj(w)
        \/ StoreCreateObj(w)
        \/ StoreAcquireExistingBkt(w)
        \/ StoreHelpUnlinkSealedBkt(w)
        \/ StoreCreateBkt(w)
        \/ StoreMarkFlag(w)
        \/ StoreInsertTuple(w)
        \/ ReleaseBucketState(w)
        \/ ReleaseUnlinkBucket(w)
        \/ ReleaseObjectState(w)
        \/ ReleaseUnlinkObject(w)
        \/ DeleteRemoveTuple(w)
        \/ NaivePruneCheck(w)
        \/ NaivePruneUnlink(w)
    \/ \E b \in Nodes : SyncMapCount(b)
    \/ EvictObject
    \/ PoolExhaustedStutter

\* Invariant 1: Every completed store with no overlapping delete remains reachable from root.
NoLostInsert ==
    \A s \in mustExist :
        /\ objMap /= NULL
        /\ relMap[objMap] /= NULL
        /\ s \in bktTuples[relMap[objMap]]

\* Invariant 2: Once any tuple is visible in the live bucket, the reader presence gate
\* must allow the table walk (never falsely report empty).
MonotonicVisibility ==
    (objMap /= NULL /\ relMap[objMap] /= NULL) =>
        LET b == relMap[objMap]
            gateOpen == IF SkipPresenceFlag THEN bktCount[b] > 0 ELSE bktFlag[b]
        IN bktTuples[b] /= {} => gateOpen

\* Invariant 3: A sealed bucket holds no tuples and no pinned writers; a sealed
\* object node holds no linked bucket and no pinned writers.
SealedImpliesEmptyAndIdle ==
    /\ \A b \in Nodes : bktState[b] = SEALED =>
        /\ bktTuples[b] = {}
        /\ \A w \in Writers :
            ~(wBkt[w] = b /\ pc[w] \in {"s_mark", "s_insert", "r_bkt_state"})
    /\ \A o \in Nodes : objState[o] = SEALED =>
        /\ relMap[o] = NULL
        /\ \A w \in Writers :
            ~(wObj[w] = o /\ pc[w] \in {"s_acq_bkt", "r_obj_state"})

\* Invariant 4: When all writers are idle, no empty bucket or empty object node
\* stays reachable from the root.
PrunedAtRest ==
    (\A w \in Writers : pc[w] = "idle") =>
        (objMap /= NULL =>
            /\ relMap[objMap] /= NULL
            /\ bktTuples[relMap[objMap]] /= {})

====
