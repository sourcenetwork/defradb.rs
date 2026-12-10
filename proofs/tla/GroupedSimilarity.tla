------------------------- MODULE GroupedSimilarity -------------------------
EXTENDS Naturals, FiniteSets

\* Readers see scored passages in any storage order. Smaller numbers rank higher.
\* A passage's rank is whatever the select scored it with: a vector similarity or
\* a `BM25` over the chunk text. The model never looks at which one, only at the
\* numbers, so both feed the same retention rules.
\* Keep only the best books and their best passages as each passage arrives.
\* The retained set must match sorting everything seen so far.
\* Code: crates/engine/query/src/plan/grouped_similarity.rs, GroupedSimilarityNode::leaders,
\* GroupedSimilarityNode::collect, and insert_passage, whose ranked rows
\* `crates/engine/query/src/planner/builder/grouped_similarity.rs` admits from a
\* `SIMILARITY` or a `BM25` alias, and whose scores
\* `crates/engine/query/src/runner/query/nested_fulltext.rs` computes for a grouped
\* chunk select.
CONSTANTS CapBooks, CapPassages, Revisit
VARIABLES seen, held, winners, filling

\* Seven passages belong to three books. The best books can arrive late.
Passages == 1..7
\* Passages 1, 4 and 7 are from one book. Passages 2 and 5 are from another.
Book(p) == IF p = 7 THEN 1 ELSE IF p > 3 THEN p - 3 ELSE p

\* Keep only passages preceded by fewer than two better passages in their book.
BestPassages(rows) ==
  {p \in rows : Cardinality({q \in rows : Book(q) = Book(p) /\ q < p}) < 2}

\* Name every book by its highest-ranked passage.
Leaders(rows) ==
  {p \in rows : ~\E q \in rows : Book(q) = Book(p) /\ q < p}

\* Keep rows whose book's leader is among the two best leaders.
BestBooks(rows) ==
  LET leaders == Leaders(rows) IN
  {p \in rows : \E q \in leaders :
    Book(q) = Book(p) /\ Cardinality({r \in leaders : r < q}) < 2}

\* First remember only each page leader. Then revisit the snapshot for its passages.
Init == seen = {} /\ held = {} /\ winners = {} /\ filling = FALSE
Next ==
  \* First pass: scan one new passage to update the leading books.
  \/ /\ ~filling
     \* Pick any passage that has not been scanned in this pass.
     /\ \E p \in Passages \ seen :
          \* Mark this passage as scanned.
          /\ seen' = seen \cup {p}
          \* Find the highest-ranked passage per book, including the new passage.
          /\ LET leaders == Leaders(held \cup {p})
             \* Keep only the leading books when the book limit is enabled.
             IN held' = IF CapBooks THEN BestBooks(leaders) ELSE leaders
     \* The winning books and the scan phase stay the same.
     /\ UNCHANGED <<winners, filling>>
  \* Finish the first pass only after every passage has been scanned.
  \/ /\ ~filling /\ seen = Passages
     \* Record the books represented by the retained leaders.
     /\ winners' = {Book(p) : p \in held}
     \* Start filling the winning books with their best passages.
     /\ filling' = TRUE
     \* Clear the scan history when revisiting the snapshot.
     /\ seen' = IF Revisit THEN {} ELSE seen
     \* Clear the provisional leaders when starting that fresh scan.
     /\ held' = IF Revisit THEN {} ELSE held
  \* Second pass: scan one new passage to fill the winning books.
  \/ /\ filling
     \* Pick any passage that has not been scanned in this pass.
     /\ \E p \in Passages \ seen :
          \* Mark the passage as scanned even if its book did not win.
          /\ seen' = seen \cup {p}
          \* Add the passage only if its book won.
          /\ LET rows == held \cup {q \in {p} : Book(q) \in winners}
             \* Apply the per-book passage limit when it is enabled.
             IN held' = IF CapPassages THEN BestPassages(rows) ELSE rows
     \* The winning books and the scan phase stay the same.
     /\ UNCHANGED <<winners, filling>>

\* Leaders agree with a fresh calculation, and filling keeps the winning books' best passages.
Exact ==
  IF filling
    THEN /\ winners = {Book(p) : p \in BestBooks(Passages)}
         /\ held = BestPassages({p \in seen : Book(p) \in winners})
    ELSE held = BestBooks(Leaders(seen))
\* Each result fits both limits.
BookBound == Cardinality(Leaders(held)) <= 2
PassageBound == \A p \in held : Cardinality({q \in held : Book(p) = Book(q)}) <= 2
=============================================================================
