------------------------- MODULE ChunkCandidateScope -------------------------
\* A search receives chunks in index order, nearest first. It skips chunks of
\* a book already on the page and stops once two valid books have qualified
\* and it has read a valid chunk scoring below the second book: until then an
\* unread chunk may tie with that book. Invalid chunks cannot qualify a book,
\* and a book already on the page does not fill a slot.
\* This fixed trace abstracts candidate widths, seen IDs, the source-index
\* lookup's entries, the excluded set, fallback and errors. SkipFound
\* abstracts skipping a found parent's chunks, RequireValid abstracts the
\* chunk checks, and SettleTies abstracts the passed_kth stop rule of a scoped
\* search. The lookup that lists a found book's chunks is capped. Its entries
\* are ordered by source ID and hash, not by distance, so a cut-short lookup
\* can list a later chunk while leaving out an earlier one. A search that kept
\* skipping from that partial list could skip one chunk of a found book and
\* still read another, so the search stops skipping altogether when the lookup
\* is cut short (EndOnPartial).
\* Models the candidate consumption in Found::take and Found::scope, the capped
\* lookup in Found::exclude_found, and passed_kth in
\* crates/engine/query/src/plan/chunk_similarity/search.rs and best.rs.
EXTENDS Naturals, Sequences, FiniteSets
\* Break any guard to exercise its failure mode.
\* WholeLookup says whether the capped lookup lists every chunk of a found
\* book, and EndOnPartial is the guard that ends skipping when it does not.
\* SkipFound says whether the source index lets the search skip at all, and
\* HonorSkip says whether it uses the listed chunks once it does.
CONSTANTS SkipFound, HonorSkip, RequireValid, SettleTies, WholeLookup, EndOnPartial
\* next is the cursor, found is the set on the page, read counts reads, and
\* seen holds the positions of the hits the search read. scoped says whether
\* the search still skips found books, listed holds the positions the lookups
\* listed for skipping, and reread counts the chunks of a book already on the
\* page that a skipping search read all the same.
VARIABLES next, found, read, seen, scoped, listed, reread
\* An invalid hit, three good hits of book 1, books 2 and 3 tied at 7, and
\* book 4 below them.
Hits == <<[book |-> 1, valid |-> FALSE, score |-> 9],
          [book |-> 1, valid |-> TRUE, score |-> 9],
          [book |-> 1, valid |-> TRUE, score |-> 8],
          [book |-> 1, valid |-> TRUE, score |-> 8],
          [book |-> 2, valid |-> TRUE, score |-> 7],
          [book |-> 3, valid |-> TRUE, score |-> 7],
          [book |-> 4, valid |-> TRUE, score |-> 6]>>
\* Every position that holds a chunk of book b.
Chunks(b) == {i \in 1..Len(Hits) : Hits[i].book = b}
\* What the lookup lists for the book found at position at: every chunk of
\* it, or, cut short, every chunk but the next position. The source index is
\* ordered by hash, so a cut-short list can skip one chunk and list a later one.
Lookup(b, at) == IF WholeLookup THEN Chunks(b) ELSE (Chunks(b) \ {at + 1})
\* The positions of valid hits the search has read.
ValidRead == {i \in seen : Hits[i].valid}
\* A found book's best score over the valid hits read for it.
Best(b) == CHOOSE s \in {Hits[i].score : i \in {j \in ValidRead : Hits[j].book = b}} :
             \A i \in ValidRead : Hits[i].book = b => Hits[i].score <= s
\* The second best score among found books: the score the page's last book has.
Cut == CHOOSE s \in {Best(b) : b \in found} :
         /\ Cardinality({b \in found : Best(b) > s}) < 2
         /\ Cardinality({b \in found : Best(b) >= s}) >= 2
\* Two books qualified. A scoped search waits under SettleTies for a read hit
\* below the cut; an unscoped search stops as soon as two books qualify.
Settled == /\ Cardinality(found) >= 2
           /\ (~SettleTies \/ ~scoped \/ \E i \in ValidRead : Hits[i].score < Cut)
\* The search has stopped: it settled or the index ran out.
Done == Settled \/ next > Len(Hits)
\* Start before the first hit with an empty page and no reads.
Init == /\ next = 1
        /\ found = {}
        /\ read = 0
        /\ seen = {}
        \* The search skips found books when it can, and no lookup has run.
        /\ scoped = SkipFound
        /\ listed = {}
        \* Nothing was read yet, so no found book was read again.
        /\ reread = 0
\* Take the next hit until the search settles or the input ends.
Step == /\ next <= Len(Hits)
        /\ ~Settled
        /\ LET hit == Hits[next]
               \* A skipping search does not get a listed chunk back. A chunk
               \* of a found book that no lookup listed still comes back.
               skip == scoped /\ HonorSkip /\ next \in listed
               \* This hit puts a new book on the page, so its chunks are looked up.
               placed == ~skip /\ (hit.valid \/ ~RequireValid) /\ hit.book \notin found
               \* The lookup came back cut short.
               short == placed /\ scoped /\ ~WholeLookup
           IN /\ next' = next + 1
              \* A cut-short lookup ends skipping for good under the guard.
              /\ scoped' = IF short /\ EndOnPartial THEN FALSE ELSE scoped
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
Spec == Init /\ [][Step]_<<next, found, read, seen, scoped, listed, reread>>
\* Every found book has an earlier valid hit.
INV_Checked == \A book \in found :
    \E i \in 1..(next - 1) : Hits[i].book = book /\ Hits[i].valid
\* On this fixed trace, the search reads the invalid hit, one chunk for each of
\* the four books, and one chunk below the cut. This is not a general width bound for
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
