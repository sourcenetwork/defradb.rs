--------------------------- MODULE ChunkSourceScope ---------------------------
\* A reader searches for a passage by book title. Books can share that title.
\* Reuse the books found by the relation join, then read their chunks by source ID.
\* The usual checks still decide which chunks can reach the similarity sort.
\* Models Planner::chunk_source_index, TypeJoinOne::scope_chunk_scan, and
\* open_chunk_scope in crates/engine/query/src/planner/builder/chunk_scope.rs,
\* plan/type_join/type_join_one.rs, and plan/scan/chunk_scope.rs.
\* Finite pictures of the books and their chunks are enough to check the scan.
EXTENDS Naturals
\* Each switch lets one guard fail on its own.
CONSTANT Mode
\* What the title lookup returned, whether the index works, whether the title is required, and chunks read.
VARIABLES matches, indexed, required, reads
\* Two books may match and one may be outside the scope.
Books == {1, 2, 3}
\* There are two chunks per book, identified by book and slot.
Chunks == Books \X {1, 2}
\* These chunks pass the unchanged access and current-text checks.
Readable == {<<1, 1>>, <<2, 1>>, <<3, 1>>}
\* Keep the slots of every book in the given set.
Of(books) == {chunk \in Chunks : chunk[1] \in books}
\* Start before any chunk has been read, with any possible title lookup result.
Init == /\ matches \in SUBSET Books
        \* The scan may or may not support fetching chunks from the index.
        /\ indexed \in BOOLEAN
        \* In an OR filter a matching title might not be required.
        /\ required \in BOOLEAN
        \* No scan has run yet.
        /\ reads = {<<0, 0>>}
\* The scan runs once and uses the same title result for every chunk.
Next == /\ reads = {<<0, 0>>}
        \* Leave the title result and index capability as they were.
        /\ UNCHANGED <<matches, indexed, required>>
        \* The indexed scan visits every matching book and no others.
        /\ reads' = IF indexed /\ (required \/ Mode = "noShapeGuard")
                      THEN CASE Mode = "all" -> Chunks
                             \* A broken lookup keeps just the first of two matching books.
                             [] Mode = "first" /\ matches = {1, 2} -> Of({1})
                             \* With the guards intact, all matching books contribute.
                             [] OTHER -> Of(matches)
                      \* Without index support fall back to the usual scan.
                      ELSE IF Mode = "noFallback" THEN {} ELSE Chunks
\* Allow readers to stop after running the scan.
Spec == Init /\ [][Next]_<<matches, indexed, required, reads>>
\* The index never reads a chunk of an unrelated book.
OnlyScopedReads == reads = {<<0, 0>>} \/ ~(indexed /\ required) \/ reads \subseteq Of(matches)
\* For an optional title, model the other clause as accepting any chunk.
MatchesFilter == IF required THEN Of(matches) ELSE Chunks
\* Applying the ordinary checks gives exactly the same candidates as before.
SameCandidates == reads = {<<0, 0>>} \/ (reads \cap Readable \cap MatchesFilter) = (Readable \cap MatchesFilter)
=============================================================================
