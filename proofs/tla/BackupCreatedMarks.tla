---- MODULE BackupCreatedMarks ----
\* The story, in plain words.
\*
\* A backup import marks the documents a backup created on a node, under the
\* backup's header: a genesis mark before any of the document's blocks is
\* stored, and a document mark once the document merges. A relationship in
\* the backup is restored only on a document one of the chain's files marked
\* created, because an incremental repeats the complete relationship set and
\* names no unchanged document.
\*
\* A document can also be purged and added again later under the same DocID,
\* with the same owner and content, which gives it the same genesis and DocID.
\* That new document is not the backup's creation: a purge ends the marks of
\* the document it removes, so an unchanged incremental that still holds a
\* grant on that DocID must not restore it on the recreated document.
\*
\* What happens: the node imports a full backup that creates document D and
\* marks it, grants reader R and exports the full backup. The node then
\* purges D and adds the same content again as owner; the purge clears the
\* created marks if the code does that. The node takes an unchanged
\* incremental over the full backup: the file writes no document record for D
\* because its history is the same, and carries the relationship set with R.
\* A target imports the chain: its full backup creates D with R, then its
\* purge and recreate clear D's marks, and the incremental tries to restore
\* R on the live D.
\*
\* What must never happen: a relationship is restored on a document the chain
\* did not create on this node - INV_NoGrantOnRecreated. A document that was
\* created and not purged may keep its grant: INV_LiveDocumentKeepsGrant.
\*
\* The guard, with a RED configuration that breaks it:
\*   - the purge clears the document's creation marks (Red_KeepStaleMarks):
\*     the recreated document still carries the chain's marks, and the
\*     incremental restores R onto it.
\*
\* What is abstracted: one document D, one reader relationship R and the one
\* full file and one incremental. The document's genesis and DocID are its
\* identity here, so a recreate has the same identity. Left out: the CAR
\* records, multiple documents, ACP policies and commits.
\*
\* Code it models:
\*   crates/database/db/src/collection/ops/purge.rs purge_rows,
\*     invalidate_created_marks, genesis_cid (a purge ends the marks);
\*   crates/database/db/src/backup/car_import/state.rs store_relationships,
\*     mark (a relationship is restored only under a chain file's mark; one
\*     on an object no mark names is accepted or skipped, never written);
\*   crates/database/db/src/backup/car_import/restore.rs Restore::created;
\*   crates/database/db/src/backup/car_import/record.rs genesis_mark, doc_mark.

EXTENDS Naturals

CONSTANTS
  \* "none": the contract's purge clears the marks | "keepStaleMarks": a
  \* purge leaves the marks, as if a purge were only a document delete.
  MarkBug

VARIABLES
  marked,     \* whether D carries the chain's creation mark
  live,       \* whether D is on the node
  recreated,  \* whether the live D was added again after the chain's purge
  granted,    \* whether reader R is installed on D
  imported    \* whether the target reconciled the chain's relationship set

TypeOK ==
  /\ marked \in BOOLEAN
  /\ live \in BOOLEAN
  /\ recreated \in BOOLEAN
  /\ granted \in BOOLEAN
  /\ imported \in BOOLEAN

vars == <<marked, live, recreated, granted, imported>>

Init ==
  /\ marked = FALSE
  /\ live = FALSE
  /\ recreated = FALSE
  /\ granted = FALSE
  /\ imported = FALSE

\* The full backup creates D on the node and marks it.
ImportFull ==
  /\ ~live
  /\ marked' = TRUE
  /\ live' = TRUE
  /\ recreated' = FALSE
  /\ granted' = TRUE
  /\ imported' = FALSE

\* The node purges D. A correct purge clears its creation marks.
Purge ==
  /\ live
  /\ live' = FALSE
  /\ marked' = (MarkBug = "keepStaleMarks" /\ marked)
  /\ UNCHANGED <<recreated, granted, imported>>

\* D is added again with the same identity, without R.
Recreate ==
  /\ ~live
  /\ live' = TRUE
  /\ recreated' = TRUE
  /\ granted' = FALSE
  /\ UNCHANGED <<marked, imported>>

\* The target imports the unchanged incremental. R is restored only if the
\* chain's creation mark stands for the live document.
ImportIncremental ==
  /\ live
  /\ granted' = marked
  /\ imported' = TRUE
  /\ UNCHANGED <<marked, live, recreated>>

Done == imported /\ UNCHANGED vars

Next == ImportFull \/ Purge \/ Recreate \/ ImportIncremental \/ Done

Spec == Init /\ [][Next]_vars

\* The recreated document never receives the old grant.
INV_NoGrantOnRecreated ==
  recreated /\ imported => ~granted

\* A live document the chain created and no purge removed keeps its grant.
INV_LiveDocumentKeepsGrant ==
  live /\ recreated = FALSE /\ imported => granted

====
