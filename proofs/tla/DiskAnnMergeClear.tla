---- MODULE DiskAnnMergeClear ----
\* The story, in plain words.
\*
\* A DiskANN index keeps its build under one key range: its codebooks, one
\* code per node, the graph state, and the mark that it is trained. A merge
\* links pending vectors into the graph in one transaction, writing codes and
\* the graph state. A reindex or an index drop clears the whole range a page at
\* a time, in key order, one transaction per page.
\*
\* A merge may rank by codes and codebooks it holds in memory, and then reads
\* neither from storage. So nothing it reads need change as the pages remove
\* them, and two things can go wrong:
\*   * a merge commits after a page removed part of the build, and its codes
\*     land behind the clear's cursor, where no later page looks: they outlive
\*     the clear, and the next build reads them as its own;
\*   * the same from a merge that commits while the first page runs: the page
\*     read the range before the merge's keys were in it.
\*
\* The keys, in the order the clear removes them: the codebook, the code of a
\* node with a low id (the one the merge adds, sorting before the others), the
\* code of an existing node, the graph state, and the trained mark.
\*
\* Who acts:
\*   * one merge: it begins, reading what it decides by, and later commits or
\*     conflicts;
\*   * one clear: each page begins at a snapshot, picking the next keys after
\*     its cursor, and later commits, deleting them, or conflicts and runs
\*     again.
\*
\* What must never happen:
\*   * a key of the build outlives its clear (INV_NothingSurvives);
\*   * a merge commits once a page of the clear has committed
\*     (INV_NoCommitIntoClear): it wrote into a build that is going away.
\*
\* The guards the Rust code keeps:
\*   * MergeReadsCodebook: a merge reads the first key of the range, the
\*     codebook, validated (merge.rs `DiskAnn::apply`), so once the first page
\*     committed, a merge under way conflicts and a later one finds nothing;
\*   * FirstPageReadsState: the first page reads the graph state, validated
\*     (store/kv.rs `KvNodeStore::remove_page`), which every merge writes, so
\*     a merge that commits under that page makes the page run again.
\*
\* Rust anchors: `crates/database/db/src/index/vector/engine/diskann/merge.rs`
\* `merge_plan`, `apply`; `crates/database/db/src/index/vector/store/kv.rs`
\* `remove_page`; `codec.rs` `CODEBOOK`, `CODE`, `GRAPH_STATE`, `TRAINED`.
\* A read validated at commit is regolith's `get`: a key written since the
\* reader's snapshot aborts it.

EXTENDS Naturals, FiniteSets

\* PageSize: keys a page removes. The two guards are switches so a RED
\* configuration can turn one off.
CONSTANTS PageSize, MergeReadsCodebook, FirstPageReadsState

\* The keys, numbered in the order a page removes them.
Codebook == 1
\* The code of the node the merge adds, sorting before the existing one.
LowCode == 2
\* The code of an existing node.
Code == 3
\* The graph state.
GraphState == 4
\* The trained mark.
Trained == 5

\* Every key of the range.
Keys == {Codebook, LowCode, Code, GraphState, Trained}

\* keys: the keys that exist.
\* stateWrites: how many times the graph state was written, so a transaction
\*   can tell whether it changed since its snapshot.
\* merge: the merge's phase ("idle", "open", "committed", "refused"), and the
\*   graph state count its snapshot saw.
\* page: the open page's phase ("idle", "open"), the keys it picked and the
\*   graph state count its snapshot saw.
\* cursor: the last key a committed page removed, 0 before the first.
\* cleared: whether the clear has removed everything it was going to.
\* late: a merge committed after a page had committed.
VARIABLES keys, stateWrites, merge, page, cursor, cleared, late

\* Every variable, for stuttering steps.
vars == <<keys, stateWrites, merge, page, cursor, cleared, late>>

\* A built index with one existing code, no merge and no page open.
Init ==
    /\ keys = {Codebook, Code, GraphState, Trained}
    /\ stateWrites = 0
    /\ merge = [phase |-> "idle", seen |-> 0]
    /\ page = [phase |-> "idle", picked |-> {}, seen |-> 0]
    /\ cursor = 0
    /\ cleared = FALSE
    /\ late = FALSE

\* The merge starts: it plans nothing without the trained mark, and reading
\* the codebook refuses one that is gone (the guard). It holds its codes in
\* memory.
MergeBegin ==
    /\ merge.phase = "idle"
    /\ Trained \in keys
    /\ MergeReadsCodebook => Codebook \in keys
    /\ merge' = [phase |-> "open", seen |-> stateWrites]
    /\ UNCHANGED <<keys, stateWrites, page, cursor, cleared, late>>

\* The merge commits: what it read must be unchanged. It always reads the
\* trained mark and the graph state; with the guard, the codebook too. Then it
\* adds a code and rewrites the graph state.
MergeCommit ==
    /\ merge.phase = "open"
    /\ IF /\ Trained \in keys
          /\ stateWrites = merge.seen
          /\ GraphState \in keys
          /\ MergeReadsCodebook => Codebook \in keys
       THEN /\ keys' = keys \cup {LowCode}
            /\ stateWrites' = stateWrites + 1
            /\ merge' = [merge EXCEPT !.phase = "committed"]
            /\ late' = (late \/ cursor > 0 \/ cleared)
       ELSE /\ merge' = [merge EXCEPT !.phase = "refused"]
            /\ UNCHANGED <<keys, stateWrites, late>>
    /\ UNCHANGED <<page, cursor, cleared>>

\* The keys a page starting now picks: the next PageSize after the cursor.
NextPage ==
    LET after == {k \in keys : k > cursor}
        Rank(k) == Cardinality({j \in after : j < k})
    IN {k \in after : Rank(k) < PageSize}

\* A page starts at the current state.
PageBegin ==
    /\ ~cleared
    /\ page.phase = "idle"
    /\ page' = [phase |-> "open", picked |-> NextPage, seen |-> stateWrites]
    /\ UNCHANGED <<keys, stateWrites, merge, cursor, cleared, late>>

\* The page commits. The first page, with the guard, read the graph state, so
\* a write of it since the snapshot makes the page run again. A page removes
\* what it picked; the one that finds no key past its cursor ends the clear.
PageCommit ==
    /\ page.phase = "open"
    /\ IF cursor = 0 /\ FirstPageReadsState /\ stateWrites # page.seen
       THEN UNCHANGED <<keys, cursor, cleared>>
       ELSE /\ keys' = keys \ page.picked
            /\ IF page.picked = {}
               THEN /\ cleared' = TRUE
                    /\ UNCHANGED cursor
               ELSE /\ cursor' = CHOOSE k \in page.picked :
                                    \A j \in page.picked : j <= k
                    /\ UNCHANGED cleared
    /\ page' = [phase |-> "idle", picked |-> {}, seen |-> 0]
    /\ UNCHANGED <<stateWrites, merge, late>>

\* The clear has finished and the merge has ended: nothing else happens.
Done ==
    /\ cleared
    /\ merge.phase # "open"
    /\ UNCHANGED vars

\* The merge and the clear take steps in any order.
Next == MergeBegin \/ MergeCommit \/ PageBegin \/ PageCommit \/ Done

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Promise: once the clear is done, no key of the build it cleared is left.
INV_NothingSurvives == cleared => keys = {}

\* Promise: no merge commits once a page of the clear has committed.
INV_NoCommitIntoClear == ~late
====
