-------------------------- MODULE OverlayFallback --------------------------
\* A reader wants both committed updates and its own writes. The stored index
\* starts empty. IndexManager::read_index can overlay one changed document.
\* Above that limit ordinary reads scan. A cursor still seeks its recorded key.
EXTENDS FiniteSets, Naturals
CONSTANT ReuseRuns                      \* Native readers refill from sorted runs.
CONSTANT KeepSeek                       \* Keep the saved key on a collection scan.
CONSTANT Bounded                        \* Stop the probe at one excess document.
CONSTANTS Fallback, Widen               \* Scan rows and widen BM25 candidates on overflow.
VARIABLES committed, own, answer         \* Live changes and the reader's result.
Docs == {1, 2, 3}                       \* Three keys exceed even the overflow witness.
Live == committed \cup own              \* Include the transaction's own updates.
Init == /\ committed \in SUBSET Docs    \* All possible committed writes.
        /\ own \in SUBSET Docs          \* All possible local writes.
        /\ answer = {0}                 \* Zero is not a document: no read yet.
Read == /\ answer = {0}                 \* Read once at this snapshot.
        /\ UNCHANGED <<committed, own>>  \* Reading never drains the index.
        /\ answer' = IF Cardinality(Live) <= 1 THEN Live  \* Overlay fits.
                     ELSE IF Fallback THEN Live           \* Scan the collection.
                     ELSE {4}                             \* Four marks an error.
Spec == Init /\ [][Read]_<<committed, own, answer>>       \* One read or stutter.
\* Every completed read returns all matching documents, never an overflow error.
Exact == answer = {0} \/ answer = Live
\* db/src/read/index_entries.rs candidate_short_ids returns None on overflow.
\* That means score all documents, not an empty list of candidates.
Candidates(rows) == IF Cardinality(Live) <= 1 THEN rows  \* Exact scalar index.
                    ELSE IF Widen THEN Docs              \* No candidate restriction.
                    ELSE {}                              \* Bug: skip all scores.
\* Every text hit passing the row filter still gets scored.
Scores == \A rows \in SUBSET Docs :                     \* Any scalar filter.
            \A hits \in SUBSET Docs :                   \* Any text matches.
              (hits \cap Candidates(rows)) \cap rows = hits \cap rows
\* IndexManager::read_index_for_scan keeps the seek after the boundary moves.
\* The saved key was zero. The old boundary row no longer passes the filter.
Resume == IF Cardinality(Live) <= 1 \/ KeepSeek  \* Can we still seek by key?
          THEN {k \in Live : k > 0}             \* Skip the old key exclusively.
          ELSE {}                               \* Searching for its absent ID exhausts the scan.
\* The next page and its lookahead survive a missing boundary row.
Boundary == Resume = Live
\* owed::waiting keeps at most one document plus the overflow witness.
Probe == IF Bounded /\ Cardinality(Live) > 1 THEN 2 ELSE Cardinality(Live)
\* LiveKeys keeps the nearest key and resumes strictly beyond that key.
Page(rows) == {k \in rows : \A other \in rows : k <= other}
Rest == Resume \ Page(Resume)           \* Later keys await the next page.
\* Split the input between two runs, each sorted in the same direction.
Left == Resume \cap {1, 3}              \* The first batch can straddle the second.
Right == Resume \ {1, 3}                \* The other batch holds the remaining key.
\* A refill reads the runs, not the source documents a second time.
Reopened == IF Rest = {} \/ ReuseRuns THEN {} ELSE Docs
\* Taking the nearer head preserves order and never reloads a document.
SinglePass == /\ Reopened = {}          \* No second collection pass.
              /\ \A done \in SUBSET Resume :  \* After any emitted prefix,
                   Page(Page(Left \ done) \cup Page(Right \ done)) = Page(Resume \ done)
\* No oversized overlay is built; each pass retains at most one key here.
Space == /\ Probe <= 2                  \* The third document need not be copied.
         /\ Cardinality(Page(Resume)) <= 1  \* First page fits.
         /\ Cardinality(Page(Rest)) <= 1    \* Refill fits too.
         /\ \A k \in Page(Resume) : \A next \in Rest : k < next  \* No repeats.
=============================================================================
