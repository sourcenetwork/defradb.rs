---- MODULE SagaxRawStream ----
\* Model of bounded streaming raw collection and index scans for sagax integration.
\* Verifies three properties across reader and concurrent writer steps:
\* 1. INV_BoundedPage: every pulled page has at most PageCap documents.
\* 2. INV_SingleSnapshot: index scans, doc reads, and late docID resolution share one snapshot.
\* 3. INV_ExplicitDeletedFlag: omitting eager docID lookup never marks a live doc deleted.
\*
\* crates/engine/query/src/sagax_bridge/exec.rs execute_lowered and run_prepared_stream drive pages.
\* crates/database/db/src/read/sagax_raw.rs AutoCommitRawStream holds one snapshot across pages and late resolve.
\* crates/engine/query/src/fetcher.rs RawDocEntry carries the explicit deletion flag.

EXTENDS Integers

\* Toggle switches allow red configs to isolate each bug fixed in sagax integration.
CONSTANTS BoundPages, SingleSnapshot, ExplicitDeleted, PageCap, TotalDocs

\* State tracking concurrent writer generation, reader snapshot, emitted counts, and deletion bit bug.
VARIABLES live, snapshot, indexGen, resolveGen, emittedDocs, lastPageLen, liveMarkedDeleted, closed

\* Tuple of all state variables for stuttering step expression.
vars == <<live, snapshot, indexGen, resolveGen, emittedDocs, lastPageLen, liveMarkedDeleted, closed>>

\* Initially generation is 0, no reader has opened, and no docs have been streamed.
Init == /\ live = 0
        /\ snapshot = -1
        /\ indexGen = -1
        /\ resolveGen = -1
        /\ emittedDocs = 0
        /\ lastPageLen = 0
        /\ liveMarkedDeleted = FALSE
        /\ closed = FALSE

\* A concurrent writer commits a new generation once (mutating docs and index together).
WriterCommit == /\ live = 0
                /\ live' = 1
                /\ UNCHANGED <<snapshot, indexGen, resolveGen, emittedDocs, lastPageLen, liveMarkedDeleted, closed>>

\* Reader opens its snapshot and starts the index or collection scan on it.
OpenAndIndex == /\ snapshot = -1
                /\ snapshot' = live
                /\ indexGen' = live
                /\ UNCHANGED <<live, resolveGen, emittedDocs, lastPageLen, liveMarkedDeleted, closed>>

\* Reader pulls one page of docs; BoundPages caps the batch to PageCap.
PullPage == /\ snapshot # -1
            /\ ~closed
            /\ emittedDocs < TotalDocs
            /\ LET step == IF BoundPages
                           THEN (IF TotalDocs - emittedDocs > PageCap THEN PageCap ELSE TotalDocs - emittedDocs)
                           ELSE TotalDocs
               IN /\ emittedDocs' = emittedDocs + step
                  /\ lastPageLen' = step
                  /\ liveMarkedDeleted' = (liveMarkedDeleted \/ (~ExplicitDeleted))
            /\ UNCHANGED <<live, snapshot, indexGen, resolveGen, closed>>

\* Reader performs late _docID resolution using either the pinned snapshot or live store.
LateResolve == /\ snapshot # -1
               /\ ~closed
               /\ emittedDocs > 0
               /\ resolveGen = -1
               /\ resolveGen' = IF SingleSnapshot THEN snapshot ELSE live
               /\ UNCHANGED <<live, snapshot, indexGen, emittedDocs, lastPageLen, liveMarkedDeleted, closed>>

\* Reader closes the stream and discards its read transaction after exhausting docs.
Close == /\ snapshot # -1
         /\ ~closed
         /\ emittedDocs >= TotalDocs
         /\ closed' = TRUE
         /\ UNCHANGED <<live, snapshot, indexGen, resolveGen, emittedDocs, lastPageLen, liveMarkedDeleted>>

\* Any enabled transition advances one step.
Next == WriterCommit \/ OpenAndIndex \/ PullPage \/ LateResolve \/ Close

\* Full temporal behavior specification allowing arbitrary interleaving.
Spec == Init /\ [][Next]_vars

\* Every pulled page respects the page size cap.
INV_BoundedPage == lastPageLen <= PageCap

\* Index scan and late docID resolution observe the exact same snapshot generation.
INV_SingleSnapshot == /\ (indexGen = -1 \/ indexGen = snapshot)
                      /\ (resolveGen = -1 \/ resolveGen = snapshot)

\* Omitting eager docID lookup never marks live records as deleted.
INV_ExplicitDeletedFlag == ~liveMarkedDeleted

====
