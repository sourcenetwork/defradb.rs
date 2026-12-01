------------------------- MODULE ChunkCandidateScope -------------------------
\* A search receives chunks in index order. It skips chunks of a book already
\* on the page and stops once two valid books have qualified. Invalid chunks
\* cannot qualify a book, and a book already on the page does not fill a slot.
\* This fixed trace abstracts candidate widths, seen IDs, the source-index
\* lookup, the excluded set, fallback and errors. SkipFound abstracts skipping
\* a found parent's chunks, and RequireValid abstracts the chunk checks.
\* Models the candidate consumption in ChunkSearch::run in
\* crates/engine/query/src/plan/chunk_similarity/search.rs.
EXTENDS Naturals, Sequences, FiniteSets
\* Break either guard to exercise the two failure modes.
CONSTANTS SkipFound, RequireValid
\* next is the cursor, found is the set on the page, and read counts reads.
VARIABLES next, found, read
\* An invalid hit is followed by two good hits of one book and a second book.
Hits == <<[book |-> 1, valid |-> FALSE], [book |-> 1, valid |-> TRUE],
           [book |-> 1, valid |-> TRUE], [book |-> 2, valid |-> TRUE]>>
\* Start before the first hit with an empty page and no reads.
Init == /\ next = 1
        /\ found = {}
        /\ read = 0
\* Take the next hit until two books have qualified or the input ends.
Step == /\ next <= Len(Hits)
        /\ Cardinality(found) < 2
        /\ LET hit == Hits[next]
               \* A found book no longer needs candidate reads.
               skip == SkipFound /\ hit.book \in found
           IN /\ next' = next + 1
              /\ read' = IF skip THEN read ELSE read + 1
              \* Only a checked hit can place a book on the page.
              /\ found' = IF ~skip /\ (hit.valid \/ ~RequireValid)
                          THEN found \cup {hit.book} ELSE found
\* Allow the finished query to stay finished.
Spec == Init /\ [][Step]_<<next, found, read>>
\* Every found book has an earlier valid hit.
INV_Checked == \A book \in found :
    \E i \in 1..(next - 1) : Hits[i].book = book /\ Hits[i].valid
\* On this fixed trace, both books qualify with one read each plus the
\* initial invalid hit. This is not a general width bound for ChunkSearch::run.
INV_Bounded == Cardinality(found) = 2 => read <= 3
=============================================================================
