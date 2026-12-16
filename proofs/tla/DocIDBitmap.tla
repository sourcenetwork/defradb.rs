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
\* The bitmap is opt-in. A collection carries the flag `Enabled`; without it the
\* count scans the collection's live rows and never reads the bitmap, so a wrong
\* bitmap cannot answer a count. With it, the bitmap is rebuilt once, from the
\* rows, before any writer runs (`Build`), and only from then on is it the
\* count's source (`built`). `GuardBuilt` is the guard a count applies: with it,
\* a count of a collection whose rebuild has not happened scans; without it, the
\* count trusts a bitmap nothing built, which is the RED `Red_TrustsUnbuilt`.
\*
\* A count of live documents subtracts deleted IDs from present IDs. A broken
\* count reports only present IDs, so it counts a deleted document as live
\* (`Red_CountPresent`).
\*
\* What must never happen: a committed create or delete mark is lost from the
\* stored bitmap, or an answered count disagrees with the collection's live
\* rows.
\*
\* Not modelled: the flag's per-root consistency (a patch sets it on every
\* version of one collection, checked by `validate_docid_bitmap_consistent`),
\* the delete of an unflagged root's value at open, and the delete of a root's
\* value and marker with its last version; and which path answers a flagged
\* count (execute_top_level_aggregate, and the lowering that declines it), a
\* check of the request and the collection definition alone, rather than an
\* interleaving.
\*
\* Rust: crates/engine/storage/src/backends/regolith/merge/docid_bitmap.rs
\* full, fold, live_documents, mark_live, mark_deleted, state_from_ids;
\* crates/database/db/src/docid/bitmap.rs enabled, add, remove, remove_many,
\* rebuild, disable, count_in_txn.
EXTENDS Naturals, FiniteSets

\* The documents whose IDs can be marked.
CONSTANTS Docs, Writers, Merge, CountLive, Enabled, GuardBuilt, Rebuild
\* The disabled-write safeguard can be removed independently of every other guard.
CONSTANT RespectDisabled

\* The documents the collection holds before the open rebuilds anything: the
\* rows a collection has when the flag is turned on for it.
CONSTANTS Prior

\* Every guard switch is a boolean.
ASSUME Merge \in BOOLEAN
ASSUME CountLive \in BOOLEAN
ASSUME Enabled \in BOOLEAN
ASSUME GuardBuilt \in BOOLEAN
ASSUME Rebuild \in BOOLEAN

\* Two writers are enough to interleave a snapshot, a competing commit, and an
\* overwrite. The concrete instances are in the configurations.
ASSUME IsFiniteSet(Writers) /\ Cardinality(Writers) >= 2
ASSUME Prior \subseteq Docs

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
  deleted,
  \* The collection's live documents, which is what a count must equal.
  rows,
  \* Whether an open rebuilt the bitmap from the rows.
  built,
  \* Whether the last answer is still the one the state supports.
  answered,
  \* The last count answered.
  counted

\* Every variable, for saying a step leaves them unchanged.
vars == <<kind, doc, snapPresent, snapDeleted, pc, applied, present, deleted,
          rows, built, answered, counted>>

\* Every variable has the shape it should.
TypeOK ==
  /\ kind \in [Writers -> {"live", "deleted"}]
  /\ doc \in [Writers -> Docs]
  \* A deleted short ID is never marked live again: a re-created document gets
  \* a fresh one, so each document here carries at most one writer's mark and
  \* the bitmap's "a deleted bit stays set" cannot hide a live row.
  /\ \A w1, w2 \in Writers : w1 /= w2 => doc[w1] /= doc[w2]
  /\ snapPresent \in [Writers -> SUBSET Docs]
  /\ snapDeleted \in [Writers -> SUBSET Docs]
  /\ pc \in [Writers -> {"idle", "staged", "committed"}]
  /\ applied \subseteq Writers
  /\ present \subseteq Docs
  /\ deleted \subseteq Docs
  /\ rows \subseteq Docs
  /\ built \in BOOLEAN
  /\ answered \in BOOLEAN
  /\ counted \in Nat

\* Start empty, with each writer free to pick a mark and take the empty
\* snapshot. The bitmap has not been built: only an open builds one.
Init ==
  /\ kind \in [Writers -> {"live", "deleted"}]
  /\ doc \in [Writers -> Docs]
  \* A deleted short ID is never marked live again: a re-created document gets
  \* a fresh one, so each document here carries at most one writer's mark and
  \* the bitmap's "a deleted bit stays set" cannot hide a live row.
  /\ \A w1, w2 \in Writers : w1 /= w2 => doc[w1] /= doc[w2]
  /\ snapPresent = [writer \in Writers |-> {}]
  /\ snapDeleted = [writer \in Writers |-> {}]
  /\ pc = [writer \in Writers |-> "idle"]
  /\ applied = {}
  /\ present = {}
  /\ deleted = {}
  /\ rows = Prior
  /\ built = FALSE
  /\ answered = FALSE
  /\ counted = 0

\* A writer reads the current bitmap, recording the stale snapshot it will
\* later try to write if Merge is off.
Stage(writer) ==
  /\ pc[writer] = "idle"
  \* Only an open starts a collection's writers, and an open that rebuilds has
  \* finished by then: no writer stages before the rebuild.
  /\ (~Rebuild \/ built)
  /\ snapPresent' = [snapPresent EXCEPT ![writer] = present]
  /\ snapDeleted' = [snapDeleted EXCEPT ![writer] = deleted]
  /\ pc' = [pc EXCEPT ![writer] = "staged"]
  /\ UNCHANGED <<kind, doc, applied, present, deleted, rows, built, answered,
                 counted>>

\* The IDs a writer's mark contributes to each set.
MarkPresent(writer) == IF kind[writer] = "live" THEN {doc[writer]} ELSE {}
MarkDeleted(writer) == IF kind[writer] = "deleted" THEN {doc[writer]} ELSE {}

\* The live rows a writer's mark leaves behind.
MarkRows(writer) ==
  IF kind[writer] = "live" THEN rows \cup {doc[writer]} ELSE rows \ {doc[writer]}

\* A staged writer applies its mark. With Merge on, the mark joins the current
\* bitmap. With Merge off, the stale snapshot replaces the current bitmap first,
\* which can drop another writer's committed mark. Its document row moves with
\* it, so the rows always say what reads return. A collection that did not opt
\* in writes no bitmap at all: `bitmap::add` and `remove` return before
\* touching a key when the flag is off, so neither set moves.
Apply(writer) ==
  /\ pc[writer] = "staged"
  /\ present' =
       IF ~Enabled /\ RespectDisabled
       THEN present
       ELSE IF Merge
       THEN present \cup MarkPresent(writer)
       ELSE snapPresent[writer] \cup MarkPresent(writer)
  /\ deleted' =
       IF ~Enabled /\ RespectDisabled
       THEN deleted
       ELSE IF Merge
       THEN deleted \cup MarkDeleted(writer)
       ELSE snapDeleted[writer] \cup MarkDeleted(writer)
  /\ rows' = MarkRows(writer)
  /\ applied' = applied \cup {writer}
  /\ pc' = [pc EXCEPT ![writer] = "committed"]
  \* The rows moved, so the last answer describes a state that is gone.
  /\ answered' = FALSE
  /\ UNCHANGED <<kind, doc, snapPresent, snapDeleted, built, counted>>

\* The open's rebuild: the bitmap becomes exactly the live rows, and only now
\* may a count read it. It runs before any writer exists, so it races none.
Build ==
  /\ Rebuild
  /\ ~built
  \* It runs before any writer exists: the open has not handed the database out.
  /\ applied = {}
  /\ present' = rows
  /\ deleted' = {}
  /\ built' = TRUE
  /\ answered' = FALSE
  /\ UNCHANGED <<kind, doc, snapPresent, snapDeleted, pc, applied, rows, counted>>

\* The count a request gets: the bitmap when the collection opts in, the
\* rebuild happened (or the guard is off, which is the RED), and the live count
\* is a difference; otherwise the rows.
ReadsBitmap == Enabled /\ (built \/ ~GuardBuilt)

Answer ==
  /\ answered = FALSE
  /\ counted' =
       IF ReadsBitmap
       THEN (IF CountLive THEN Cardinality(present \ deleted) ELSE Cardinality(present))
       ELSE Cardinality(rows)
  /\ answered' = TRUE
  /\ UNCHANGED <<kind, doc, snapPresent, snapDeleted, pc, applied, present,
                 deleted, rows, built>>

\* Writers take any enabled step; the open's rebuild and a count interleave.
Next == \/ \E writer \in Writers : Stage(writer) \/ Apply(writer)
        \/ Build
        \/ Answer

\* The whole behavior: initialize, then let the steps run in any order.
Spec == Init /\ [][Next]_vars

\* The create marks the committed writers should have placed in present. A
\* collection that did not opt in writes none of them.
ExpectedPresent == IF Enabled THEN UNION {MarkPresent(writer) : writer \in applied} ELSE {}

\* The delete marks the committed writers should have placed in deleted.
ExpectedDeleted == IF Enabled THEN UNION {MarkDeleted(writer) : writer \in applied} ELSE {}

\* Every committed mark remains in the stored bitmap.
INV_NoLostMark == ExpectedPresent \subseteq present /\ ExpectedDeleted \subseteq deleted

\* A collection that did not opt in keeps no bitmap: its writes leave both sets
\* empty, which is the no-write guarantee the disabled configuration claims.
INV_NoWriteWhenDisabled == ~Enabled => present = {} /\ deleted = {}

\* An answered count equals the collection's live rows. A count that reads a
\* bitmap nothing built, or that forgets the deleted set, breaks this.
INV_CountCorrect == answered => counted = Cardinality(rows)

====
