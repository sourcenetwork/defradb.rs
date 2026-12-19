------------------------- MODULE GroupedSimilarity -------------------------
EXTENDS Naturals, FiniteSets

\* The story: a reader asks for one page of passages grouped by the article they
\* belong to: the best few articles, each with its best few passages. Smaller
\* numbers rank higher. A passage's rank is whatever the select scored it with: a
\* vector similarity or a `BM25` over the chunk text. The model never looks at
\* which one, only at the numbers, so both feed the same retention rules.
\*
\* Not every passage is scored. A `BM25` alias scores a passage holding none of
\* the query's terms zero, and a zero score there means "this passage was not
\* scored at all". The reader's page must then never show such a passage, and
\* never show its article on that passage's account, even when the page is not
\* full and the passage is the only one its article has. The guard that drops
\* such a row before any ranking reads it is `AdmitsScored`, and
\* `KeptPassagesAreScored` is what it buys.
\*
\* Keep only the best books and their best passages as each passage arrives.
\* The retained set must match sorting everything seen so far.
\*
\* What must never happen:
\*   - a kept page holds a passage that was not scored, or a kept book rests on
\*     one (KeptPassagesAreScored);
\*   - the retained rows differ from sorting everything seen so far (Exact);
\*   - the page holds more books, or more passages per book, than the reader
\*     asked for (BookBound, PassageBound).
\*
\* Code: crates/engine/query/src/plan/grouped_similarity.rs, GroupedSimilarityNode::leaders,
\* GroupedSimilarityNode::rank (the admission guard, `ZeroScore::NotScored`),
\* GroupedSimilarityNode::collect, and insert_passage, whose ranked rows
\* `crates/engine/query/src/planner/builder/grouped_similarity.rs` admits from a
\* `SIMILARITY` or a `BM25` alias, and whose scores
\* `crates/engine/query/src/runner/query/nested_fulltext.rs` computes for a grouped
\* chunk select.
\* The reader's two limits, whether the second pass re-reads the snapshot, the
\* admission guard's switch, and which stored passages the select never scored.
CONSTANTS CapBooks, CapPassages, Revisit, AdmitsScored, Unscored
\* What has been scanned, what the page keeps so far, which books won, and which
\* of the two passes is running.
VARIABLES seen, held, winners, filling

\* Seven passages belong to three books. The best books can arrive late.
Passages == 1..7
\* Passages 1, 4 and 7 are from one book. Passages 2 and 5 are from another.
Book(p) == IF p = 7 THEN 1 ELSE IF p > 3 THEN p - 3 ELSE p

\* The admission guard is a yes-or-no switch: on, an unscored passage is refused.
ASSUME AdmitsScored \in BOOLEAN
\* The unscored passages are stored passages.
ASSUME Unscored \subseteq Passages

\* The decision `GroupedSimilarityNode::rank` makes. A row is admitted when the
\* guard is off (then every row ranks) or when the select scored the row.
Admits(p) == ~AdmitsScored \/ p \notin Unscored

\* Drop the passages the guard refuses, so no ranking below ever sees them. With
\* the guard on this is a real filter; with it off it drops nothing.
Kept(rows) == {p \in rows : Admits(p)}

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
          \* Mark this passage as scanned, scored or not.
          /\ seen' = seen \cup {p}
          \* Drop an unscored passage (the guard), then find the highest-ranked
          \* passage per book, including the new one.
          /\ LET leaders == Leaders(Kept(held \cup {p}))
             \* Keep only the leading books when the book limit is enabled; hold
             \* their leaders, one passage each, until the second pass fills them.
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
          \* Add the passage only if its book won, dropping it when it is unscored.
          /\ LET rows == Kept(held \cup {q \in {p} : Book(q) \in winners})
             \* Apply the per-book passage limit when it is enabled.
             IN held' = IF CapPassages THEN BestPassages(rows) ELSE rows
     \* The winning books and the scan phase stay the same.
     /\ UNCHANGED <<winners, filling>>

\* Leaders agree with a fresh calculation, and filling keeps the winning books' best passages.
Exact ==
  IF filling
    THEN /\ winners = {Book(p) : p \in BestBooks(Kept(Passages))}
         /\ held = BestPassages({p \in Kept(seen) : Book(p) \in winners})
    ELSE held = BestBooks(Leaders(Kept(seen)))
\* Each result fits both limits.
BookBound == Cardinality(Leaders(held)) <= 2
PassageBound == \A p \in held : Cardinality({q \in held : Book(p) = Book(q)}) <= 2
\* No kept passage was left unscored, and no kept book rests on an unscored one.
\* The second half is read on a finished page only: while the second pass is
\* still running a winning book may have no passage kept yet, which is a page in
\* progress and not a page shown to the reader.
Complete == filling /\ seen = Passages
KeptPassagesAreScored ==
  /\ \A p \in held : p \notin Unscored
  /\ Complete => \A b \in winners : \E p \in held : Book(p) = b /\ p \notin Unscored
=============================================================================
