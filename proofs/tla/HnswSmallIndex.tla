---------------------------- MODULE HnswSmallIndex ----------------------------
\* A reader searches a snapshot. Several vectors can have the same distance,
\* and graph links can hide the closest one. A small index can read every row.
\* Rust: crates/database/db/src/index/vector/engine/hnsw/search.rs search_with_ef_where
\* and crates/database/db/src/index/vector/engine/flat.rs search_prepared.
EXTENDS Naturals, FiniteSets \* Count rows and compare their distances.

CONSTANT Fault \* Select which rule to break, if any.
VARIABLES answer, scanned, known, breadth \* Record the returned row and how the reader found it.

Rows == 1..4 \* Two equal vectors, one closer vector, and one tombstone.
Live == 1..3 \* Row 4 has been deleted.
Reachable == {1, 2, 4} \* No graph link leads to row 3.
Distance(row) == IF row >= 3 THEN 0 ELSE 1 \* Rows 1 and 2 tie at distance 1.
Breadths == {3, 4} \* One breadth can cover every row, and the other cannot.
Count == IF known THEN Cardinality(Rows) ELSE 0 \* Legacy metadata lacks the count.

UseScan ==
    /\ Fault # "walkSmall" \* Let a small index bypass traversal.
    /\ (known \/ Fault = "trustLegacy") \* Only a counted snapshot can establish the bound.
    /\ (Count <= breadth \/ Fault = "ignoreBreadth") \* Read at most the breadth.

Init ==
    /\ answer = 0 /\ scanned = FALSE \* The reader has done no work yet.
    /\ known \in BOOLEAN /\ breadth \in Breadths \* Pick a snapshot and an effort for this reader.

Search ==
    /\ answer = 0 \* Only a reader that has not answered may search.
    /\ scanned' = UseScan \* Choose a path using this snapshot's metadata.
    /\ LET candidates == (IF scanned' THEN Rows ELSE Reachable) \cap Live \* Skip tombstones in either path.
       IN answer' \in {r \in candidates : \A s \in candidates : Distance(r) <= Distance(s)} \* Return a nearest live row.
    /\ UNCHANGED <<known, breadth>> \* Keep reading the same snapshot at the same effort.

Next == Search \/ UNCHANGED <<answer, scanned, known, breadth>> \* The reader can search or wait.

\* A counted small index finds the closest live vector even when links hide it.
FindsClosest == (known /\ Cardinality(Rows) <= breadth) => answer \in {0, 3}
\* A legacy snapshot cannot use its missing counts to justify a scan.
TrustworthyCount == scanned => known
\* The exact scan reads no more rows than the search breadth.
WithinBreadth == scanned => Cardinality(Rows) <= breadth
=============================================================================
