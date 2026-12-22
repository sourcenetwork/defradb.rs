---------------------------- MODULE DiskAnnRerank ----------------------------
\* The story, in plain words.
\*
\* A DiskANN search first walks the graph and collects candidate nodes, each
\* ranked by a small product-quantization code. It then scans the pending log
\* (writes not yet merged into the graph) and appends those candidates to the
\* same list, so a node updated and still pending can appear twice. The whole
\* list is sorted by the coarse code distance. The search then re-ranks full
\* vectors, nearest code first, until it has collected `L` slots of live,
\* admitted results. While the pending scan added anything to the list, it
\* collects `2 * L` slots instead; a merged index, with nothing pending,
\* collects `L`.
\*
\* A slot is the copies of one code: nodes that hold the same vector share a
\* code, so the sorted list holds them side by side. They take one slot
\* between them, however many there are, and every one of them is re-ranked
\* once its slot is taken, so a corpus that stores each vector five times
\* still has `L` different vectors in the answer pool rather than `L / 5`. A
\* pending candidate carries no code and is always a slot of its own.
\*
\* Who acts: one search. It reads its candidate list in code order, skips a
\* node it already saw in this search, skips a node the filter refuses or a
\* node that is deleted, and keeps the live admitted results of the first
\* `depth` slots.
\* If fewer than `k` results survive, it falls back to an exact scan of every
\* live admitted node; otherwise it sorts those results by their full vector
\* distance and answers the best `k`.
\*
\* What must never happen:
\*   * a search behind a pending backlog re-ranks only `L` results
\*     (INV_DeepBehindBacklog), or a merged search re-ranks `2 * L`
\*     (INV_MergedPaysNone);
\*   * the same node is answered twice because its graph and pending entries
\*     both ranked (INV_RankedEachIdOnce), or a refused/deleted node is kept
\*     (INV_RankedLiveAdmitted);
\*   * the depth counts refused, deleted or duplicate candidates instead of
\*     live admitted slots (INV_RankedCount), stealing a place from a
\*     selective filter's target, or counts every copy of one code as a slot
\*     of its own (INV_RankedCount), crowding distinct vectors out of the
\*     re-rank;
\*   * a short result list returns without the exact fallback
\*     (INV_FallbackFindsShortPage), or a live admitted nearest node within
\*     the re-rank depth, counted in slots, is left out of the answer
\*     (INV_NearestWithinDepth).
\*
\* Rust anchors: `DiskAnn::search_graph` and `DiskAnn::pending_candidates`
\* (`crates/database/db/src/index/vector/engine/diskann/graph.rs`), sorted by
\* `by_distance` in the same file, with `same_slot` and the slot count of the
\* re-rank loop.
EXTENDS Naturals, Sequences, FiniteSets, TLC

\* N: how many node ids exist. L: the search's re-rank width (`LSearch`).
\* K: how many results the query asks for.
\* Guard switches: a RED configuration flips one to plant the bug it names.
\*   DeepBehindBacklog: a pending scan doubles the re-rank depth to 2 * L.
\*   NoExtraWhenMerged: a merged index (nothing pending) uses L, not 2 * L.
\*   SkipSeen: the shared `seen` set skips a node the search already visited.
\*   CountAdmitted: the depth counts live admitted slots, not candidates
\*     consumed from the sorted list.
\*   CopiesShareSlot: the copies of one code take one slot of the depth, not
\*     one slot each.
\*   FallbackWhenShort: fewer than K results falls back to the exact scan.
CONSTANTS N, L, K,
          DeepBehindBacklog, NoExtraWhenMerged, SkipSeen, CountAdmitted,
          FallbackWhenShort, CopiesShareSlot

\* All node ids: every possible document in the store.
Nodes == 1..N
\* The nodes the graph walk returned. There are more than L of them so a
\* merged walk has to stop before the end of its code order.
Graph == 1..(N - 1)

\* The coarse code distance of a node: larger ids are nearer by code, so the
\* code order reverses the id order, and two neighbouring ids share a code, as
\* the copies of one vector do. Nodes 2 and 3 are copies when N = 4.
Code(n) == (N + 1 - n) \div 2
\* The full-vector distance of a node: node 1 is the true nearest.
Full(n) == n

\* A candidate entry: a node id, its code and full distances, and whether it
\* came from the graph walk (copy = 0) or the pending scan (copy = 1). The
\* copy field orders the same id's two entries, and the pending one, which
\* carries no code, sorts before every graph entry of its code distance (see
\* `BeforeCode`).
Entry(n, copy) == [id |-> n, code |-> Code(n), full |-> Full(n), copy |-> copy]

\* Whether entry a comes before entry b in the code-sorted candidate list:
\* smaller code distance first, then the pending entry, which carries no code,
\* before the graph entries, then smaller id, so the graph entries of one code
\* are side by side. (Rust: `by_distance`, comparing distance, code bytes,
\* then id.)
BeforeCode(a, b) ==
    a.code < b.code
    \/ (a.code = b.code
        /\ (a.copy > b.copy
            \/ (a.copy = b.copy /\ a.id < b.id)))

\* Whether two neighbouring entries are copies of one code, so that the
\* re-rank gives them one slot. Only graph entries have a code. (Rust:
\* `same_slot`.)
ExpectedSameSlot(a, b) == a.copy = 0 /\ b.copy = 0 /\ a.code = b.code

\* The relation the search uses: with the guard off, every entry is its own
\* slot, which is the bug a RED configuration plants.
SameSlot(a, b) == CopiesShareSlot /\ ExpectedSameSlot(a, b)

\* How many slots a list holds under the relation `Same`: an entry starts a
\* slot unless it is the same slot as the entry before it.
SlotsOf(s, Same(_, _)) ==
    Cardinality({i \in 1..Len(s) : i = 1 \/ ~Same(s[i - 1], s[i])})

\* Whether entry a comes before entry b in the full-vector answer order:
\* smaller full distance first, then smaller id. (Rust: the final sort of
\* `ranked` in `search_graph`.)
BeforeFull(a, b) ==
    a.full < b.full
    \/ (a.full = b.full
        /\ (a.id < b.id \/ (a.id = b.id /\ a.copy < b.copy)))

\* The sequence of a set of node ids, smallest id first.
SeqOf(S) ==
    [i \in 1..Cardinality(S) |->
        CHOOSE n \in S : Cardinality({m \in S : m < n}) = i - 1]

\* The entries the graph walk returned, one per graph node.
WalkEntries == [i \in 1..Cardinality(Graph) |-> Entry(SeqOf(Graph)[i], 0)]
\* The entries the pending scan appends, one per pending node (which may also
\* be in Graph: an updated document still in the graph).
PendingEntries(p) == [i \in 1..Cardinality(p) |-> Entry(SeqOf(p)[i], 1)]

\* The first n entries of s, or all of s when it is shorter.
Take(s, n) == SubSeq(s, 1, IF Len(s) < n THEN Len(s) ELSE n)

\* The candidate list search_graph ranks: the walk entries followed by the
\* pending entries, sorted by code distance. (Rust: `candidates.sort_by(by_distance)`.)
PoolFor(pendingSet) ==
    SortSeq(WalkEntries \o PendingEntries(pendingSet), BeforeCode)

\* Whether the pending scan added any candidate. The walk returned
\* `Cardinality(Graph)` entries, so a longer list means pending appended one.
\* (Rust: `candidates.len() > walked` before the sort.)
PendingAddedFor(pendingSet) ==
    Len(PoolFor(pendingSet)) > Cardinality(Graph)

\* The re-rank depth: 2 * L while pending added a candidate, L otherwise.
\* The switches turn each half into the bug a RED configuration checks.
DepthFor(added) ==
    IF added
    THEN IF DeepBehindBacklog THEN L * 2 ELSE L
    ELSE IF NoExtraWhenMerged THEN L ELSE L * 2

\* The expected depth rule, independent of the switches, for invariants.
ExpectedDepthFor(added) ==
    IF added THEN L * 2 ELSE L

\* Every node a search can answer: live and admitted by the filter.
\* live and admitted are state functions from Nodes to BOOLEAN.
VARIABLES live, admitted, pending, remaining, seen, ranked, consumed, depth,
          phase, answer

\* All variables, for stuttering steps.
vars == <<live, admitted, pending, remaining, seen, ranked, consumed, depth,
          phase, answer>>

\* The candidate list for the current pending set.
Pool == PoolFor(pending)
\* Whether pending added a candidate for the current pending set.
PendingAdded == PendingAddedFor(pending)
\* The expected depth for the current pending set.
ExpectedDepth == ExpectedDepthFor(PendingAdded)

\* The ids in the candidate list, and the live admitted ones among them.
PoolIds == Graph \cup pending
\* Every live admitted node in the current candidate pool.
EligiblePool == {n \in PoolIds : live[n] /\ admitted[n]}
\* Every live admitted node in the store, for the exact fallback scan.
EligibleNodes == {n \in Nodes : live[n] /\ admitted[n]}

\* Whether the search has collected enough results to stop: `depth` slots of
\* live admitted results when CountAdmitted, else candidates consumed, and in
\* either case not while the next candidate is another copy of the slot just
\* taken. (The buggy switch is a `candidates.truncate(depth)` regression that
\* lets refused, deleted and duplicate entries use up the depth budget.)
StopNow ==
    IF CountAdmitted
    THEN /\ SlotsOf(ranked, SameSlot) >= depth
         /\ IF remaining = <<>> \/ ranked = <<>>
            THEN TRUE
            ELSE ~SameSlot(ranked[Len(ranked)], Head(remaining))
    ELSE consumed >= depth

\* The entries of a set of node ids, one per id, in id order.
NodeEntries(S) ==
    [i \in 1..Cardinality(S) |-> Entry(SeqOf(S)[i], 0)]

\* Sort entries by full distance and keep the best K.
TopK(entries) == Take(SortSeq(entries, BeforeFull), K)

\* The exact scan's answer: the best K live admitted nodes in the store.
ExactTopK == TopK(NodeEntries(EligibleNodes))

\* The nearest live admitted node in the candidate pool, if any.
BestEligiblePool ==
    IF EligiblePool = {}
    \* None to compare.
    THEN 0
    \* The one with the smallest full distance (ties broken by id).
    ELSE CHOOSE n \in EligiblePool :
        \A m \in EligiblePool : Full(n) < Full(m) \/ (Full(n) = Full(m) /\ n <= m)

\* The positions of the pool that hold the first entry of a live admitted node:
\* the entries the re-rank can keep, a repeated id being skipped.
KeptPositions ==
    {i \in 1..Len(Pool) :
        /\ live[Pool[i].id] /\ admitted[Pool[i].id]
        /\ \A j \in 1..(i - 1) : Pool[j].id # Pool[i].id}

\* Those entries, in code order.
EligibleEntries ==
    [k \in 1..Cardinality(KeptPositions) |->
        Pool[CHOOSE p \in KeptPositions :
            Cardinality({q \in KeptPositions : q < p}) = k - 1]]

\* How many slots precede the slot of node n among the entries the re-rank can
\* keep, as the code order and the expected copies place it.
SlotsBefore(n) ==
    LET at == CHOOSE i \in 1..Len(EligibleEntries) : EligibleEntries[i].id = n
    IN SlotsOf(SubSeq(EligibleEntries, 1, at), ExpectedSameSlot) - 1

\* The starting state: any live and admitted subsets of the nodes, any set of
\* pending nodes, and a fresh search over the pool that pending and Graph make.
Init ==
    \* Choose which nodes are live (not deleted), and which the filter admits.
    /\ \E stateChoice \in ([Nodes -> BOOLEAN] \X [Nodes -> BOOLEAN] \X SUBSET Nodes) :
        \* The live flags, the admitted flags and the pending set.
        /\ live = stateChoice[1]
        /\ admitted = stateChoice[2]
        /\ pending = stateChoice[3]
    \* The candidate list starts sorted by code, with the depth from pending.
    /\ remaining = PoolFor(pending)
    /\ depth = DepthFor(PendingAddedFor(pending))
    \* Nothing seen, ranked or consumed yet; the search starts scanning.
    /\ seen = {}
    /\ ranked = <<>>
    /\ consumed = 0
    /\ phase = "scan"
    /\ answer = <<>>

\* One scan step: examine the head of the remaining list, unless the depth
\* budget is already reached, in which case Finish stops the loop.
Scan ==
    \* Only a searching state with a candidate left can scan.
    /\ phase = "scan"
    /\ remaining # <<>>
    /\ ~StopNow
    \* Look at the next candidate in code order.
    /\ LET e == Head(remaining)
       IN /\ remaining' = Tail(remaining)
          /\ consumed' = consumed + 1
          \* A node already seen is skipped (the shared `seen` set).
          /\ IF SkipSeen /\ e.id \in seen
             THEN UNCHANGED <<seen, ranked>>
             ELSE
                \* Record the id in `seen` before the filter test, as the Rust
                \* loop inserts into `seen` before checking `admit`.
                /\ seen' = IF SkipSeen THEN seen \cup {e.id} ELSE seen
                \* Keep the entry only when the node is live and admitted.
                /\ ranked' = IF live[e.id] /\ admitted[e.id]
                             THEN Append(ranked, e)
                             ELSE ranked
    /\ UNCHANGED <<live, admitted, pending, depth, phase, answer>>

\* Finish the search once nothing is left or the depth budget is reached:
\* sort by full distance and take K, or fall back to the exact scan when
\* fewer than K live admitted results survived and the fallback guard is on.
Finish ==
    \* Only a searching state can finish.
    /\ phase = "scan"
    \* Finish when the list ran out or the budget stopped the loop.
    /\ remaining = <<>> \/ StopNow
    /\ answer' =
        IF FallbackWhenShort /\ Len(ranked) < K
        \* Too short: the exact scan over the store.
        THEN ExactTopK
        \* Enough: sort the ranked results by full distance and take K.
        ELSE TopK(ranked)
    /\ phase' = "done"
    /\ UNCHANGED <<live, admitted, pending, remaining, seen, ranked, consumed,
                   depth>>

\* Any step: scan one candidate, or finish.
Next == Scan \/ Finish

\* The whole behavior: choose a starting state, then scan until done.
Spec == Init /\ [][Next]_vars

\* Promise: a search behind a pending backlog re-ranks 2 * L live admitted
\* results, not just L.
INV_DeepBehindBacklog ==
    PendingAdded => depth = 2 * L

\* Promise: a merged search (nothing pending) re-ranks only L results.
INV_MergedPaysNone ==
    ~PendingAdded => depth = L

\* Promise: no node id appears twice in the ranked results, even when an
\* updated node has both a graph entry and a pending entry.
INV_RankedEachIdOnce ==
    \A i \in 1..Len(ranked) :
        \A j \in 1..Len(ranked) :
            i < j => ranked[i].id # ranked[j].id

\* Promise: every ranked result is a live, admitted node; deleted and refused
\* candidates never take a result slot.
INV_RankedLiveAdmitted ==
    \A i \in 1..Len(ranked) : live[ranked[i].id] /\ admitted[ranked[i].id]

\* Promise: the re-rank stops with exactly the live admitted slots it can
\* hold: min(depth, slots of the distinct live admitted candidates in the
\* pool), however many copies the slots have.
INV_RankedCount ==
    phase = "done" =>
        LET held == SlotsOf(ranked, ExpectedSameSlot)
            available == SlotsOf(EligibleEntries, ExpectedSameSlot)
        IN held = IF depth < available THEN depth ELSE available

\* Promise: when enough results survive, the answer is the best K of the
\* ranked results by full distance.
INV_AnswerTopK ==
    phase = "done" /\ Len(ranked) >= K => answer = TopK(ranked)

\* Promise: a short result list falls back to the exact scan's best K.
INV_FallbackFindsShortPage ==
    phase = "done" /\ Len(ranked) < K => answer = ExactTopK

\* Promise: a live admitted nearest node in the candidate pool, within the
\* expected re-rank depth by code, counted in slots, is found in the answer.
INV_NearestWithinDepth ==
    \* Only once the search is done, with a live admitted candidate to find.
    (phase = "done" /\ EligiblePool # {}) =>
        \* Let best be the nearest eligible pool node and rank its slot.
        LET best == BestEligiblePool
            rank == SlotsBefore(best)
        \* If its slot is inside the expected depth, it is answered.
        IN rank < ExpectedDepth =>
            \E i \in 1..Len(answer) : answer[i].id = best
=============================================================================
