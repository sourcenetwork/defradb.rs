---- MODULE SagaxRawStreamIsolation ----
\* Model of concurrent-delete isolation for writable sagax raw collection and index streams.
\*
\* Two actors share a collection with a live document d (stored under doc_key(d) with a
\* separate tombstone key deleted_key(d)) and another document B (doc_key(B)):
\*   1. A reader transaction opens a raw stream ("collection" or "index") in either
\*      read-only or writable mode, scans d while live, and (when writable) updates B
\*      before committing under Regolith DefraLevel validation.
\*   2. A concurrent writer soft-deletes d by writing deleted_key(d) without modifying
\*      doc_key(d).
\*
\* Under Regolith DefraLevel validation, only validated point reads conflict with a
\* concurrent write to the same key; range iterators (ScanCheck::Stretch) and prefix
\* probes do not conflict, and a point read on doc_key(d) does not conflict with a
\* soft-delete that writes only deleted_key(d).
\*
\* The guards:
\*   - GateCollection: RawCollectionStream::open disables DeletedCursor when ~read_only,
\*     forcing per-document collection.is_deleted point reads on deleted_key(d).
\*   - GateIndex: RawIndexStream::open disables the has_no_markers prefix probe when
\*     ~read_only, forcing per-document collection.is_deleted point reads on deleted_key(d).
\*
\* crates/database/db/src/read/sagax_raw.rs RawCollectionStream::open,
\* open_txn_raw_collection_stream, RawIndexStream::open, open_txn_raw_index_stream;
\* crates/database/db/src/read/deleted_cursor.rs DeletedCursor::is_deleted,
\* DeletedCursor::has_no_markers.

\* Guard switches: TRUE keeps the read_only gate; FALSE drops it (RED runs).
CONSTANTS GateCollection, GateIndex

\* deletedMarker: whether deleted_key(d) has been committed by the concurrent soft-delete.
\* streamKind: "none", "collection", or "index".
\* readOnly: whether the reader transaction is read-only.
\* snapDeleted: whether d was already soft-deleted in the reader's snapshot.
\* markerMode: "none", "point" (validated point read on deleted_key(d)),
\*             "cursor" (unvalidated DeletedCursor), or "probe" (unvalidated prefix probe).
\* scannedLive: whether the reader observed d as live during its scan.
\* readDocPoint: whether the reader recorded a point read on doc_key(d) (index scans do,
\*               collection scans do not; neither conflicts with writing deleted_key(d)).
\* readDeletedPoint: whether the reader recorded a validated point read on deleted_key(d).
\* wroteOther: whether the writable reader mutated document B.
\* deletedAtCommit: whether deleted_key(d) was already committed when Commit executed.
\* outcome: "open", "committed", or "aborted".
VARIABLES deletedMarker, streamKind, readOnly, snapDeleted, markerMode,
          scannedLive, readDocPoint, readDeletedPoint, wroteOther, deletedAtCommit, outcome

vars == <<deletedMarker, streamKind, readOnly, snapDeleted, markerMode,
          scannedLive, readDocPoint, readDeletedPoint, wroteOther, deletedAtCommit, outcome>>

Init == /\ deletedMarker = FALSE
        /\ streamKind = "none"
        /\ readOnly = FALSE
        /\ snapDeleted = FALSE
        /\ markerMode = "none"
        /\ scannedLive = FALSE
        /\ readDocPoint = FALSE
        /\ readDeletedPoint = FALSE
        /\ wroteOther = FALSE
        /\ deletedAtCommit = FALSE
        /\ outcome = "open"

\* A concurrent writer commits a soft-delete of d, writing deleted_key(d) without touching
\* doc_key(d) or doc_key(B).
ConcurrentSoftDelete ==
    /\ ~deletedMarker
    /\ deletedMarker' = TRUE
    /\ UNCHANGED <<streamKind, readOnly, snapDeleted, markerMode,
                   scannedLive, readDocPoint, readDeletedPoint, wroteOther,
                   deletedAtCommit, outcome>>

\* Reader opens a collection or index raw stream in writable or read-only mode, pinning its
\* snapshot of deletedMarker and selecting the deletion-marker strategy.
Open(kind, ro) ==
    /\ streamKind = "none"
    /\ streamKind' = kind
    /\ readOnly' = ro
    /\ snapDeleted' = deletedMarker
    /\ markerMode' =
        IF kind = "collection" THEN
            IF (~ro /\ GateCollection) THEN "point" ELSE "cursor"
        ELSE
            IF (~ro /\ GateIndex) THEN "point" ELSE "probe"
    /\ UNCHANGED <<deletedMarker, scannedLive, readDocPoint, readDeletedPoint,
                   wroteOther, deletedAtCommit, outcome>>

\* Reader scans document d at its snapshot. Only a live document in the snapshot is emitted;
\* only markerMode = "point" records a validated point read on deleted_key(d).
ScanDoc ==
    /\ streamKind # "none"
    /\ outcome = "open"
    /\ ~scannedLive
    /\ ~snapDeleted
    /\ scannedLive' = TRUE
    /\ readDocPoint' = (streamKind = "index")
    /\ readDeletedPoint' = (markerMode = "point")
    /\ UNCHANGED <<deletedMarker, streamKind, readOnly, snapDeleted, markerMode,
                   wroteOther, deletedAtCommit, outcome>>

\* A writable reader updates document B so its transaction carries a write set into commit.
WriteOther ==
    /\ streamKind # "none"
    /\ outcome = "open"
    /\ ~readOnly
    /\ scannedLive
    /\ ~wroteOther
    /\ wroteOther' = TRUE
    /\ UNCHANGED <<deletedMarker, streamKind, readOnly, snapDeleted, markerMode,
                   scannedLive, readDocPoint, readDeletedPoint, deletedAtCommit, outcome>>

\* Reader attempts to commit under Regolith DefraLevel validation.
\* A concurrent soft-delete wrote deleted_key(d) between snapshot open and commit iff
\* (deletedMarker /\ ~snapDeleted). That write conflicts iff the reader is writable and
\* recorded a validated point read on deleted_key(d) (readDeletedPoint); readDocPoint alone
\* does not conflict because soft-delete does not modify doc_key(d).
Commit ==
    /\ streamKind # "none"
    /\ outcome = "open"
    /\ (readOnly \/ wroteOther)
    /\ deletedAtCommit' = deletedMarker
    /\ LET concurrentSoftDelete == deletedMarker /\ ~snapDeleted
           conflicts == ~readOnly /\ concurrentSoftDelete /\ readDeletedPoint
       IN outcome' = IF conflicts THEN "aborted" ELSE "committed"
    /\ UNCHANGED <<deletedMarker, streamKind, readOnly, snapDeleted, markerMode,
                   scannedLive, readDocPoint, readDeletedPoint, wroteOther>>

Next == ConcurrentSoftDelete
     \/ \E kind \in {"collection", "index"}, ro \in {FALSE, TRUE} : Open(kind, ro)
     \/ ScanDoc
     \/ WriteOther
     \/ Commit

Spec == Init /\ [][Next]_vars

\* A writable RawCollectionStream that observed live d and wrote B must conflict at commit
\* if d was concurrently soft-deleted after the reader's snapshot opened and before commit.
INV_WritableCollectionDeleteConflicts ==
    (streamKind = "collection" /\ ~readOnly /\ scannedLive /\ wroteOther
        /\ deletedAtCommit /\ ~snapDeleted)
        => outcome # "committed"

\* A writable RawIndexStream that observed live d and wrote B must conflict at commit if d
\* was concurrently soft-deleted after the reader's snapshot opened and before commit.
INV_WritableIndexDeleteConflicts ==
    (streamKind = "index" /\ ~readOnly /\ scannedLive /\ wroteOther
        /\ deletedAtCommit /\ ~snapDeleted)
        => outcome # "committed"

====
