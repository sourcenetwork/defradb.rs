-------------------------- MODULE OverlayFallback --------------------------
\* A reader wants both committed updates and its own writes. The stored index
\* starts empty. IndexManager::read_index can overlay one changed document.
\* Above that limit the caller must scan, not fail or return stale entries.
EXTENDS FiniteSets, Naturals
CONSTANT Fallback                       \* Whether the caller handles overflow.
VARIABLES committed, own, answer         \* Live changes and the reader's result.
Docs == {1, 2}                          \* Either document may be updated.
Live == committed \cup own              \* Include the transaction's own updates.
Init == /\ committed \in SUBSET Docs    \* All possible committed writes.
        /\ own \in SUBSET Docs          \* All possible local writes.
        /\ answer = {0}                 \* Zero is not a document: no read yet.
Read == /\ answer = {0}                 \* Read once at this snapshot.
        /\ UNCHANGED <<committed, own>>  \* Reading never drains the index.
        /\ answer' = IF Cardinality(Live) <= 1 THEN Live  \* Overlay fits.
                     ELSE IF Fallback THEN Live           \* Scan the collection.
                     ELSE {3}                             \* Three marks an error.
Spec == Init /\ [][Read]_<<committed, own, answer>>       \* One read or stutter.
\* Every completed read returns all matching documents, never an overflow error.
Exact == answer = {0} \/ answer = Live
=============================================================================
