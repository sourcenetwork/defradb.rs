------------------------- MODULE ChunkCandidateScope -------------------------
\* A search receives chunks in index order, nearest first. It skips chunks of
\* a book already on the page and stops once two valid books have qualified
\* and it has read a valid chunk scoring below the second book: until then an
\* unread chunk may tie with that book. Invalid chunks cannot qualify a book,
\* and a book already on the page does not fill a slot.
\* This fixed trace abstracts candidate widths, seen IDs, the source-index
\* lookup's entries, the excluded set, fallback and errors. SkipFound
\* abstracts skipping a found parent's chunks, RequireValid abstracts the
\* chunk checks, and SettleTies abstracts the passed_kth stop rule of a search
\* settling ties. Once a hit places a book while the search scopes, the
\* search settles ties, and keeps doing so even after a cut-short lookup ends
\* scoping; a search that never scoped does not settle ties.
\* The lookup that lists a found book's chunks is capped: when it
\* comes back cut short it lists only the chunks up to the one that found the
\* book. A search that kept skipping from that list would get the book's
\* other chunks back, in searches sized for the books it still needs, so the
\* search stops skipping altogether (EndOnPartial).
\* Models the widening loop, its candidate budget and the passed_kth stop rule in
\* Widening::run of crates/engine/query/src/plan/chunk_similarity/widen.rs, and
\* the candidate consumption and the capped lookup in ChunkSearch::run and
\* Found::take, Found::skip of crates/engine/query/src/plan/chunk_similarity/search.rs.
\* passed_kth itself, best_per_parent and top_with_ties are in best.rs.
EXTENDS Naturals, Sequences, FiniteSets
\* Break any guard to exercise its failure mode. SkipFound is the guard that
\* skips a found book's listed chunks. WholeLookup says whether the capped
\* lookup lists every chunk of a found book, and EndOnPartial is the guard
\* that ends skipping when it does not.
CONSTANTS SkipFound, RequireValid, SettleTies, WholeLookup, EndOnPartial
\* next is the cursor, found is the set on the page, read counts reads, and
\* seen holds the positions of the hits the search read. scoped says whether
\* the search still scopes candidate searches, listed holds the positions the
\* lookups listed, and reread counts the chunks of a book already on the page
\* that a scoped search read all the same.
VARIABLES next, found, read, seen, scoped, listed, reread, settling
\* An invalid hit, two good hits of book 1, books 2 and 3 tied at 7, and
\* book 4 below them.
Hits == <<[book |-> 1, valid |-> FALSE, score |-> 9],
          [book |-> 1, valid |-> TRUE, score |-> 9],
          [book |-> 1, valid |-> TRUE, score |-> 8],
          [book |-> 2, valid |-> TRUE, score |-> 7],
          [book |-> 3, valid |-> TRUE, score |-> 7],
          [book |-> 4, valid |-> TRUE, score |-> 6]>>
\* Every position that holds a chunk of book b.
Chunks(b) == {i \in 1..Len(Hits) : Hits[i].book = b}
\* What the lookup lists for the book found at position at: every chunk of
\* it, or, cut short, only its chunks up to that position.
Lookup(b, at) == IF WholeLookup THEN Chunks(b) ELSE {i \in Chunks(b) : i <= at}
\* The positions of valid hits the search has read.
ValidRead == {i \in seen : Hits[i].valid}
\* A found book's best score over the valid hits read for it.
Best(b) == CHOOSE s \in {Hits[i].score : i \in {j \in ValidRead : Hits[j].book = b}} :
             \A i \in ValidRead : Hits[i].book = b => Hits[i].score <= s
\* The second best score among found books: the score the page's last book has.
Cut == CHOOSE s \in {Best(b) : b \in found} :
         /\ Cardinality({b \in found : Best(b) > s}) < 2
         /\ Cardinality({b \in found : Best(b) >= s}) >= 2
\* Two books qualified and, under SettleTies once a book was placed while the
\* search scoped, a read hit scored below the cut. A search that never scoped
\* stops as soon as two books qualify.
Settled == /\ Cardinality(found) >= 2
           /\ (~SettleTies \/ ~settling \/ \E i \in ValidRead : Hits[i].score < Cut)
\* The search has stopped: it settled or the index ran out.
Done == Settled \/ next > Len(Hits)
\* Start before the first hit with an empty page and no reads.
Init == /\ next = 1
        /\ found = {}
        /\ read = 0
        /\ seen = {}
        \* The search has a source index, so it can scope, and no lookup has run.
        /\ scoped = TRUE
        /\ listed = {}
        \* Nothing was read yet, so no found book was read again.
        /\ reread = 0
        \* No book is on the page yet, so it has no ties to settle.
        /\ settling = FALSE
\* Take the next hit until the search settles or the input ends.
Step == /\ next <= Len(Hits)
        /\ ~Settled
        /\ LET hit == Hits[next]
               \* A scoped search with SkipFound set does not get a listed chunk
               \* back. A chunk of a found book that no lookup listed still
               \* comes back, and with SkipFound broken every chunk comes back.
               skip == SkipFound /\ scoped /\ next \in listed
               \* This hit puts a new book on the page, so its chunks are looked up.
               placed == ~skip /\ (hit.valid \/ ~RequireValid) /\ hit.book \notin found
               \* The lookup came back cut short.
               short == placed /\ scoped /\ ~WholeLookup
           IN /\ next' = next + 1
              \* A cut-short lookup ends skipping for good under the guard.
              /\ scoped' = IF short /\ EndOnPartial THEN FALSE ELSE scoped
              \* Once a hit places a book while the search scopes, the search
              \* settles the page's ties, and keeps doing so after a cut-short
              \* lookup ends scoping. A search that never scoped has no cut to
              \* settle.
              /\ settling' = (settling \/ (placed /\ scoped))
              \* Under the guard a cut-short lookup drops the whole list.
              \* Otherwise a skipping search adds what the lookup listed,
              \* which without the guard may be an incomplete list.
              /\ listed' = IF short /\ EndOnPartial THEN {}
                            ELSE IF placed /\ scoped
                                 THEN listed \cup Lookup(hit.book, next)
                                 ELSE listed
              \* A skipping search that reads a chunk of a book already on the
              \* page spent that read on a book it did not need.
              /\ reread' = IF scoped /\ ~skip /\ hit.book \in found
                            THEN reread + 1 ELSE reread
              /\ read' = IF skip THEN read ELSE read + 1
              \* A skipped hit is not read, so it proves nothing about the cut.
              /\ seen' = IF skip THEN seen ELSE seen \cup {next}
              \* Only a checked hit can place a book on the page.
              /\ found' = IF ~skip /\ (hit.valid \/ ~RequireValid)
                          THEN found \cup {hit.book} ELSE found
\* Allow the finished query to stay finished.
Spec == Init /\ [][Step]_<<next, found, read, seen, scoped, listed, reread, settling>>
\* Every found book has an earlier valid hit.
INV_Checked == \A book \in found :
    \E i \in 1..(next - 1) : Hits[i].book = book /\ Hits[i].valid
\* On this fixed trace, the search settles after the invalid hit and one read
\* for each of the four books. This is not a general width bound for
\* ChunkSearch::run.
INV_Bounded == Settled => read <= 5
\* A stopped search has found every book with a valid hit tied with the
\* page's last book, so ranking can read each of them again.
INV_TiesReached == Done /\ Cardinality(found) >= 2 =>
    \A i \in 1..Len(Hits) :
        Hits[i].valid /\ Hits[i].score >= Cut => Hits[i].book \in found
\* A search that still skips found books has every chunk of each listed.
INV_WholeExclusion == scoped => \A b \in found : Chunks(b) \subseteq listed
\* A search that skips found books reads no chunk of a book on the page.
INV_NoReread == reread = 0
=============================================================================
