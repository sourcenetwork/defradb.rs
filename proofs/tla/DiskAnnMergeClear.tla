---- MODULE DiskAnnMergeClear ----
\* The story, in plain words.
\*
\* A DiskANN index keeps its build under one key range: its codebooks, one
\* code per node, the graph state, and the mark that it is trained. A merge
\* links pending vectors into the graph in one transaction, writing codes and
\* the graph state. A reindex or an index drop clears the whole range a page at
\* a time, in key order, one transaction per page. A truncate does not clear:
\* it moves the index to a new build (the next epoch) in one commit, and it
\* may do so between two pages of a reindex's or a drop's clear, which then
\* has to remove the new build too.
\*
\* A merge may rank by codes and codebooks it holds in memory, and then reads
\* neither from storage. So nothing it reads need change as the pages remove
\* them, and two things can go wrong:
\*   * a merge commits after a page removed part of the build, and its codes
\*     land behind the clear's cursor, where no later page looks: they outlive
\*     the clear, and the next build reads them as its own;
\*   * the same from a merge that commits while the first page runs: the page
\*     read the range before the merge's keys were in it;
\*   * the clear's position in the build before a truncate is taken for one in
\*     the new build: that position sorts before every new key, so the next
\*     page is the new build's first while it looks like a later one.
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
\*     again;
\*   * one truncate, at most once, between two pages: the index reads and
\*     writes a new build from then on. A merge of the build before conflicts
\*     on the epoch it read (VectorEpochIdentity.tla), and that build's keys
\*     are cleared apart (VectorEpochSwitch.tla), so neither is followed here.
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
\*     a merge that commits under that page makes the page run again;
\*   * PositionPerBuild: a cursor that is no key of the build the page reads is
\*     no cursor, so the page is that build's first (`remove_page`).
\*
\* Rust anchors: `crates/database/db/src/index/vector/engine/diskann/merge.rs`
\* `merge_plan`, `apply`; `crates/database/db/src/index/vector/store/kv.rs`
\* `remove_page`; `codec.rs` `CODEBOOK`, `CODE`, `GRAPH_STATE`, `TRAINED`.
\* A read validated at commit is regolith's `get`: a key written since the
\* reader's snapshot aborts it.

EXTENDS Naturals, FiniteSets

\* PageSize: keys a page removes. Moves: whether a truncate may move the index
\* during the clear. The three guards are switches so a RED configuration can
\* turn one off.
CONSTANTS PageSize, Moves, MergeReadsCodebook, FirstPageReadsState,
          PositionPerBuild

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

\* The keys of a built index before any merge of this run.
Built == {Codebook, Code, GraphState, Trained}

\* keys: the keys of the live build that exist.
\* build: the live build, 0 until a truncate moves the index to 1.
\* stateWrites: how many times the graph state was written, so a transaction
\*   can tell whether it changed since its snapshot.
\* merge: the merge's phase ("idle", "open", "committed", "refused"), and the
\*   graph state count its snapshot saw.
\* page: the open page's phase ("idle", "open"), the keys it picked, the
\*   graph state count its snapshot saw and whether it took itself for the
\*   first page of its build.
\* cursor: the last key a committed page removed, 0 before the first.
\* cursorBuild: the build that key is of.
\* cleared: whether the clear has removed everything it was going to.
\* late: a merge committed after a page of its build had committed.
VARIABLES keys, build, stateWrites, merge, page, cursor, cursorBuild, cleared,
          late

\* Every variable, for stuttering steps.
vars == <<keys, build, stateWrites, merge, page, cursor, cursorBuild, cleared,
          late>>

\* The cursor as far as the live build's keys go: one left from the build
\* before sorts before every one of them.
Position == IF cursorBuild = build THEN cursor ELSE 0

\* A page that opens no snapshot yet.
NoPage == [phase |-> "idle", picked |-> {}, seen |-> 0, first |-> FALSE]

\* A built index with one existing code, no merge and no page open.
Init ==
    /\ keys = Built
    /\ build = 0
    /\ stateWrites = 0
    /\ merge = [phase |-> "idle", seen |-> 0]
    /\ page = NoPage
    /\ cursor = 0
    /\ cursorBuild = 0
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
    /\ UNCHANGED <<keys, build, stateWrites, page, cursor, cursorBuild, cleared,
                   late>>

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
            /\ late' = (late \/ Position > 0 \/ cleared)
       ELSE /\ merge' = [merge EXCEPT !.phase = "refused"]
            /\ UNCHANGED <<keys, stateWrites, late>>
    /\ UNCHANGED <<build, page, cursor, cursorBuild, cleared>>

\* A truncate, between two pages: the new build is in place, and a merge of
\* the old one is over (it conflicts).
Move ==
    /\ Moves
    /\ build = 0
    /\ ~cleared
    /\ page.phase = "idle"
    /\ build' = 1
    /\ keys' = Built
    /\ merge' = [phase |-> "idle", seen |-> 0]
    /\ late' = FALSE
    /\ UNCHANGED <<stateWrites, page, cursor, cursorBuild, cleared>>

\* The keys a page starting now picks: the next PageSize after the cursor.
NextPage ==
    LET after == {k \in keys : k > Position}
        Rank(k) == Cardinality({j \in after : j < k})
    IN {k \in after : Rank(k) < PageSize}

\* A page starts at the current state.
PageBegin ==
    /\ ~cleared
    /\ page.phase = "idle"
    /\ page' = [phase |-> "open", picked |-> NextPage, seen |-> stateWrites,
                \* With the guard a cursor of another build is none; without
                \* it, only a clear that has removed nothing yet is at its
                \* first page.
                first |-> IF PositionPerBuild THEN Position = 0
                          ELSE cursor = 0]
    /\ UNCHANGED <<keys, build, stateWrites, merge, cursor, cursorBuild, cleared,
                   late>>

\* The page commits. The first page, with the guard, read the graph state, so
\* a write of it since the snapshot makes the page run again. A page removes
\* what it picked; the one that finds no key past its cursor ends the clear.
PageCommit ==
    /\ page.phase = "open"
    /\ IF page.first /\ FirstPageReadsState /\ stateWrites # page.seen
       THEN UNCHANGED <<keys, cursor, cursorBuild, cleared>>
       ELSE /\ keys' = keys \ page.picked
            /\ IF page.picked = {}
               THEN /\ cleared' = TRUE
                    /\ UNCHANGED <<cursor, cursorBuild>>
               ELSE /\ cursor' = CHOOSE k \in page.picked :
                                    \A j \in page.picked : j <= k
                    /\ cursorBuild' = build
                    /\ UNCHANGED cleared
    /\ page' = NoPage
    /\ UNCHANGED <<build, stateWrites, merge, late>>

\* The clear has finished and the merge has ended: nothing else happens.
Done ==
    /\ cleared
    /\ merge.phase # "open"
    /\ UNCHANGED vars

\* The merge, the clear and the truncate take steps in any order.
Next == MergeBegin \/ MergeCommit \/ Move \/ PageBegin \/ PageCommit \/ Done

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Promise: once the clear is done, no key of the live build is left.
INV_NothingSurvives == cleared => keys = {}

\* Promise: no merge commits once a page of the clear has committed.
INV_NoCommitIntoClear == ~late
====
