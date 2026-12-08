---- MODULE HnswBreadth ----
\* A writer has room for two links. Two copies compete with a useful bridge.
\* A reader sees a legacy snapshot whose links missed the bridge. If the
\* records fit the search budget it can score them directly.
\* Rust: Heuristic::select in crates/database/db/src/index/vector/engine/select/heuristic.rs,
\* Hnsw::search_with_ef_where in crates/database/db/src/index/vector/engine/hnsw/search.rs,
\* and KvNodeStore::scan_nodes in crates/database/db/src/index/vector/store/kv.rs.
EXTENDS Naturals, Sequences
\* Each flag can plant a bug in one decision.
CONSTANTS PreferDistinct, ScanSmall, CheckBudget, KeepDistantCopies
\* The next neighbor in sorted order, the selected links and deferred copies.
\* The read sees stored records and reports which route and winner it chose.
\* distantBase tests two copies of a vector different from the base.
VARIABLES next, links, copies, stored, route, winner, distantBase
\* These fields make up the model's state.
vars == <<next, links, copies, stored, route, winner, distantBase>>
\* Candidates 1 and 2 are equal copies. When the bridge is present, it sorts last.
Candidates == IF distantBase THEN <<1, 2>> ELSE <<1, 2, 3>>
\* Unlike the two copies, candidate 3 matches the query.
Bridge == 3
\* The stored vectors may fit in three records or have a fourth tombstone.
Breadth == 3
\* Legacy metadata reports zero live records in either snapshot.
Init == /\ distantBase \in BOOLEAN
        /\ next = 1 /\ links = <<>> /\ copies = <<>>
        /\ stored \in {<<1, 2, 3>>, <<1, 2, 3, 4>>}
        /\ route = "waiting" /\ winner = 0
\* Consider one candidate while there is still room for a distinct vector.
Select == /\ next <= Len(Candidates) /\ Len(links) < 2
          \* Defer the second copy even when the distance to the base is positive.
          /\ IF PreferDistinct /\ next = 2
                THEN /\ copies' = IF ~distantBase \/ KeepDistantCopies
                                    THEN Append(copies, Candidates[next]) ELSE copies
                     /\ UNCHANGED links
                ELSE /\ links' = Append(links, Candidates[next])
                     /\ UNCHANGED copies
          \* Move to the next candidate, leaving the reader's snapshot alone.
          /\ next' = next + 1 /\ UNCHANGED <<stored, route, winner, distantBase>>
\* A copy can fill a spare slot once all distinct candidates were considered.
Fill == /\ next > Len(Candidates) /\ Len(links) < 2 /\ Len(copies) > 0
        /\ links' = Append(links, Head(copies)) /\ copies' = Tail(copies)
        /\ UNCHANGED <<next, stored, route, winner, distantBase>>
\* The reader either exhausts its bounded scan or follows the old graph.
Search == /\ route = "waiting"
          /\ route' = IF ScanSmall /\ (~CheckBudget \/ Len(stored) <= Breadth)
                         THEN "scan" ELSE "graph"
          \* A complete scan sees the bridge. The old graph only sees the copies.
          /\ winner' = IF route' = "scan" THEN Bridge ELSE 1
          /\ UNCHANGED <<next, links, copies, stored, distantBase>>
\* The writer and the reader can take their steps in either order.
Next == Select \/ Fill \/ Search
\* Start at Init and allow each step or no change.
Spec == Init /\ [][Next]_vars
\* When both slots are full, one points to the eligible bridge.
INV_BridgeSurvives == ~distantBase /\ Len(links) = 2 => Bridge \in {links[1], links[2]}
\* Once a small snapshot has been searched, its true match wins.
INV_SmallSearchFindsMatch == route # "waiting" /\ Len(stored) <= Breadth => winner = Bridge
\* The reader cannot use the exact path when the records exceed its budget.
INV_ScanFitsBudget == route = "scan" => Len(stored) <= Breadth
\* Once both candidates are considered, the second copy is queued or already linked.
INV_DistantCopyAvailable == distantBase /\ next > Len(Candidates) =>
    Len(links) = 2 \/ Len(copies) = 1
====
