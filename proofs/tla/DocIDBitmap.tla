---- MODULE DocIDBitmap ----
\* The story: two writers update one collection's DocID bitmap at the same
\* time. A writer may mark a document present (create) or deleted. The stored
\* value keeps two growing sets, present and deleted, and a live document is one
\* that is present and not deleted.
\*
\* Each writer first takes a snapshot of the bitmap, then applies its mark. A
\* correct writer merges its mark into the current bitmap. A broken writer
\* replaces the bitmap with its stale snapshot plus its own mark, losing the
\* other writer's committed mark.
\*
\* A count of live documents subtracts deleted IDs from present IDs. A broken
\* count reports only present IDs, so it counts a deleted document as live.
\*
\* What must never happen: a committed create or delete mark is lost from the
\* stored bitmap, or a live count includes a document marked deleted.
\*
\* Not modelled: the seed an open writes for a collection with no bitmap
\* (DB::backfill_docid_bitmaps), which runs before the database is handed to
\* any caller and so races no writer, and the guard that picks the bitmap for
\* a COUNT (execute_top_level_aggregate), a check of the request alone that
\* the testo scenarios under defra.docid_bitmap.count cover.
\*
\* Rust: crates/engine/storage/src/backends/regolith/merge/docid_bitmap.rs
\* full, fold, live_documents, mark_live, mark_deleted;
\* crates/database/db/src/docid/bitmap.rs add, remove, live_count.
EXTENDS Naturals, FiniteSets

\* The documents whose IDs can be marked.
CONSTANTS Docs, Writers, Merge, CountLive

\* Both guard switches are booleans.
ASSUME Merge \in BOOLEAN
ASSUME CountLive \in BOOLEAN

\* Two writers are enough to interleave a snapshot, a competing commit, and an
\* overwrite. The concrete instances are in the configurations.
ASSUME IsFiniteSet(Writers) /\ Cardinality(Writers) >= 2

VARIABLES
  \* Each writer chooses whether to create or delete one document.
  kind,
  \* The document each writer's mark names.
  doc,
  \* Each writer's stale snapshot of the two sets.
  snapPresent,
  snapDeleted,
  \* Writers not yet staged, staged, or committed.
  pc,
  \* Writers whose marks have committed.
  applied,
  \* The stored bitmap state.
  present,
  deleted

\* Every variable, for saying a step leaves them unchanged.
vars == <<kind, doc, snapPresent, snapDeleted, pc, applied, present, deleted>>

\* Every variable has the shape it should.
TypeOK ==
  /\ kind \in [Writers -> {"live", "deleted"}]
  /\ doc \in [Writers -> Docs]
  /\ snapPresent \in [Writers -> SUBSET Docs]
  /\ snapDeleted \in [Writers -> SUBSET Docs]
  /\ pc \in [Writers -> {"idle", "staged", "committed"}]
  /\ applied \subseteq Writers
  /\ present \subseteq Docs
  /\ deleted \subseteq Docs

\* Start empty, with each writer free to pick a mark and take the empty snapshot.
Init ==
  /\ kind \in [Writers -> {"live", "deleted"}]
  /\ doc \in [Writers -> Docs]
  /\ snapPresent = [writer \in Writers |-> {}]
  /\ snapDeleted = [writer \in Writers |-> {}]
  /\ pc = [writer \in Writers |-> "idle"]
  /\ applied = {}
  /\ present = {}
  /\ deleted = {}

\* A writer reads the current bitmap, recording the stale snapshot it will
\* later try to write if Merge is off.
Stage(writer) ==
  /\ pc[writer] = "idle"
  /\ snapPresent' = [snapPresent EXCEPT ![writer] = present]
  /\ snapDeleted' = [snapDeleted EXCEPT ![writer] = deleted]
  /\ pc' = [pc EXCEPT ![writer] = "staged"]
  /\ UNCHANGED <<kind, doc, applied, present, deleted>>

\* The IDs a writer's mark contributes to each set.
MarkPresent(writer) == IF kind[writer] = "live" THEN {doc[writer]} ELSE {}
MarkDeleted(writer) == IF kind[writer] = "deleted" THEN {doc[writer]} ELSE {}

\* A staged writer applies its mark. With Merge on, the mark joins the current
\* bitmap. With Merge off, the stale snapshot replaces the current bitmap first,
\* which can drop another writer's committed mark.
Apply(writer) ==
  /\ pc[writer] = "staged"
  /\ present' =
       IF Merge
       THEN present \cup MarkPresent(writer)
       ELSE snapPresent[writer] \cup MarkPresent(writer)
  /\ deleted' =
       IF Merge
       THEN deleted \cup MarkDeleted(writer)
       ELSE snapDeleted[writer] \cup MarkDeleted(writer)
  /\ applied' = applied \cup {writer}
  /\ pc' = [pc EXCEPT ![writer] = "committed"]
  /\ UNCHANGED <<kind, doc, snapPresent, snapDeleted>>

\* Writers take any enabled step.
Next == \E writer \in Writers : Stage(writer) \/ Apply(writer)

\* The whole behavior: initialize, then let writers act in any order.
Spec == Init /\ [][Next]_vars

\* The create marks the committed writers should have placed in present.
ExpectedPresent == UNION {MarkPresent(writer) : writer \in applied}

\* The delete marks the committed writers should have placed in deleted.
ExpectedDeleted == UNION {MarkDeleted(writer) : writer \in applied}

\* Every committed mark remains in the stored bitmap.
INV_NoLostMark == ExpectedPresent \subseteq present /\ ExpectedDeleted \subseteq deleted

\* The count reports exactly present minus deleted.
INV_CountLive ==
  (IF CountLive
   THEN Cardinality(present \ deleted)
   ELSE Cardinality(present)) = Cardinality(present \ deleted)

\* A document marked deleted is never counted as live.
INV_DeleteWins == deleted \cap (present \ deleted) = {}

====
